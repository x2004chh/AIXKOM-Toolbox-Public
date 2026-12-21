use super::{
    media_registry::{SOURCE_FILE, object_key},
    storage_error,
};
use liveclip_service::{
    Clock, LiveclipStore, MediaExpiryCandidate, MediaExpiryIssue as Issue, TaskResult,
    valid_registered_media_ref,
};
use media_process::{
    DirectoryGuard, FileGuard, PublicationParent, StorageError, check_publication_streams,
    guarded_directory_path, open_exclusive_export_lock, probe_export_file_removal,
    rename_export_directory,
};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const MAX_ITEMS: u32 = 8;
const ADMISSION_BUDGET: Duration = Duration::from_millis(80);
const INTERVAL: Duration = Duration::from_secs(60);
const DEFER_MS: i64 = 60_000;
const SWEEP_LOCK: &str = "media-expiry.lock";

#[derive(Debug, Default)]
pub(crate) struct MediaExpirySummary {
    pub removed: u32,
    pub deferred: u32,
}

pub(super) struct MediaExpirySweep {
    store: LiveclipStore,
    root: PathBuf,
    authorization: PathBuf,
    clock: Arc<dyn Clock>,
    next: Mutex<Option<Instant>>,
}

impl MediaExpirySweep {
    pub(super) fn new(
        store: LiveclipStore,
        root: PathBuf,
        authorization: PathBuf,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            store,
            root,
            authorization,
            clock,
            next: Mutex::default(),
        }
    }

    pub(super) fn run_if_due(&self) -> Option<TaskResult<MediaExpirySummary>> {
        let at = Instant::now();
        let Ok(mut next) = self.next.lock() else {
            return Some(Err(storage_error("liveclip_media_expiry_lock_failed")));
        };
        if next.is_some_and(|due| due > at) {
            return None;
        }
        *next = Some(at + INTERVAL);
        drop(next);
        Some(self.run())
    }

    pub(super) fn run(&self) -> TaskResult<MediaExpirySummary> {
        let until = Instant::now() + ADMISSION_BUDGET;
        let mut result = MediaExpirySummary::default();
        let now = self.clock.now_ms();
        let candidates = self.store.due_media_expiries(now, MAX_ITEMS)?;
        if candidates.is_empty() {
            return Ok(result);
        }
        let controls = DirectoryGuard::open(&self.authorization)
            .map_err(|_| storage_error("liveclip_media_expiry_private_directory_unavailable"))?;
        let _exclusive = match open_exclusive_export_lock(&controls, OsStr::new(SWEEP_LOCK)) {
            Ok(locked) => locked,
            Err(error) => {
                if classify(error) == Issue::Occupied {
                    return Ok(result);
                }
                return Err(storage_error("liveclip_media_expiry_lock_failed"));
            }
        };
        for candidate in candidates {
            if Instant::now() >= until {
                break;
            }
            let base = self.store.import_parent(&candidate.reference).join("media");
            if base != self.root && base != self.store.storage_directory().join("media") {
                return Err(storage_error(
                    "liveclip_media_expiry_private_directory_unavailable",
                ));
            }
            let parent = PublicationParent::open(&base).map_err(|_| {
                storage_error("liveclip_media_expiry_private_directory_unavailable")
            })?;
            let Some(item) = self.store.reserve_media_expiry(&candidate.reference, now)? else {
                continue;
            };
            match self.remove_one(&parent, &item)? {
                Ok(()) => result.removed += 1,
                Err(issue) => {
                    self.store.defer_media_expiry(
                        &item.reference,
                        issue,
                        now.saturating_add(DEFER_MS),
                    )?;
                    result.deferred += 1;
                }
            }
        }
        Ok(result)
    }

    fn remove_one(
        &self,
        parent: &PublicationParent,
        item: &MediaExpiryCandidate,
    ) -> TaskResult<Result<(), Issue>> {
        let reference = &item.reference;
        if !valid_registered_media_ref(reference) {
            return Ok(Err(Issue::IdentityMismatch));
        }
        let retired_name = format!("expired-{reference}");
        let active = match open_directory(parent, reference) {
            Ok(value) => value,
            Err(issue) => return Ok(Err(issue)),
        };
        let renamed = match open_directory(parent, &retired_name) {
            Ok(value) => value,
            Err(issue) => return Ok(Err(issue)),
        };
        let (directory, key) = match (active, renamed, item.retired) {
            (Some(active), None, false) => {
                let key = directory_key(&active);
                if item
                    .directory_key
                    .as_ref()
                    .is_some_and(|previous| *previous != key)
                {
                    return Ok(Err(Issue::IdentityMismatch));
                }
                if let Err(issue) = checked_removal(&active, item, false) {
                    return Ok(Err(issue));
                }
                self.store.plan_media_expiry(reference, &key)?;
                let expected = active.identity();
                drop(active);
                let renamed = match rename_export_directory(
                    parent,
                    OsStr::new(reference),
                    expected,
                    parent,
                    OsStr::new(&retired_name),
                ) {
                    Ok(renamed) => renamed,
                    Err(error) => return Ok(Err(classify(error))),
                };
                (renamed, key)
            }
            (None, Some(renamed), _) => {
                let key = directory_key(&renamed);
                if item.directory_key.as_deref() != Some(key.as_str()) {
                    return Ok(Err(Issue::IdentityMismatch));
                }
                (renamed, key)
            }
            (None, None, true) => {
                let Some(key) = &item.directory_key else {
                    return Ok(Err(Issue::IdentityMismatch));
                };
                self.store.finish_media_expiry(reference, key)?;
                return Ok(Ok(()));
            }
            (None, None, false) => return Ok(Err(Issue::Missing)),
            _ => return Ok(Err(Issue::IdentityMismatch)),
        };
        let file = match checked_removal(&directory, item, item.retired) {
            Ok(file) => file,
            Err(issue) => return Ok(Err(issue)),
        };
        self.store.mark_media_expiry_retired(reference, &key)?;
        let path = match guarded_directory_path(&directory) {
            Ok(path) => path,
            Err(error) => return Ok(Err(classify(error))),
        };
        if let Some(id) = file {
            if let Err(error) = probe_export_file_removal(&directory, OsStr::new(SOURCE_FILE), id) {
                return Ok(Err(classify(error)));
            }
            if let Err(error) = fs::remove_file(path.join(SOURCE_FILE)) {
                return Ok(Err(classify_io(error)));
            }
        }
        drop(directory);
        // Never recurse, including if an unknown file has appeared in the private workspace.
        if let Err(error) = fs::remove_dir(path)
            && error.kind() != io::ErrorKind::NotFound
        {
            return Ok(Err(classify_io(error)));
        }
        self.store.finish_media_expiry(reference, &key)?;
        Ok(Ok(()))
    }
}

