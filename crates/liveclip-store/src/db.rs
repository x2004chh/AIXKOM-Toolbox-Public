use crate::*;
use rusqlite::{Connection, OpenFlags, Row, Transaction, TransactionBehavior, types::Type};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};

impl LiveclipStore {
    pub(crate) fn write<T>(
        &self,
        action: impl FnOnce(&Transaction<'_>) -> TaskResult<T>,
    ) -> TaskResult<T> {
        self.write_using(None, action)
    }

    pub(crate) fn write_with_timeout<T>(
        &self,
        timeout: Duration,
        action: impl FnOnce(&Transaction<'_>) -> TaskResult<T>,
    ) -> TaskResult<T> {
        self.write_using(Some(timeout), action)
    }

    fn write_using<T>(
        &self,
        timeout: Option<Duration>,
        action: impl FnOnce(&Transaction<'_>) -> TaskResult<T>,
    ) -> TaskResult<T> {
        let mut db = self.connect()?;
        if let Some(timeout) = timeout {
            db.busy_timeout(timeout)?;
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        super::schema::validate_open_database(&tx)?;
        let output = action(&tx)?;
        tx.commit()?;
        Ok(output)
    }

    pub(crate) fn read<T>(
        &self,
        action: impl FnOnce(&Transaction<'_>) -> TaskResult<T>,
    ) -> TaskResult<T> {
        self.read_using(None, action)
    }

    pub(crate) fn read_with_timeout<T>(
        &self,
        timeout: Duration,
        action: impl FnOnce(&Transaction<'_>) -> TaskResult<T>,
    ) -> TaskResult<T> {
        self.read_using(Some(timeout), action)
    }

    fn read_using<T>(
        &self,
        timeout: Option<Duration>,
        action: impl FnOnce(&Transaction<'_>) -> TaskResult<T>,
    ) -> TaskResult<T> {
        let mut db = self.connect()?;
        if let Some(timeout) = timeout {
            db.busy_timeout(timeout)?;
        }
        db.pragma_update(None, "query_only", true)?;
        let tx = db.transaction()?;
        super::schema::validate_open_database(&tx)?;
        let output = action(&tx)?;
        tx.commit()?;
        Ok(output)
    }

    fn connect(&self) -> TaskResult<Connection> {
        // A concurrent last WAL close can make a sidecar briefly inaccessible
        // on Windows. Re-open and revalidate paths before starting a transaction.
        // Never replay a write, or keep waiting after SQLite's busy timeout.
        retry_open(|| self.connect_once())
    }

    fn connect_once(&self) -> TaskResult<Connection> {
        let path = self.database_path();
        let directory = path.parent().ok_or(OpenError::InvalidStoragePath)?;
        super::check_storage_paths(directory)?;
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        super::configure_connection(&db)?;
        Ok(db)
    }

    pub fn storage_directory(&self) -> &Path {
        self.database_path()
            .parent()
            .expect("private database has a parent")
    }
}

fn retry_open<T>(mut open: impl FnMut() -> TaskResult<T>) -> TaskResult<T> {
    let started = std::time::Instant::now();
    for delay in [10, 30, 80, 150] {
        match open() {
            Err(e)
                if matches!(
                    e.code,
                    ErrorCode::StorageUnavailable | ErrorCode::StorageBusy
                ) && started.elapsed() < Duration::from_millis(500) =>
            {
                std::thread::sleep(Duration::from_millis(delay));
            }
            other => return other,
        }
    }
    open()
}

#[test]
fn only_transient_connection_failures_can_retry_before_a_transaction() {
    let mut tries = 0;
    let opened = retry_open(|| {
        tries += 1;
        match tries {
            1 => Err(failure(
                ErrorCode::StorageUnavailable,
                "sidecar unavailable",
            )),
            2 => Err(failure(ErrorCode::StorageBusy, "busy")),
            _ => Ok(10),
        }
    });
    assert_eq!(opened.unwrap(), 10);
    assert_eq!(tries, 3);
    let mut blocked = 0;
    let result = retry_open::<()>(|| {
        blocked += 1;
        Err(failure(ErrorCode::MigrationMismatch, "wrong schema"))
    });
    assert_eq!(result.unwrap_err().code, ErrorCode::MigrationMismatch);
    assert_eq!(blocked, 1);
}

impl From<OpenError> for TaskError {
    fn from(error: OpenError) -> Self {
        match error {
            OpenError::UnsupportedVersion { .. } => {
                failure(ErrorCode::SchemaUnsupported, "unsupported database version")
            }
            OpenError::MigrationChecksumMismatch { .. }
            | OpenError::MissingMigrationRecord { .. } => {
                failure(ErrorCode::MigrationMismatch, "invalid migration history")
            }
            OpenError::Sqlite(error) => error.into(),
            OpenError::InvalidRoot => failure(ErrorCode::InvalidInput, "invalid data root"),
            _ => failure(
                ErrorCode::StorageUnavailable,
                "LiveClip storage unavailable",
            ),
        }
    }
}

impl From<rusqlite::Error> for TaskError {
    fn from(error: rusqlite::Error) -> Self {
        use rusqlite::ErrorCode as SqlCode;
        match error.sqlite_error_code() {
            Some(SqlCode::DatabaseBusy | SqlCode::DatabaseLocked) => TaskError {
                retryable: true,
                ..failure(ErrorCode::StorageBusy, "LiveClip database busy")
            },
            Some(SqlCode::DiskFull) => failure(ErrorCode::DiskFull, "LiveClip disk full"),
            Some(SqlCode::ConstraintViolation) => invalid("record violates a storage constraint"),
            _ => failure(
                ErrorCode::StorageUnavailable,
                "LiveClip database operation failed",
            ),
        }
    }
}

impl From<serde_json::Error> for TaskError {
    fn from(_: serde_json::Error) -> Self {
        invalid("invalid JSON data")
    }
}

pub(crate) fn failure(code: ErrorCode, message: &str) -> TaskError {
    TaskError {
        code,
        message: message.into(),
        retryable: false,
        retry_at_ms: None,
    }
}

pub(crate) fn invalid(message: &str) -> TaskError {
    failure(ErrorCode::InvalidInput, message)
}

pub(crate) fn required_id(value: &str) -> TaskResult<()> {
    if value.trim().is_empty() || value.len() > 512 || value.contains('\0') {
        return Err(invalid("invalid identifier"));
    }
    Ok(())
}

pub(crate) fn require_revision(value: u64) -> TaskResult<()> {
    if !(1..=MAX_SAFE_SEQUENCE).contains(&value) {
        return Err(invalid("invalid revision"));
    }
    Ok(())
}

pub(crate) fn next_counter(value: u64) -> TaskResult<u64> {
    if value >= MAX_SAFE_SEQUENCE {
        return Err(failure(
            ErrorCode::CounterExhausted,
            "LiveClip counter exhausted",
        ));
    }
    Ok(value + 1)
}

pub(crate) fn json<T: Serialize>(value: &T) -> TaskResult<String> {
    Ok(serde_json::to_string(value)?)
}

pub(crate) fn canonical_hash<T: Serialize>(value: &T) -> TaskResult<String> {
    let mut canonical = serde_json::to_value(value)?;
    canonical.sort_all_objects();
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&canonical)?)
    ))
}

pub(crate) fn from_json<T: DeserializeOwned>(row: &Row<'_>, column: usize) -> rusqlite::Result<T> {
    let value: String = row.get(column)?;
    serde_json::from_str(&value).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(column, Type::Text, Box::new(error))
    })
}

pub(crate) fn optional_json<T: DeserializeOwned>(
    row: &Row<'_>,
    column: usize,
) -> rusqlite::Result<Option<T>> {
    let value: Option<String> = row.get(column)?;
    value
        .map(|value| {
            serde_json::from_str(&value).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(column, Type::Text, Box::new(error))
            })
        })
        .transpose()
}

