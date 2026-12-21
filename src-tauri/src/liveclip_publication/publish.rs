use super::*;
use liveclip_service::{
    CheckedExportItem, ExportAvailableSpace, ExportDirectoryPort, ExportPublication,
    ExportPublicationEvidence, ExportScratchGuard, FileFingerprint, HeldExportPublicationEvidence,
    IntentState, Publication,
};
use media_process::{
    PublicationParent, check_publication_streams, guarded_directory_path,
    open_exclusive_export_lock, open_export_file_for_flush, publication_child_name,
    rename_export_directory,
};
use std::{ffi::OsStr, path::PathBuf};

const ARTIFACTS: [(&str, &str); 3] = [
    ("clip.mp4", "video"),
    ("clip.srt", "subtitles"),
    ("manifest.json", "manifest"),
];
const DESTINATION_LOCK: &str = ".aixkom-export.lock";

#[derive(Debug, Serialize, Deserialize)]
struct Destination {
    parent_path: PathBuf,
    parent_id: Identity,
    volume_path: PathBuf,
    name: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Stage {
    pub(super) export_id: String,
    destination_key: String,
    identity: Identity,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
struct TreeEvidence {
    files: [Identity; 3],
    sha256: String,
    file_bytes: u64,
}

struct Tree {
    evidence: TreeEvidence,
    _handles: Vec<media_process::FileGuard>,
}

#[derive(Debug, Serialize, Deserialize)]
struct IntentEvidence {
    publication: ExportPublication,
    identity: Identity,
    tree: TreeEvidence,
}

impl ExportDirectories {
    /// Called only after the native host has authorized this controlled NTFS parent.
    pub(crate) fn authorize_destination(&self, path: &Path, name: &str) -> TaskResult<String> {
        publication_child_name(OsStr::new(name)).map_err(storage)?;
        if name.to_ascii_lowercase().starts_with(".aixkom-") {
            return Err(error(
                ErrorCode::InvalidInput,
                "reserved export destination name",
            ));
        }
        let parent = PublicationParent::open(path).map_err(storage)?;
        let directory = parent.directory().map_err(storage)?;
        let destination = Destination {
            parent_path: parent.path().map_err(storage)?.to_owned(),
            parent_id: parent.identity().into(),
            volume_path: directory.volume().guid_root().into(),
            name: name.into(),
        };
        let key = opaque();
        record(
            &self.0.ledger,
            &format!("destination-{key}.json"),
            &destination,
        )?;
        Ok(key)
    }

    fn destination(&self, key: &str) -> TaskResult<(Destination, PublicationParent)> {
        checked_key(key)?;
        let destination: Destination =
            required_record(&self.0.ledger, &format!("destination-{key}.json"))?;
        publication_child_name(OsStr::new(&destination.name)).map_err(storage)?;
        let parent = PublicationParent::open(&destination.parent_path).map_err(storage)?;
        if destination.parent_id != parent.identity().into()
            || parent.directory().map_err(storage)?.volume().guid_root() != destination.volume_path
        {
            return Err(error(
                ErrorCode::VerificationFailed,
                "authorized export parent changed",
            ));
        }
        Ok((destination, parent))
    }

    fn stage(&self, key: &str) -> TaskResult<Stage> {
        checked_key(key)?;
        required_record(&self.0.ledger, &format!("stage-{key}.json"))
    }

    fn pin_stage(
        &self,
        stage: &Stage,
        key: &str,
        parent: &PublicationParent,
    ) -> TaskResult<DirectoryGuard> {
        let guard = parent
            .directory()
            .map_err(storage)?
            .open_child_directory(Path::new(&stage_name(key)))
            .map_err(storage)?;
        if stage.identity != guard.identity().into() {
            return Err(error(
                ErrorCode::VerificationFailed,
                "export staging identity changed",
            ));
        }
        Ok(guard)
    }

    fn stage_verified(&self, publication: &ExportPublication) -> TaskResult<TreeEvidence> {
        let saved: TreeEvidence = required_record(
            &self.0.ledger,
            &format!("verified-{}.json", publication.staging_key),
        )?;
        if saved.sha256 != publication.sha256 || saved.file_bytes != publication.file_bytes {
            return Err(error(
                ErrorCode::VerificationFailed,
                "staged export evidence changed",
            ));
        }
        Ok(saved)
    }

    fn verify_intent(
        &self,
        intent_id: &str,
        publication: &ExportPublication,
    ) -> TaskResult<HeldExportPublicationEvidence> {
        checked_key(intent_id)?;
        let stage = self.stage(&publication.staging_key)?;
        if stage.destination_key != publication.destination_key {
            return Err(error(
                ErrorCode::InsufficientEvidence,
                "export staging belongs to another destination",
            ));
        }
        let verified = self.stage_verified(publication)?;
        let (destination, parent) = self.destination(&publication.destination_key)?;
        let lock = destination_lock(&parent)?;
        let stage_dir = match self.pin_stage(&stage, &publication.staging_key, &parent) {
            Ok(dir) => Some(dir),
            Err(failure) if failure.code == ErrorCode::NotFound => None,
            Err(failure) => return Err(failure),
        };
        let directory = parent.directory().map_err(storage)?;
        let exists = destination_exists(&parent, &destination)?;
        let journal: Option<IntentEvidence> =
            read_record(&self.0.ledger, &format!("intent-{intent_id}.json"))?;
        if journal.as_ref().is_some_and(|journal| {
            journal.identity != stage.identity
                || journal.tree != verified
                || journal.publication != *publication
        }) {
            return Err(error(
                ErrorCode::InsufficientEvidence,
                "export intent evidence does not match",
            ));
        }

        if let Some(staging) = stage_dir {
            // A live directory with this identity under the staging name rules out its rename.
            if exists {
                return Ok(HeldExportPublicationEvidence::new(
                    ExportPublicationEvidence::ForeignDestination,
                    (lock, staging),
                ));
            }
            return Ok(HeldExportPublicationEvidence::new(
                ExportPublicationEvidence::NotRenamed,
                (lock, staging),
            ));
        }

        if !exists || journal.is_none() {
            return Ok(HeldExportPublicationEvidence::new(
                ExportPublicationEvidence::Unknown,
                (lock, directory),
            ));
        }
        let target = directory
            .open_child_directory(Path::new(&destination.name))
            .map_err(storage)?;
        if stage.identity != target.identity().into() {
            return Ok(HeldExportPublicationEvidence::new(
                ExportPublicationEvidence::Unknown,
                (lock, target),
            ));
        }
        let tree = check_tree(&target, &publication.items, false)?;
        if verified != tree.evidence {
            return Ok(HeldExportPublicationEvidence::new(
                ExportPublicationEvidence::Unknown,
                (lock, target, tree),
            ));
        }
        Ok(HeldExportPublicationEvidence::new(
            ExportPublicationEvidence::Published(fingerprint(&tree.evidence)),
            (lock, target, tree),
        ))
    }
}

impl ExportDirectoryPort for ExportDirectories {
    fn supports_export_settled_reclaim(&self, export_id: &str) -> TaskResult<()> {
        checked_key(export_id)?;
        if self.1.is_none() {
            // The existing L10b-3 adapter already implements held cleanup for single writers.
            return Ok(());
        }
        // Opening the bound scope checks its directory without acquiring writer or scratch locks.
        (self.0.writer_scope)(export_id).map(|_| ())
    }
    fn allocate_staging(
        &self,
        export_id: &str,
        destination_key: &str,
    ) -> TaskResult<(String, PathBuf)> {
        let active = self.active(export_id)?;
        let mut active = locked(&active)?;
        let owner = active
            .owner
            .clone()
            .ok_or_else(|| error(ErrorCode::StaleFence, "export scratch is not bound"))?;
        self.0
            .store
            .validate_worker(&owner, self.0.clock.now_ms())?;
        let receipt = self.0.store.export_receipt(&owner.task_id)?;
        if receipt.export_id != export_id
            || receipt.destination_key != destination_key
            || active.staging.is_some()
            || self.0.store.export_intent(&owner.task_id)?.is_some()
        {
            return Err(error(
                ErrorCode::InvalidInput,
                "export staging reservation does not match",
            ));
        }
        let (destination, parent) = self.destination(destination_key)?;
        let _lock = destination_lock(&parent)?;
        if destination_exists(&parent, &destination)? {
            return Err(error(
                ErrorCode::PublicationConflict,
                "export destination is already occupied",
            ));
        }
        let key = opaque();
        let name = stage_name(&key);
        let path = parent.path().map_err(storage)?.join(&name);
        fs::create_dir(&path).map_err(io_error)?;
        let directory = parent
            .directory()
            .map_err(storage)?
            .open_child_directory(Path::new(&name))
            .map_err(storage)?;
        let stage = Stage {
            export_id: export_id.into(),
            destination_key: destination_key.into(),
            identity: directory.identity().into(),
        };
        record(&self.0.ledger, &format!("stage-{key}.json"), &stage)?;
        active.staging = Some((key.clone(), directory));
        Ok((key, path))
    }

    fn verify_staging(
        &self,
        staging_key: &str,
        items: &[CheckedExportItem],
    ) -> TaskResult<FileFingerprint> {
        let stage = self.stage(staging_key)?;
        let active = self.active(&stage.export_id)?;
        let active = locked(&active)?;
        let (key, directory) = active
            .staging
            .as_ref()
            .ok_or_else(|| error(ErrorCode::WriterUnverified, "export staging is not held"))?;
        if key != staging_key || stage.identity != directory.identity().into() {
            return Err(error(
                ErrorCode::VerificationFailed,
                "export staging is not registered to this writer",
            ));
        }
        let tree = check_tree(directory, items, true)?;
        record(
            &self.0.ledger,
            &format!("verified-{staging_key}.json"),
            &tree.evidence,
        )?;
        Ok(fingerprint(&tree.evidence))
    }

    fn final_fingerprint(
        &self,
        publication: &ExportPublication,
    ) -> TaskResult<Option<FileFingerprint>> {
        let (destination, parent) = self.destination(&publication.destination_key)?;
        if destination_exists(&parent, &destination)? {
            return Err(error(
                ErrorCode::PublicationConflict,
                "export destination is already occupied",
            ));
        }
        Ok(None)
    }

    fn publish_no_replace(&self, _: &ExportPublication) -> TaskResult<()> {
        Err(error(
            ErrorCode::CapabilityUnavailable,
            "export publication requires a durable intent",
        ))
    }

    fn publish_export_intent(
        &self,
        intent_id: &str,
        publication: &ExportPublication,
    ) -> TaskResult<()> {
        checked_key(intent_id)?;
        let stage = self.stage(&publication.staging_key)?;
        if stage.destination_key != publication.destination_key {
            return Err(error(
                ErrorCode::InvalidInput,
                "export staging belongs to another destination",
            ));
        }
        let active = self.active(&stage.export_id)?;
        let mut active = locked(&active)?;
        let owner = active
            .owner
            .clone()
            .ok_or_else(|| error(ErrorCode::StaleFence, "export scratch is not bound"))?;
        self.0
            .store
            .validate_worker(&owner, self.0.clock.now_ms())?;
        let intent = self.0.store.export_intent(&owner.task_id)?.ok_or_else(|| {
            error(
                ErrorCode::InsufficientEvidence,
                "export has no durable intent",
            )
        })?;
        if intent.intent_id != intent_id
            || intent.identity != owner
            || intent.state != IntentState::Prepared
            || intent.publication != Publication::Export(publication.clone())
        {
            return Err(error(
                ErrorCode::InsufficientEvidence,
                "export intent does not match the active writer",
            ));
        }
        let (destination, parent) = self.destination(&publication.destination_key)?;
        let _lock = destination_lock(&parent)?;
        let (key, directory) = active
            .staging
            .take()
            .ok_or_else(|| error(ErrorCode::WriterUnverified, "export staging is not held"))?;
        if key != publication.staging_key || directory.identity() != stage.identity.into() {
            return Err(error(
                ErrorCode::VerificationFailed,
                "export staging changed before rename",
            ));
        }
        let tree = check_tree(&directory, &publication.items, false)?;
        let expected = self.stage_verified(publication)?;
        if expected != tree.evidence {
            return Err(error(
                ErrorCode::VerificationFailed,
                "export tree changed before rename",
            ));
        }
        record(
            &self.0.ledger,
            &format!("intent-{intent_id}.json"),
            &IntentEvidence {
                publication: publication.clone(),
                identity: stage.identity,
                tree: expected,
            },
        )?;
        publication_hook("before-rename");
        drop(tree);
        drop(directory);
        self.0
            .store
            .validate_worker(&owner, self.0.clock.now_ms())?;
        rename_export_directory(
            &parent,
            OsStr::new(&stage_name(&key)),
            stage.identity.into(),
            &parent,
            OsStr::new(&destination.name),
        )
        .map_err(storage)?;
        publication_hook("after-rename");
        Ok(())
    }

    fn hold_export_publication_evidence(
        &self,
        intent_id: &str,
        publication: &ExportPublication,
    ) -> TaskResult<HeldExportPublicationEvidence> {
        let held = self.verify_intent(intent_id, publication)?;
        publication_hook("before-settle");
        Ok(held)
    }

    fn acquire_export_scratch(&self, export_id: &str) -> TaskResult<Box<dyn ExportScratchGuard>> {
        Ok(Box::new(self.acquire_scratch(export_id)?))
    }

    fn available_export_space(
        &self,
        scratch: &Path,
        staging: &Path,
    ) -> TaskResult<ExportAvailableSpace> {
        let scratch = DirectoryGuard::open(scratch).map_err(storage)?;
        let staging = DirectoryGuard::open(staging).map_err(storage)?;
        Ok(ExportAvailableSpace {
            scratch_bytes: scratch
                .disk_space()
                .map_err(storage)?
                .caller_available_bytes,
            staging_bytes: staging
                .disk_space()
                .map_err(storage)?
                .caller_available_bytes,
            shared_volume: scratch.volume() == staging.volume(),
        })
    }
}

fn destination_exists(parent: &PublicationParent, destination: &Destination) -> TaskResult<bool> {
    match fs::symlink_metadata(parent.path().map_err(storage)?.join(&destination.name)) {
        Ok(_) => Ok(true),
        Err(failure) if failure.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(failure) => Err(io_error(failure)),
    }
}

fn destination_lock(parent: &PublicationParent) -> TaskResult<File> {
    open_exclusive_export_lock(
        &parent.directory().map_err(storage)?,
        OsStr::new(DESTINATION_LOCK),
    )
    .map_err(storage)
}

fn stage_name(key: &str) -> String {
    format!(".aixkom-stage-{key}")
}

fn check_tree(
    directory: &DirectoryGuard,
    items: &[CheckedExportItem],
    flush: bool,
) -> TaskResult<Tree> {
    let failure = || {
        error(
            ErrorCode::VerificationFailed,
            "export tree does not match the three verified artifacts",
        )
    };
    if items.len() != ARTIFACTS.len() {
        return Err(failure());
    }
    check_publication_streams(directory.file(), true).map_err(storage)?;
    check_names(directory)?;
    let mut handles = Vec::with_capacity(ARTIFACTS.len());
    let mut written = Vec::with_capacity(ARTIFACTS.len());
    let mut ids = Vec::with_capacity(ARTIFACTS.len());
    let mut tree = Sha256::new();
    let mut total = 0_u64;
    for (name, kind) in ARTIFACTS {
        let item = items
            .iter()
            .find(|item| item.relative_path == name && item.kind == kind)
            .ok_or_else(failure)?;
        let (sha, length, id) = if flush {
            let (file, id) =
                open_export_file_for_flush(directory, OsStr::new(name)).map_err(storage)?;
            let (sha, length) = hash_file(&file)?;
            publication_hook("before-flush");
            file.sync_all().map_err(io_error)?;
            written.push(file);
            (sha, length, id)
        } else {
            let file = directory.open_file(Path::new(name)).map_err(storage)?;
            check_publication_streams(file.file(), false).map_err(storage)?;
            let (sha, length) = hash_file(file.file())?;
            let id = file.identity();
            handles.push(file);
            (sha, length, id)
        };
        if item.sha256 != sha || item.file_bytes != length {
            return Err(failure());
        }
        ids.push(id.into());
        total = total.checked_add(length).ok_or_else(failure)?;
        tree.update(name.as_bytes());
        tree.update(length.to_le_bytes());
        tree.update(sha.as_bytes());
    }
    check_names(directory)?;
    Ok(Tree {
        evidence: TreeEvidence {
            files: ids.try_into().map_err(|_| failure())?,
            sha256: format!("{:x}", tree.finalize()),
            file_bytes: total,
        },
        _handles: handles,
    })
}

fn check_names(directory: &DirectoryGuard) -> TaskResult<()> {
    let path = guarded_directory_path(directory).map_err(storage)?;
    let mut entries = fs::read_dir(path).map_err(io_error)?;
    let mut seen = [false; ARTIFACTS.len()];
    for entry in &mut entries {
        let name = entry.map_err(io_error)?.file_name();
        let index = ARTIFACTS
            .iter()
            .position(|(expected, _)| name == OsStr::new(expected))
            .ok_or_else(|| {
                error(
                    ErrorCode::VerificationFailed,
                    "unexpected entry in export tree",
                )
            })?;
        seen[index] = true;
    }
    if seen.contains(&false) {
        return Err(error(
            ErrorCode::VerificationFailed,
            "export tree is incomplete",
        ));
    }
    Ok(())
}

fn hash_file(mut file: &File) -> TaskResult<(String, u64)> {
    let mut sha = Sha256::new();
    let count = io::copy(&mut file, &mut sha).map_err(io_error)?;
    Ok((format!("{:x}", sha.finalize()), count))
}

fn fingerprint(evidence: &TreeEvidence) -> FileFingerprint {
    FileFingerprint {
        sha256: evidence.sha256.clone(),
        file_bytes: evidence.file_bytes,
    }
}

pub(super) fn publication_hook(point: &str) {
    #[cfg(test)]
    super::tests::crash_point(point);
    #[cfg(not(test))]
    let _ = point;
}

/// A settled export pinned to the directory and files verified in the same read.
pub(crate) struct PublishedExportRead {
    directory: DirectoryGuard,
    tree: Tree,
    items: Vec<liveclip_service::ExportItemReceipt>,
}

impl PublishedExportRead {
    pub(crate) fn directory_path(&self) -> TaskResult<PathBuf> {
        guarded_directory_path(&self.directory).map_err(storage)
    }

    pub(crate) fn video(&self, item_no: u64) -> TaskResult<(File, u64, &'static str)> {
        let item = self
            .items
            .iter()
            .find(|item| {
                item.item_no == item_no && item.relative_path == "clip.mp4" && item.kind == "video"
            })
            .ok_or_else(published_read_failure)?;
        let length = item.file_bytes.ok_or_else(published_read_failure)?;
        let guard = self
            .tree
            ._handles
            .first()
            .ok_or_else(published_read_failure)?;
        Ok((
            guard.file().try_clone().map_err(io_error)?,
            length,
            "video/mp4",
        ))
    }
}

fn published_read_failure() -> TaskError {
    error(
        ErrorCode::VerificationFailed,
        "settled export evidence unavailable",
    )
}

impl ExportDirectories {
    pub(crate) fn open_published(&self, export_id: &str) -> TaskResult<PublishedExportRead> {
        let store = &self.0.store;
        let receipt = store
            .exports()?
            .into_iter()
            .find(|entry| entry.export_id == export_id)
            .ok_or_else(|| error(ErrorCode::NotFound, "export not found"))?;
        if receipt.state != "published"
            || store.task(&receipt.task_id)?.state != liveclip_service::TaskState::Succeeded
        {
            return Err(published_read_failure());
        }
        let intent = store
            .export_intent(&receipt.task_id)?
            .filter(|intent| intent.state == IntentState::Published)
            .ok_or_else(published_read_failure)?;
        let Publication::Export(publication) = intent.publication else {
            return Err(published_read_failure());
        };
        if receipt.destination_key != publication.destination_key
            || receipt.items.len() != publication.items.len()
            || !publication
                .items
                .iter()
                .zip(&receipt.items)
                .enumerate()
                .all(|(index, (expected, item))| {
                    u64::try_from(index).ok() == Some(item.item_no)
                        && item.relative_path == expected.relative_path
                        && item.kind == expected.kind
                        && item.state == "published"
                        && item.error.is_none()
                        && item.sha256.as_deref() == Some(expected.sha256.as_str())
                        && item.file_bytes == Some(expected.file_bytes)
                        && item.verification.as_ref() == Some(&expected.verification)
                })
        {
            return Err(published_read_failure());
        }
        checked_key(&intent.intent_id)?;
        let stage = self.stage(&publication.staging_key)?;
        let verified = self.stage_verified(&publication)?;
        let journal: IntentEvidence =
            required_record(&self.0.ledger, &format!("intent-{}.json", intent.intent_id))?;
        if stage.export_id != export_id
            || stage.destination_key != publication.destination_key
            || journal.identity != stage.identity
            || journal.tree != verified
            || journal.publication != publication
        {
            return Err(published_read_failure());
        }
        let (destination, parent) = self.destination(&publication.destination_key)?;
        let directory = parent
            .directory()
            .map_err(storage)?
            .open_child_directory(Path::new(&destination.name))
            .map_err(storage)?;
        if stage.identity != directory.identity().into() {
            return Err(published_read_failure());
        }
        let tree = check_tree(&directory, &publication.items, false)?;
        if tree.evidence != verified {
            return Err(published_read_failure());
        }
        Ok(PublishedExportRead {
            directory,
            tree,
            items: receipt.items,
        })
    }
}
