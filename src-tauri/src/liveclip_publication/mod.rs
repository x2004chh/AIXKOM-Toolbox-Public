//! Windows export filesystem adapter. The host supplies the private workspace and verified
//! writer scope mapping. Only the trusted native selector can authorize a destination parent.
#![allow(dead_code)]

mod publish;
mod scratch;
#[cfg(test)]
pub(crate) mod tests;

use liveclip_service::{
    Clock, ErrorCode, LiveclipStore, PreviousOwnerStatus, TaskError, TaskFence, TaskResult,
};
use media_process::{DirectoryGuard, FileIdentity, StorageError, WriterScope, WriterStatus};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
    sync::{Arc, Mutex, MutexGuard, Weak},
};

type ScopeResolver = dyn Fn(&str) -> TaskResult<WriterScope> + Send + Sync;
type SessionResolver = dyn Fn(&str, &TaskFence) -> TaskResult<PreviousOwnerStatus> + Send + Sync;

#[derive(Clone)]
pub(crate) struct ExportDirectories(Arc<State>, Option<Arc<SessionResolver>>);

struct State {
    ledger: DirectoryGuard,
    scratch: DirectoryGuard,
    store: LiveclipStore,
    clock: Arc<dyn Clock>,
    writer_scope: Arc<ScopeResolver>,
    active: Mutex<HashMap<String, Weak<Mutex<ActiveScratch>>>>,
}

#[derive(Default)]
struct ActiveScratch {
    owner: Option<TaskFence>,
    directory: Option<(String, DirectoryGuard)>,
    staging: Option<(String, DirectoryGuard)>,
}

impl ExportDirectories {
    pub(crate) fn new(
        private: &Path,
        store: LiveclipStore,
        clock: Arc<dyn Clock>,
        writer_scope: impl Fn(&str) -> TaskResult<WriterScope> + Send + Sync + 'static,
    ) -> TaskResult<Self> {
        Self::new_at(private, private, store, clock, writer_scope)
    }

    pub(crate) fn new_at(
        ledger_root: &Path,
        scratch_root: &Path,
        store: LiveclipStore,
        clock: Arc<dyn Clock>,
        writer_scope: impl Fn(&str) -> TaskResult<WriterScope> + Send + Sync + 'static,
    ) -> TaskResult<Self> {
        let ledger_root = DirectoryGuard::open(ledger_root).map_err(storage)?;
        let scratch_root = DirectoryGuard::open(scratch_root).map_err(storage)?;
        Ok(Self(
            Arc::new(State {
                ledger: fixed_child(&ledger_root, "publication-evidence")?,
                scratch: fixed_child(&scratch_root, "export-scratch")?,
                store,
                clock,
                writer_scope: Arc::new(writer_scope),
                active: Mutex::new(HashMap::new()),
            }),
            None,
        ))
    }

    /// Select the session proof for both live scratch allocation and post-settlement cleanup.
    pub(crate) fn with_writer_session_evidence(
        mut self,
        check: impl Fn(&str, &TaskFence) -> TaskResult<PreviousOwnerStatus> + Send + Sync + 'static,
    ) -> Self {
        self.1 = Some(Arc::new(check));
        self
    }

