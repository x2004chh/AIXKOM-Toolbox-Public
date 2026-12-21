//! Root-scoped SQLite storage for the Rust toolbox.
mod jobs;
mod lookup;
mod path;
mod qianchuan;
mod roster_scope;
mod service_store;

pub use jobs::*;
pub use lookup::*;
pub use path::{check_plain_file, check_single_link, checked_root, validate_relative};
pub use qianchuan::*;
pub use roster_scope::scope_key as roster_scope_key;
pub use service_store::*;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fmt, fs, io,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Sql(rusqlite::Error),
    Json(serde_json::Error),
    Schema(i64),
    CursorExpired { oldest: u64 },
    CursorAhead { latest: u64 },
    SequenceExhausted,
    LeaseLost,
    Invalid(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(_) => f.write_str("storage filesystem operation failed"),
            Self::Sql(_) => f.write_str("storage database operation failed"),
            Self::Json(_) => f.write_str("storage JSON conversion failed"),
            Self::Schema(version) => write!(f, "unsupported storage schema {version}"),
            Self::CursorExpired { oldest } => {
                write!(f, "expired event cursor; minimum is {oldest}")
            }
            Self::CursorAhead { latest } => write!(f, "future event cursor; maximum is {latest}"),
            Self::SequenceExhausted => f.write_str("event sequence exhausted"),
            Self::LeaseLost => f.write_str("job lease absent, expired, or replaced"),
            Self::Invalid(reason) => f.write_str(reason),
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}
impl From<rusqlite::Error> for Error {
    fn from(value: rusqlite::Error) -> Self {
        Self::Sql(value)
    }
}
impl From<serde_json::Error> for Error {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

const DB: &str = "toolbox-rust.sqlite3";
const APP_ID: i64 = 0x41495838;
pub const SCHEMA_VERSION: i64 = 6;

const MIGRATIONS: [&str; SCHEMA_VERSION as usize] = [
    include_str!("schema/v1.sql"),
    include_str!("schema/v2.sql"),
    include_str!("schema/v3.sql"),
    include_str!("schema/v4.sql"),
    include_str!("schema/v5.sql"),
    include_str!("schema/v6.sql"),
];

/// The caller selects an explicit root. Each operation opens its own connection.
#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
}

#[derive(Clone, Copy)]
pub enum DocumentKind {
    Setting,
    Preset,
    Template,
}

