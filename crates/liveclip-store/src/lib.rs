#![forbid(unsafe_code)]

mod capture_state;
mod db;
mod events;
mod export_execution;
mod frozen_export;
mod host_media;
mod legacy_import;
mod management;
mod media_expiry;
mod metadata;
mod page_reads;
mod preview;
mod publication;
mod queue;
mod recording_associations;
mod review;
mod schema;
mod source_authorization;
mod speech;
mod task_history;
mod types;

mod capture_projection;
pub use capture_projection::*;
pub use capture_state::*;
pub use export_execution::*;
pub use frozen_export::*;
pub use host_media::*;
pub use legacy_import::*;
pub use management::*;
pub use media_expiry::*;
pub use metadata::*;
pub use page_reads::*;
pub use preview::*;
pub use publication::*;
pub use queue::{
    BroadcastRegistration, ExpiredLeaseCursor, ExpiredLeasePage, ExpiredLeaseScope, StoredClaim,
    WorkCompletion,
};
pub use recording_associations::*;
pub use review::*;
pub use source_authorization::*;
pub use speech::*;
pub use task_history::TaskHistoryRow;
pub use types::*;

use rusqlite::{Connection, OpenFlags};
use std::error::Error;
use std::fmt;
use std::fs::{self, Metadata};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

pub use schema::{APPLICATION_ID, SCHEMA_VERSION};

const LIVECLIP_DIR: &str = "liveclip-v2";
const DATABASE_NAME: &str = "liveclip.sqlite3";

/// The private LiveClip database. The caller provides an already validated data root.
#[derive(Debug, Clone)]
pub struct LiveclipStore {
    database_path: PathBuf,
    import_root: Option<PathBuf>,
}

#[derive(Debug)]
pub enum OpenError {
    InvalidRoot,
    InvalidStoragePath,
    ForeignDatabase { application_id: i64 },
    UnsupportedVersion { found: i64, supported: i64 },
    MigrationChecksumMismatch { version: i64 },
    MissingMigrationRecord { version: i64 },
    WalUnavailable,
    Io(io::Error),
    Sqlite(rusqlite::Error),
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRoot => f.write_str("expected an existing, validated absolute data root"),
            Self::InvalidStoragePath => f.write_str("invalid LiveClip database or sidecar path"),
            Self::ForeignDatabase { application_id } => {
                write!(
                    f,
                    "unrecognized LiveClip database application ID {application_id:#x}"
                )
            }
            Self::UnsupportedVersion { found, supported } => {
                write!(
                    f,
                    "unsupported LiveClip schema {found} (current schema: {supported})"
                )
            }
            Self::MissingMigrationRecord { version } => {
                write!(f, "LiveClip migration {version} record missing")
            }
            Self::MigrationChecksumMismatch { version } => {
                write!(
                    f,
                    "LiveClip migration {version} checksum or history mismatch"
                )
            }
            Self::WalUnavailable => f.write_str("LiveClip database requires SQLite WAL"),
            Self::Io(error) => fmt::Display::fmt(error, f),
            Self::Sqlite(error) => fmt::Display::fmt(error, f),
        }
    }
}

impl Error for OpenError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Sqlite(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for OpenError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<rusqlite::Error> for OpenError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl LiveclipStore {
    pub fn open(data_root: &Path) -> Result<Self, OpenError> {
        if !data_root.is_absolute()
            || data_root
                .components()
                .any(|part| matches!(part, Component::ParentDir))
            || !data_root.is_dir()
        {
            return Err(OpenError::InvalidRoot);
        }

        let directory = data_root.join(LIVECLIP_DIR);
        match fs::create_dir(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        check_storage_paths(&directory)?;

        let database_path = directory.join(DATABASE_NAME);
        let mut db = Connection::open_with_flags(
            &database_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )?;
        configure_connection(&db)?;
        schema::migrate(&mut db)?;
        let mode: String =
            db.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(OpenError::WalUnavailable);
        }
        Ok(Self {
            database_path,
            import_root: None,
        })
    }

    /// A second private directory for new imports. Records remain relative.
    pub fn with_import_root(mut self, root: PathBuf) -> Result<Self, OpenError> {
        if !root.is_absolute()
            || root.components().any(|c| matches!(c, Component::ParentDir))
            || !root.join("media").is_dir()
        {
            return Err(OpenError::InvalidStoragePath);
        }
        self.import_root = Some(root);
        Ok(self)
    }

    pub fn import_directory(&self) -> PathBuf {
        self.import_root
            .as_deref()
            .unwrap_or(self.storage_directory())
            .join("media")
    }

    /// Leave original imports and in-flight cleanup on their original volume.
    pub fn import_parent(&self, reference: &str) -> &Path {
        let local = self.storage_directory();
        let Some(volume) = &self.import_root else {
            return local;
        };
        if !valid_registered_media_ref(reference) {
            return local;
        }
        let original = local.join("media");
        if original.join(reference).try_exists().unwrap_or(true)
            || original
                .join(format!("expired-{reference}"))
                .try_exists()
                .unwrap_or(true)
        {
            return local;
        }
        volume
    }

    pub fn managed_parent(&self, relative: &str) -> &Path {
        if let Some((reference, _)) = relative
            .strip_prefix("media/")
            .and_then(|s| s.split_once('/'))
        {
            return self.import_parent(reference);
        }
        self.storage_directory()
    }

    pub fn database_path(&self) -> &Path {
        &self.database_path
    }
}

#[cfg(windows)]
fn is_redirected(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_redirected(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink()
}

fn check_storage_paths(directory: &Path) -> Result<(), OpenError> {
    let metadata = fs::symlink_metadata(directory)?;
    if !metadata.is_dir() || is_redirected(&metadata) {
        return Err(OpenError::InvalidStoragePath);
    }
    for name in [
        DATABASE_NAME,
        "liveclip.sqlite3-wal",
        "liveclip.sqlite3-shm",
        "liveclip.sqlite3-journal",
    ] {
        match fs::symlink_metadata(directory.join(name)) {
            Ok(metadata) if !metadata.is_file() || is_redirected(&metadata) => {
                return Err(OpenError::InvalidStoragePath);
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }

    Ok(())
}

fn configure_connection(db: &Connection) -> Result<(), OpenError> {
    db.busy_timeout(Duration::from_secs(12))?;
    db.execute_batch(
        "PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF; PRAGMA synchronous=FULL;",
    )?;
    Ok(())
}
