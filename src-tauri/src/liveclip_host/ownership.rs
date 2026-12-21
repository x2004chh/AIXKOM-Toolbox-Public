use super::{fault, storage_error};
use liveclip_service::{
    ErrorCode, LiveclipStore, PreviousOwnerStatus, TaskFence, TaskResult, WriteScope, WriterGuard,
    WriterOwnershipPort,
};
use media_process::{
    DirectoryGuard, StorageError, WriterIdentity, WriterScope, WriterScopeGuard,
    WriterSessionStatus, WriterStatus, open_exclusive_export_lock,
};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub(super) struct WorkspaceWriters {
    root: PathBuf,
    nonce: [u8; 16],
}

pub(super) struct CaptureOwnership {
    pub recordings: TaskResult<Arc<WorkspaceWriters>>,
    pub destinations: Arc<dyn WriterOwnershipPort>,
}

impl WriterOwnershipPort for CaptureOwnership {
    fn acquire(&self, scope: &WriteScope) -> TaskResult<Box<dyn WriterGuard>> {
        match scope {
            WriteScope::Broadcast { .. } => {
                let scopes = self.recordings.as_ref().map_err(Clone::clone)?;
                let host_lock = scopes.lock(scope)?;
                let ledger = match scopes.scope(scope, false).and_then(|scope| acquire(&scope)) {
                    Ok(guard) => Some(guard),
                    // The host exclusion still covers the scope. L1 must defer this old fence.
                    Err(error) if error.code == ErrorCode::WriterUnverified => None,
                    Err(error) => return Err(error),
                };
                Ok(Box::new(CaptureGuard {
                    ledger,
                    _host_lock: host_lock,
                }))
            }
            WriteScope::ExportDestination { .. } => self.destinations.acquire(scope),
        }
    }
}

struct CaptureGuard {
    ledger: Option<WriterScopeGuard>,
    _host_lock: File,
}

impl WriterGuard for CaptureGuard {
    fn previous_owner_status(&self, prior: &TaskFence) -> TaskResult<PreviousOwnerStatus> {
        Ok(self
            .ledger
            .as_ref()
            .map_or(PreviousOwnerStatus::Unverified, |guard| {
                status(guard, &writer_identity(prior))
            }))
    }
}

impl WorkspaceWriters {
    pub(super) fn open(root: &Path) -> TaskResult<Self> {
        let directory = DirectoryGuard::open(root).map_err(|e| storage_error(e.code()))?;
        let mut binding = open_exclusive_export_lock(&directory, OsStr::new("workspace.nonce"))
            .map_err(|e| storage_error(e.code()))?;
        let mut nonce = [0; 16];
        if binding.metadata().map_err(|_| unverified())?.len() == 0 {
            // An empty or damaged nonce can never authorize reuse of existing scopes, as their
            // OS-guarded ledger also authenticates the original nonce and FileId.
            nonce = *uuid::Uuid::new_v4().as_bytes();
            binding
                .write_all(&nonce)
                .and_then(|()| binding.sync_all())
                .map_err(|_| unverified())?;
        } else {
            binding.read_exact(&mut nonce).map_err(|_| unverified())?;
            if binding.read(&mut [0; 1]).map_err(|_| unverified())? != 0 || nonce == [0; 16] {
                return Err(unverified());
            }
        }
        Ok(Self {
            root: root.to_owned(),
            nonce,
        })
    }

    fn path(&self, scope: &WriteScope) -> TaskResult<PathBuf> {
        let WriteScope::Broadcast {
            room_id,
            broadcast_id,
        } = scope
        else {
            return Err(fault(
                ErrorCode::InvalidInput,
                "liveclip_not_a_broadcast_scope",
                false,
            ));
        };
        let binding = serde_json::to_vec(&(room_id, broadcast_id))
            .map_err(|_| storage_error("liveclip_scope_encoding_failed"))?;
        Ok(self
            .root
            .join(format!("recording-{:x}", Sha256::digest(binding))))
    }