impl DocumentKind {
    fn key(self) -> &'static str {
        match self {
            Self::Setting => "setting",
            Self::Preset => "preset",
            Self::Template => "template",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LegacyRecord {
    pub source_path: String,
    pub source_table: String,
    pub source_key: String,
    pub source_version: String,
    pub migration_batch: String,
    pub payload: Value,
}

impl Store {
    pub fn open(root: &Path) -> Result<Self> {
        let root = checked_root(root)?;
        fs::create_dir_all(&root)?;
        let store = Self { root };
        let mut db = store.connect()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        let app: i64 = tx.pragma_query_value(None, "application_id", |r| r.get(0))?;
        if !(0..=SCHEMA_VERSION).contains(&version) || (app != APP_ID && (app != 0 || version != 0))
        {
            return Err(Error::Schema(version));
        }
        if version == 0 {
            let objects: i64 =
                tx.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))?;
            if objects != 0 {
                return Err(Error::Schema(version));
            }
            tx.pragma_update(None, "application_id", APP_ID)?;
        }
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
            if index == 5 {
                service_store::check_v6_names(&tx)?;
            }
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", index + 1)?;
        }
        tx.commit()?;
        let mode: String = db.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(Error::Invalid("WAL unavailable"));
        }
        Ok(store)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn connect(&self) -> Result<Connection> {
        let root = checked_root(&self.root)?;
        if root != self.root {
            return Err(Error::Invalid("storage root moved"));
        }
        for name in [
            DB,
            "toolbox-rust.sqlite3-wal",
            "toolbox-rust.sqlite3-shm",
            "toolbox-rust.sqlite3-journal",
        ] {
            if check_plain_file(&root.join(name))? {
                match fs::File::open(root.join(name)) {
                    Ok(file) => check_single_link(&file)?,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        let db = Connection::open(root.join(DB))?;
        #[cfg(windows)]
        {
            use rusqlite::ffi;

            // Last-close deletion can leave a concurrent sidecar check holding
            // an unlinked file. Keep the names and let SQLite truncate the WAL
            // after a successful final checkpoint.
            let mut persist: std::ffi::c_int = 1;
            // SAFETY: the connection owns a live main database handle and this
            // file control takes a pointer to an int for the duration of the call.
            let status = unsafe {
                ffi::sqlite3_file_control(
                    db.handle(),
                    c"main".as_ptr(),
                    ffi::SQLITE_FCNTL_PERSIST_WAL,
                    (&mut persist as *mut std::ffi::c_int).cast(),
                )
            };
            if status != ffi::SQLITE_OK {
                return Err(rusqlite::Error::SqliteFailure(ffi::Error::new(status), None).into());
            }
            db.pragma_update(None, "journal_size_limit", 0)?;
        }
        db.busy_timeout(Duration::from_secs(12))?;
        db.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF; PRAGMA synchronous=FULL;",
        )?;
        Ok(db)
    }

    fn write<T>(&self, action: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut db = self.connect()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = action(&tx)?;
        tx.commit()?;
        Ok(value)
    }

    pub fn read_snapshot<T>(
        &self,
        action: impl FnOnce(&ReadSnapshot<'_>) -> Result<T>,
    ) -> Result<T> {
        let mut db = self.connect()?;
        db.pragma_update(None, "query_only", true)?;
        let tx = db.transaction()?;
        let value = action(&ReadSnapshot(&tx))?;
        tx.commit()?;
        Ok(value)
    }

    /// Apply a group of setting, preset or template changes in one transaction.
    /// Passing None removes that document.
    pub fn update_documents(&self, changes: &[(DocumentKind, &str, Option<&Value>)]) -> Result<()> {
        self.write(|tx| BatchWrite(tx).update_documents(changes))
    }

    /// Persist one import checkpoint. Historical rows are isolated from live work.
    pub fn record_legacy(&self, rows: &[LegacyRecord]) -> Result<Vec<bool>> {
        self.write(|tx| {
            rows.iter()
                .map(|row| {
                    Ok(tx.execute(
                        "INSERT INTO legacy_records VALUES (?1,?2,?3,?4,?5,?6)
                ON CONFLICT(source_path,source_table,source_key,source_version) DO NOTHING",
                        params![
                            row.source_path,
                            row.source_table,
                            row.source_key,
                            row.source_version,
                            row.migration_batch,
                            serde_json::to_string(&row.payload)?
                        ],
                    )? == 1)
                })
                .collect()
        })
    }

    pub fn set_relocation(&self, original: &str, replacement: &Path) -> Result<()> {
        let replacement = path::checked_path(replacement)?;
        let replacement = replacement
            .to_str()
            .ok_or(Error::Invalid("invalid replacement path"))?;
        self.write(|tx| {
            tx.execute(
                "INSERT INTO legacy_relocations VALUES (?1,?2)
                ON CONFLICT(original) DO UPDATE SET replacement=excluded.replacement",
                params![original, replacement],
            )?;
            Ok(())
        })
    }

    /// Persist a complete replacement using a temporary file on the same volume.
    pub fn atomic_write(&self, relative: &Path, data: &[u8]) -> Result<()> {
        validate_relative(relative)?;
        let target = self.root.join(relative);
        let parent = checked_root(target.parent().ok_or(Error::Invalid("missing parent"))?)?;
        if !parent.starts_with(&self.root) || parent.join(target.file_name().unwrap()) != target {
            return Err(Error::Invalid("file path leaves storage root"));
        }
        if parent == self.root
            && target
                .file_name()
                .unwrap()
                .to_string_lossy()
                .to_ascii_lowercase()
                .starts_with(DB)
        {
            return Err(Error::Invalid("reserved database filename"));
        }
        fs::create_dir_all(&parent)?;
        check_plain_file(&target)?;
        let mut temp = tempfile::NamedTempFile::new_in(&parent)?;
        temp.write_all(data)?;
        temp.as_file().sync_all()?;
        temp.persist(target).map_err(|error| error.error)?;
        #[cfg(unix)]
        fs::File::open(parent)?.sync_all()?;
        Ok(())
    }
}

pub struct ReadSnapshot<'a>(&'a Connection);

impl BatchWrite<'_> {
    /// Document changes participate in the caller's existing write transaction.
    pub fn update_documents(&self, changes: &[(DocumentKind, &str, Option<&Value>)]) -> Result<()> {
        for (kind, key, value) in changes {
            if let Some(value) = value {
                self.0.execute(
                    "INSERT INTO documents VALUES (?1,?2,?3) ON CONFLICT(kind,key) DO UPDATE SET payload=excluded.payload",
                    params![kind.key(), key, serde_json::to_string(value)?],
                )?;
            } else {
                self.0.execute(
                    "DELETE FROM documents WHERE kind=?1 AND key=?2",
                    params![kind.key(), key],
                )?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod document_batch_tests {
    use super::*;
    #[test]
    fn documents_commit_and_rollback_with_business_rows() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let value = serde_json::json!({"applied":true});
        store
            .batch_transaction(|tx| {
                tx.replace_preference(Some(""), Some("palette"), "old")?;
                tx.update_documents(&[(DocumentKind::Setting, "upgrade", Some(&value))])
            })
            .unwrap();
        let failed: Result<()> = store.batch_transaction(|tx| {
            tx.replace_preference(Some(""), Some("palette"), "new")?;
            tx.update_documents(&[(DocumentKind::Setting, "upgrade", None)])?;
            Err(Error::Invalid("synthetic failure"))
        });
        assert!(failed.is_err());
        store
            .read_snapshot(|r| {
                assert_eq!(
                    r.preference(Some(""), Some("palette"))?.as_deref(),
                    Some("old")
                );
                assert_eq!(r.document(DocumentKind::Setting, "upgrade")?, Some(value));
                Ok(())
            })
            .unwrap();
    }
}

impl ReadSnapshot<'_> {
    pub fn document(&self, kind: DocumentKind, key: &str) -> Result<Option<Value>> {
        let raw: Option<String> = self
            .0
            .query_row(
                "SELECT payload FROM documents WHERE kind=?1 AND key=?2",
                params![kind.key(), key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(raw.map(|value| serde_json::from_str(&value)).transpose()?)
    }

    pub fn legacy_records(
        &self,
        source_path: &str,
        source_table: &str,
    ) -> Result<Vec<LegacyRecord>> {
        let mut stmt = self.0.prepare(
            "SELECT source_key,source_version,migration_batch,payload
            FROM legacy_records WHERE source_path=?1 AND source_table=?2 ORDER BY rowid",
        )?;
        let mut rows = stmt.query(params![source_path, source_table])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            result.push(LegacyRecord {
                source_path: source_path.into(),
                source_table: source_table.into(),
                source_key: row.get(0)?,
                source_version: row.get(1)?,
                migration_batch: row.get(2)?,
                payload: serde_json::from_str(&row.get::<_, String>(3)?)?,
            });
        }
        Ok(result)
    }

    pub fn relocation(&self, original: &str) -> Result<Option<PathBuf>> {
        Ok(self
            .0
            .query_row(
                "SELECT replacement FROM legacy_relocations WHERE original=?1",
                [original],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .map(PathBuf::from))
    }
}

#[cfg(test)]
mod tests;