    fn active(&self, export_id: &str) -> TaskResult<Arc<Mutex<ActiveScratch>>> {
        locked(&self.0.active)?
            .get(export_id)
            .and_then(Weak::upgrade)
            .ok_or_else(|| {
                error(
                    ErrorCode::WriterUnverified,
                    "export scratch guard is absent",
                )
            })
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
struct Identity {
    volume: u64,
    number: [u8; 16],
}

impl From<FileIdentity> for Identity {
    fn from(id: FileIdentity) -> Self {
        Self {
            volume: id.volume_serial_number,
            number: id.file_id,
        }
    }
}

impl From<Identity> for FileIdentity {
    fn from(id: Identity) -> Self {
        Self {
            volume_serial_number: id.volume,
            file_id: id.number,
        }
    }
}

fn error(code: ErrorCode, message: impl Into<String>) -> TaskError {
    TaskError {
        retryable: matches!(
            code,
            ErrorCode::StorageBusy
                | ErrorCode::DiskFull
                | ErrorCode::InsufficientEvidence
                | ErrorCode::WriterUnverified
        ),
        code,
        message: message.into(),
        retry_at_ms: None,
    }
}

fn io_error(failure: io::Error) -> TaskError {
    let code = match failure.kind() {
        io::ErrorKind::NotFound => ErrorCode::NotFound,
        io::ErrorKind::AlreadyExists => ErrorCode::PublicationConflict,
        io::ErrorKind::StorageFull => ErrorCode::DiskFull,
        _ if matches!(failure.raw_os_error(), Some(32 | 33)) => ErrorCode::StorageBusy,
        _ => ErrorCode::StorageUnavailable,
    };
    error(code, "export filesystem operation failed")
}

fn storage(failure: StorageError) -> TaskError {
    match failure {
        StorageError::Os { source, .. } => io_error(source),
        StorageError::InvalidPath | StorageError::VolumeMismatch => {
            error(ErrorCode::InvalidInput, failure.code())
        }
        StorageError::ReparsePoint { .. }
        | StorageError::UnstableFileId
        | StorageError::UnexpectedEntryType => error(ErrorCode::VerificationFailed, failure.code()),
        _ => error(ErrorCode::CapabilityUnavailable, failure.code()),
    }
}

fn locked<T>(value: &Mutex<T>) -> TaskResult<MutexGuard<'_, T>> {
    value
        .lock()
        .map_err(|_| error(ErrorCode::StorageUnavailable, "export guard unavailable"))
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn opaque() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn checked_key(key: &str) -> TaskResult<()> {
    if liveclip_service::valid_export_scratch_key(key) {
        Ok(())
    } else {
        Err(error(
            ErrorCode::InvalidInput,
            "invalid export capability key",
        ))
    }
}

fn fixed_child(parent: &DirectoryGuard, name: &str) -> TaskResult<DirectoryGuard> {
    let path = media_process::guarded_directory_path(parent)
        .map_err(storage)?
        .join(name);
    match fs::create_dir(path) {
        Ok(()) => (),
        Err(failure) if failure.kind() == io::ErrorKind::AlreadyExists => (),
        Err(failure) => return Err(io_error(failure)),
    }
    parent
        .open_child_directory(Path::new(name))
        .map_err(storage)
}

fn record<T: Serialize>(ledger: &DirectoryGuard, name: &str, value: &T) -> TaskResult<()> {
    let path = media_process::guarded_directory_path(ledger)
        .map_err(storage)?
        .join(name);
    let bytes = serde_json::to_vec(value).map_err(|_| {
        error(
            ErrorCode::InsufficientEvidence,
            "export evidence cannot be encoded",
        )
    })?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(io_error)?;
    file.write_all(&bytes).map_err(io_error)?;
    file.sync_all().map_err(io_error)
}

fn read_record<T: DeserializeOwned>(ledger: &DirectoryGuard, name: &str) -> TaskResult<Option<T>> {
    let guard = match ledger.open_file(Path::new(name)) {
        Ok(guard) => guard,
        Err(failure) => {
            let failure = storage(failure);
            return if failure.code == ErrorCode::NotFound {
                Ok(None)
            } else {
                Err(failure)
            };
        }
    };
    media_process::check_publication_streams(guard.file(), false).map_err(storage)?;
    const LIMIT: u64 = 1024 * 1024;
    let mut bytes = Vec::new();
    guard
        .file()
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() as u64 > LIMIT {
        return Err(error(
            ErrorCode::InsufficientEvidence,
            "export evidence exceeds its bound",
        ));
    }
    serde_json::from_slice(&bytes).map(Some).map_err(|_| {
        error(
            ErrorCode::InsufficientEvidence,
            "export evidence is incomplete",
        )
    })
}

fn required_record<T: DeserializeOwned>(ledger: &DirectoryGuard, name: &str) -> TaskResult<T> {
    read_record(ledger, name)?.ok_or_else(|| {
        error(
            ErrorCode::InsufficientEvidence,
            "export evidence is missing",
        )
    })
}

pub(crate) use publish::PublishedExportRead;