    pub(super) fn lock(&self, scope: &WriteScope) -> TaskResult<File> {
        let directory = DirectoryGuard::open(&self.root).map_err(|e| storage_error(e.code()))?;
        let lock_name = self.path(scope)?.with_extension("lock");
        let name = lock_name.file_name().ok_or_else(unverified)?;
        open_exclusive_export_lock(&directory, name).map_err(writer_file_error)
    }

    pub(super) fn scope(&self, scope: &WriteScope, enroll: bool) -> TaskResult<WriterScope> {
        self.bind(self.path(scope)?, enroll)
    }

    pub(super) fn export_scope(&self, export_id: &str, enroll: bool) -> TaskResult<WriterScope> {
        if !liveclip_service::valid_export_scratch_key(export_id) {
            return Err(fault(
                ErrorCode::InvalidInput,
                "liveclip_export_id_invalid",
                false,
            ));
        }
        let digest = Sha256::digest(export_id.as_bytes());
        self.bind(self.root.join(format!("export-{digest:x}")), enroll)
    }

    fn bind(&self, path: PathBuf, enroll: bool) -> TaskResult<WriterScope> {
        if enroll {
            let _root = DirectoryGuard::open(&self.root).map_err(|e| storage_error(e.code()))?;
            match fs::create_dir(&path) {
                Ok(()) => return WriterScope::initialize(&path, self.nonce).map_err(scope_error),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(scope_error(error)),
            }
        }
        WriterScope::open(&path, self.nonce).map_err(scope_error)
    }

    pub(super) fn owner_file(&self, scope: &WriteScope) -> TaskResult<File> {
        let directory = DirectoryGuard::open(&self.path(scope)?).map_err(|_| unverified())?;
        open_exclusive_export_lock(&directory, OsStr::new("last-owner.json"))
            .map_err(writer_file_error)
    }
}

/// Read the host's candidate and authenticate it against the OS writer ledger before replacing it.
pub(super) fn previous(file: &mut File) -> TaskResult<Option<WriterIdentity>> {
    let len = file.metadata().map_err(|_| unverified())?.len();
    match len {
        0 => Ok(None),
        1..=4096 => serde_json::from_reader(file)
            .map(Some)
            .map_err(|_| unverified()),
        _ => Err(unverified()),
    }
}

/// Save before admitting writes. A crash between the two durable records blocks reuse.
pub(super) fn register(file: &mut File, identity: &WriterIdentity) -> TaskResult<()> {
    let bytes = serde_json::to_vec(identity).map_err(|_| unverified())?;
    file.rewind()
        .and_then(|()| file.set_len(0))
        .and_then(|()| file.write_all(&bytes))
        .and_then(|()| file.sync_all())
        .map_err(|_| unverified())
}

pub(super) fn acquire(scope: &WriterScope) -> TaskResult<WriterScopeGuard> {
    scope
        .try_acquire()
        .map_err(scope_error)?
        .ok_or_else(|| fault(ErrorCode::StorageBusy, "liveclip_writer_scope_busy", true))
}

pub(super) fn status(guard: &WriterScopeGuard, prior: &WriterIdentity) -> PreviousOwnerStatus {
    if matches!(
        guard.previous_session_status(prior),
        WriterSessionStatus::Reclaimed(_)
    ) || matches!(
        guard.previous_owner_status(prior),
        WriterStatus::Reclaimed(_)
    ) {
        PreviousOwnerStatus::Reclaimed
    } else {
        PreviousOwnerStatus::Unverified
    }
}

pub(super) struct ExportDestinationOwnership {
    pub store: LiveclipStore,
    pub scopes: TaskResult<Arc<WorkspaceWriters>>,
}