pub(crate) fn enum_sql<T: Serialize>(value: T) -> TaskResult<String> {
    match serde_json::to_value(value)? {
        Value::String(value) => Ok(value),
        _ => Err(invalid("invalid enum representation")),
    }
}

pub(crate) fn sql_enum<T: DeserializeOwned>(row: &Row<'_>, column: usize) -> rusqlite::Result<T> {
    serde_json::from_value(Value::String(row.get(column)?)).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(column, Type::Text, Box::new(error))
    })
}

pub(crate) fn random_id(db: &Connection) -> TaskResult<String> {
    // RFC 4122 v4 with SQLite's random generator. No target-specific RNG dependency.
    Ok(db.query_row(
        "SELECT lower(hex(randomblob(4)) || '-' || hex(randomblob(2)) ||
          '-4' || substr(hex(randomblob(2)), 2) || '-' ||
          substr('89ab', (random() & 3) + 1, 1) || substr(hex(randomblob(2)), 2) ||
          '-' || hex(randomblob(6)))",
        [],
        |row| row.get(0),
    )?)
}

pub(crate) fn require_hash(value: &str) -> TaskResult<()> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        return Err(invalid("expected lowercase SHA-256"));
    }
    Ok(())
}

#[test]
fn real_sqlite_full_maps_to_legacy_disk_full_and_rolls_back() {
    let root = tempfile::tempdir().unwrap();
    let store = LiveclipStore::open(root.path()).unwrap();
    let error = store
        .write(|tx| {
            let pages: i64 = tx.pragma_query_value(None, "page_count", |row| row.get(0))?;
            tx.pragma_update(None, "max_page_count", pages)?;
            tx.execute("CREATE TABLE full_probe (payload BLOB)", [])?;
            tx.execute("INSERT INTO full_probe VALUES(zeroblob(1048576))", [])?;
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::DiskFull);
    store
        .read(|tx| {
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='full_probe')",
                [],
                |row| row.get(0),
            )?;
            assert!(!exists);
            Ok(())
        })
        .unwrap();
}
