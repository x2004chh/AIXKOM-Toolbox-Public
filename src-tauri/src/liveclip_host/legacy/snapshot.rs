use crate::liveclip_host::fault;
use liveclip_legacy::{LegacyAdapter, PreviewReport, WorkspaceAccess};
use liveclip_service::{ErrorCode, TaskError, TaskResult};
use media_process::{DirectoryGuard, FileGuard, FileIdentity};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

// These are the L4 inventory trees and database families. Only database bytes are read.
const TREES: &[&str] = &[
    "videos",
    "data/recorder/recording-sessions",
    "data/recorder/recording-metadata",
    "data/projects",
    "data/transcript-cache",
    "models",
];
const DATABASES: &[&str] = &[
    "data/studio.sqlite",
    "data/recorder/rlive.db",
    "data/recorder/article-numbers.sqlite3",
];
const SIDECARS: &[&str] = &["", "-wal", "-shm", "-journal"];
const MAX_ENTRIES: usize = 20_000;
const MAX_DATABASE_BYTES: u64 = 512 * 1024 * 1024;

pub(super) struct OfflineRoot {
    path: PathBuf,
    directory: DirectoryGuard,
    workspace_id: String,
}

pub(super) struct SnapshotProof {
    hash: [u8; 32],
    identity: FileIdentity,
    _directories: Vec<DirectoryGuard>,
    _files: Vec<FileGuard>,
}

impl SnapshotProof {
    pub(super) fn hash(&self) -> [u8; 32] {
        self.hash
    }
}

impl OfflineRoot {
    pub(super) fn new(path: PathBuf, directory: DirectoryGuard) -> TaskResult<Self> {
        let mut hash = Sha256::new();
        hash.update(b"liveclip-l4-offline-workspace-v1");
        hash.update(
            directory
                .volume()
                .guid_root()
                .as_os_str()
                .as_encoded_bytes(),
        );
        hash.update(directory.identity().file_id);
        let root = Self {
            path,
            directory,
            workspace_id: format!("offline-{:x}", hash.finalize()),
        };
        root.check_root()?;
        Ok(root)
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn inspect(&self) -> TaskResult<(PreviewReport, [u8; 32])> {
        let held = self.prove()?;
        let report = LegacyAdapter::new(self.access(&held)).preview_with_report(self.path())?;
        if self.prove()?.hash() != held.hash() {
            return Err(changed());
        }
        Ok((report, held.hash()))
    }

    pub(super) fn access<'a>(&'a self, proof: &'a SnapshotProof) -> OfflineAccess<'a> {
        OfflineAccess { root: self, proof }
    }

    fn check_root(&self) -> TaskResult<()> {
        let current = DirectoryGuard::open(&self.path).map_err(|_| changed())?;
        if current.volume() != self.directory.volume()
            || current.identity() != self.directory.identity()
        {
            return Err(changed());
        }
        Ok(())
    }

    pub(super) fn prove(&self) -> TaskResult<SnapshotProof> {
        self.check_root()?;
        let mut scan = Scan {
            root: self,
            hash: Sha256::new(),
            directories: Vec::new(),
            files: Vec::new(),
        };
        for tree in TREES {
            if let Some(directory) = scan.directory(Path::new(tree))? {
                scan.children(Path::new(tree), &directory, 0)?;
            }
        }
        for db in DATABASES {
            let path = Path::new(db);
            let parent = path.parent().ok_or_else(changed)?;
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(changed)?;
            let Some(directory) = scan.directory(parent)? else {
                continue;
            };
            for suffix in SIDECARS {
                let name = format!("{name}{suffix}");
                let relative = parent.join(&name);
                if present(&self.path.join(&relative))? {
                    let file = directory
                        .open_file(Path::new(&name))
                        .map_err(|_| changed())?;
                    scan.file(&relative, file, true)?;
                } else {
                    scan.entry(&relative, 0)?;
                }
            }
        }
        Ok(SnapshotProof {
            hash: scan.hash.finalize().into(),
            identity: self.directory.identity(),
            _directories: scan.directories,
            _files: scan.files,
        })
    }
}

pub(super) struct OfflineAccess<'a> {
    root: &'a OfflineRoot,
    proof: &'a SnapshotProof,
}