fn open_directory(parent: &PublicationParent, name: &str) -> Result<Option<DirectoryGuard>, Issue> {
    match parent
        .directory()
        .and_then(|directory| directory.open_child_directory(Path::new(name)))
    {
        Ok(directory) => Ok(Some(directory)),
        Err(StorageError::Os { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            Ok(None)
        }
        Err(error) => Err(classify(error)),
    }
}

fn checked_removal(
    directory: &DirectoryGuard,
    item: &MediaExpiryCandidate,
    allow_missing: bool,
) -> Result<Option<media_process::FileIdentity>, Issue> {
    let file: FileGuard = match directory.open_file(Path::new(SOURCE_FILE)) {
        Ok(file) => file,
        Err(StorageError::Os { source, .. })
            if source.kind() == io::ErrorKind::NotFound && allow_missing =>
        {
            return Ok(None);
        }
        Err(error) => return Err(classify(error)),
    };
    if object_key(&file) != item.object_key {
        return Err(Issue::IdentityMismatch);
    }
    check_publication_streams(file.file(), false).map_err(classify)?;
    let id = file.identity();
    drop(file);
    probe_export_file_removal(directory, OsStr::new(SOURCE_FILE), id).map_err(classify)?;
    Ok(Some(id))
}

pub(super) fn directory_key(directory: &DirectoryGuard) -> String {
    let mut hash = Sha256::new();
    hash.update(b"liveclip-expiry-directory-v1");
    hash.update(
        directory
            .volume()
            .guid_root()
            .as_os_str()
            .as_encoded_bytes(),
    );
    hash.update(directory.identity().volume_serial_number.to_le_bytes());
    hash.update(directory.identity().file_id);
    format!("{:x}", hash.finalize())
}

fn classify(error: StorageError) -> Issue {
    match error {
        StorageError::Os { source, .. } => classify_io(source),
        _ => Issue::IdentityMismatch,
    }
}
fn classify_io(error: io::Error) -> Issue {
    match error.kind() {
        io::ErrorKind::NotFound => Issue::Missing,
        io::ErrorKind::PermissionDenied
        | io::ErrorKind::DirectoryNotEmpty
        | io::ErrorKind::AlreadyExists => Issue::Occupied,
        _ if matches!(error.raw_os_error(), Some(32 | 33)) => Issue::Occupied,
        _ => Issue::StorageUnavailable,
    }
}