impl WriterOwnershipPort for ExportDestinationOwnership {
    fn acquire(&self, scope: &WriteScope) -> TaskResult<Box<dyn WriterGuard>> {
        let WriteScope::ExportDestination { destination_key } = scope else {
            return Err(fault(
                ErrorCode::InvalidInput,
                "liveclip_export_destination_invalid",
                false,
            ));
        };
        if !liveclip_service::valid_export_scratch_key(destination_key) {
            return Err(fault(
                ErrorCode::InvalidInput,
                "liveclip_export_destination_invalid",
                false,
            ));
        }
        let scopes = self.scopes.as_ref().map_err(Clone::clone)?;
        let directory = DirectoryGuard::open(&scopes.root).map_err(|e| storage_error(e.code()))?;
        let key = Sha256::digest(destination_key.as_bytes());
        let name = format!("destination-{key:x}.lock");
        let lock =
            open_exclusive_export_lock(&directory, OsStr::new(&name)).map_err(writer_file_error)?;
        Ok(Box::new(DestinationGuard {
            store: self.store.clone(),
            scopes: Arc::clone(scopes),
            key: destination_key.clone(),
            proof: Mutex::new(None),
            _root: directory,
            _lock: lock,
        }))
    }
}

struct DestinationGuard {
    store: LiveclipStore,
    scopes: Arc<WorkspaceWriters>,
    key: String,
    proof: Mutex<Option<(TaskFence, WriterScopeGuard)>>,
    _root: DirectoryGuard,
    _lock: File,
}

impl WriterGuard for DestinationGuard {
    fn previous_owner_status(&self, prior: &TaskFence) -> TaskResult<PreviousOwnerStatus> {
        let mut proof = self.proof.lock().map_err(|_| unverified())?;
        if let Some((known, _)) = proof.as_ref() {
            return Ok(if known == prior {
                PreviousOwnerStatus::Reclaimed
            } else {
                PreviousOwnerStatus::Unverified
            });
        }
        let receipt = self.store.export_receipt(&prior.task_id)?;
        if receipt.destination_key != self.key {
            return Ok(PreviousOwnerStatus::Unverified);
        }
        let guard = match self
            .scopes
            .export_scope(&receipt.export_id, false)
            .and_then(|scope| acquire(&scope))
        {
            Ok(guard) => guard,
            Err(error) if error.code == ErrorCode::WriterUnverified => {
                return Ok(PreviousOwnerStatus::Unverified);
            }
            Err(error) if error.code == ErrorCode::StorageBusy => {
                return Ok(PreviousOwnerStatus::Active);
            }
            Err(error) => return Err(error),
        };
        match guard.previous_session_status(&writer_identity(prior)) {
            WriterSessionStatus::Reclaimed(_) => {
                *proof = Some((prior.clone(), guard));
                Ok(PreviousOwnerStatus::Reclaimed)
            }
            WriterSessionStatus::Unverified => Ok(PreviousOwnerStatus::Unverified),
        }
    }
}

pub(super) fn writer_identity(fence: &TaskFence) -> WriterIdentity {
    WriterIdentity {
        task_id: fence.task_id.clone(),
        owner_id: fence.owner_id.clone(),
        generation: fence.generation,
        fence: fence.fence.clone(),
    }
}

pub(super) fn unverified() -> liveclip_service::TaskError {
    fault(
        ErrorCode::WriterUnverified,
        "liveclip_writer_evidence_unverified",
        false,
    )
}

fn scope_error(error: io::Error) -> liveclip_service::TaskError {
    if matches!(error.raw_os_error(), Some(32 | 33)) || error.kind() == io::ErrorKind::WouldBlock {
        fault(ErrorCode::StorageBusy, "liveclip_writer_scope_busy", true)
    } else {
        unverified()
    }
}

fn writer_file_error(error: StorageError) -> liveclip_service::TaskError {
    match error {
        StorageError::Os { source, .. } => scope_error(source),
        _ => unverified(),
    }
}