impl<'a> WorkspaceAccess for OfflineAccess<'a> {
    type StopGuard = &'a SnapshotProof;

    fn acquire_stopped(&self, old_root: &Path) -> TaskResult<(String, Self::StopGuard)> {
        if self.root.path != old_root || self.proof.identity != self.root.directory.identity() {
            return Err(changed());
        }
        self.root.check_root()?;
        Ok((self.root.workspace_id.clone(), self.proof))
    }
}

struct Scan<'a> {
    root: &'a OfflineRoot,
    hash: Sha256,
    directories: Vec<DirectoryGuard>,
    files: Vec<FileGuard>,
}

impl Scan<'_> {
    fn entry(&mut self, relative: &Path, tag: u8) -> TaskResult<()> {
        if self.directories.len() + self.files.len() >= MAX_ENTRIES {
            return Err(limit());
        }
        let path = relative.as_os_str().as_encoded_bytes();
        self.hash.update([tag]);
        self.hash.update((path.len() as u64).to_le_bytes());
        self.hash.update(path);
        Ok(())
    }

    fn directory(&mut self, relative: &Path) -> TaskResult<Option<DirectoryGuard>> {
        let mut held = self.root.directory.clone();
        let mut cursor = PathBuf::new();
        for component in relative.components() {
            let name = Path::new(component.as_os_str());
            cursor.push(name);
            if !present(&self.root.path.join(&cursor))? {
                self.entry(&cursor, 0)?;
                return Ok(None);
            }
            held = held.open_child_directory(name).map_err(|_| changed())?;
            self.keep_directory(&cursor, &held)?;
        }
        Ok(Some(held))
    }

    fn keep_directory(&mut self, relative: &Path, held: &DirectoryGuard) -> TaskResult<()> {
        self.entry(relative, 1)?;
        self.hash.update(held.identity().file_id);
        self.directories.push(held.clone());
        Ok(())
    }

    fn file(&mut self, relative: &Path, held: FileGuard, hash_contents: bool) -> TaskResult<()> {
        self.entry(relative, if hash_contents { 3 } else { 2 })?;
        let size = held.file().metadata().map_err(|_| changed())?.len();
        self.hash.update(held.identity().file_id);
        self.hash.update(size.to_le_bytes());
        if hash_contents {
            if size > MAX_DATABASE_BYTES {
                return Err(limit());
            }
            let mut digest = Sha256::new();
            if io::copy(&mut held.file().take(MAX_DATABASE_BYTES + 1), &mut digest)
                .map_err(|_| changed())?
                != size
            {
                return Err(changed());
            }
            self.hash.update(digest.finalize());
        }
        self.files.push(held);
        Ok(())
    }

    fn children(&mut self, relative: &Path, held: &DirectoryGuard, depth: u8) -> TaskResult<()> {
        if depth >= 40 {
            return Err(limit());
        }
        let mut entries = Vec::new();
        for entry in fs::read_dir(self.root.path.join(relative)).map_err(|_| changed())? {
            if entries.len() >= MAX_ENTRIES {
                return Err(limit());
            }
            entries.push(entry.map_err(|_| changed())?);
        }
        entries.sort_unstable_by_key(|entry| entry.file_name());
        for entry in entries {
            let name = entry.file_name();
            let path = relative.join(&name);
            let kind = entry.file_type().map_err(|_| changed())?;
            if kind.is_dir() {
                let directory = held
                    .open_child_directory(Path::new(&name))
                    .map_err(|_| changed())?;
                self.keep_directory(&path, &directory)?;
                self.children(&path, &directory, depth + 1)?;
            } else {
                let file = held.open_file(Path::new(&name)).map_err(|_| changed())?;
                self.file(&path, file, false)?;
            }
        }
        Ok(())
    }
}

fn present(path: &Path) -> TaskResult<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(changed()),
    }
}

fn changed() -> TaskError {
    fault(
        ErrorCode::VerificationFailed,
        "liveclip_legacy_snapshot_unverified",
        false,
    )
}

fn limit() -> TaskError {
    fault(
        ErrorCode::CapabilityUnavailable,
        "liveclip_legacy_snapshot_limit",
        false,
    )
}
