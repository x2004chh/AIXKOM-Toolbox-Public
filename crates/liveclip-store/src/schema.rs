use crate::OpenError;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use sha2::{Digest, Sha256};

pub const APPLICATION_ID: i64 = 0x414c_4332; // ALC2, AIXKOM LiveClip v2.
pub const SCHEMA_VERSION: i64 = 8;

const INITIAL_SQL: &str = include_str!("schema/0001_liveclip_initial.sql");
const INITIAL_CHECKSUM: &str = "ad0fe4950068e438b2612f906a5f06dc845e4471a7ee8d12f84ffd64108ab3e0";

const PAGE_METADATA_SQL: &str = include_str!("schema/0002_liveclip_page_metadata.sql");
const PAGE_METADATA_CHECKSUM: &str =
    "b077f5829e7c50ab1000750a34d3c5b2e225423af8ddbbb417df6ead92f9efc3";

const EVIDENCE_SQL: &str = include_str!("schema/0003_liveclip_export_evidence.sql");
const EVIDENCE_CHECKSUM: &str = "cb95a125f61aff54bb40ac27d1e772a0b78cbb5617106b5ace9e74729d538f3b";
const EXPORT_EXECUTION_SQL: &str = include_str!("schema/0004_liveclip_export_execution.sql");
const EXPORT_EXECUTION_CHECKSUM: &str =
    "e1bb5c6f334edca21062d7588bc3f02f35253d5b4732ed624a135ef24b4de3c4";
const LEGACY_IMPORT_SQL: &str = include_str!("schema/0005_liveclip_legacy_import.sql");
const LEGACY_IMPORT_CHECKSUM: &str =
    "66473aab2abb77480aaaabeb25f131fa3b16e8a93eb35a8690070eea1c7057c8";
const CAPTURE_PROJECTION_SQL: &str = include_str!("schema/0006_liveclip_capture_projection.sql");
const CAPTURE_PROJECTION_CHECKSUM: &str =
    "a58c08be7d0551cf244f1be454bb11844a806802e335c3186946ba0a5ae2dab3";
const HOST_MEDIA_SQL: &str = include_str!("schema/0007_liveclip_host_media.sql");
const HOST_MEDIA_CHECKSUM: &str =
    "44821051f42732c92ff47c9fe88f3d4cfa768c7d994a5d7292aedb47ca26f7a8";
const SOURCE_AUTH_SQL: &str = include_str!("schema/0008_liveclip_source_authorization.sql");
const SOURCE_AUTH_CHECKSUM: &str =
    "8b7a0fab92e69806de7d1dfeaae446b6d81c272565327477012e9b376fa219fa";
const MIGRATIONS: [(i64, &str, &str); 8] = [
    (1, INITIAL_SQL, INITIAL_CHECKSUM),
    (2, PAGE_METADATA_SQL, PAGE_METADATA_CHECKSUM),
    (3, EVIDENCE_SQL, EVIDENCE_CHECKSUM),
    (4, EXPORT_EXECUTION_SQL, EXPORT_EXECUTION_CHECKSUM),
    (5, LEGACY_IMPORT_SQL, LEGACY_IMPORT_CHECKSUM),
    (6, CAPTURE_PROJECTION_SQL, CAPTURE_PROJECTION_CHECKSUM),
    (7, HOST_MEDIA_SQL, HOST_MEDIA_CHECKSUM),
    (8, SOURCE_AUTH_SQL, SOURCE_AUTH_CHECKSUM),
];

pub(super) fn migrate(db: &mut Connection) -> Result<(), OpenError> {
    let preflight = db.transaction()?;
    inspect_header(&preflight)?;
    preflight.commit()?;

    for (number, sql, checksum) in MIGRATIONS {
        verify_sql(number, &sql.replace("\r\n", "\n"), checksum)?;
    }

    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = inspect_header(&tx)?;

    match version {
        0 => initialize(&tx)?,
        _ => verify_history(&tx, version)?,
    }
    for (number, sql, checksum) in MIGRATIONS {
        if number > version.max(1) {
            apply_migration(&tx, number, sql, checksum)?;
        }
    }
    tx.commit()?;
    Ok(())
}

fn inspect_header(db: &Connection) -> Result<i64, OpenError> {
    let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let application_id: i64 = db.pragma_query_value(None, "application_id", |row| row.get(0))?;
    match (application_id, version) {
        (0, 0) => Ok(0),
        (APPLICATION_ID, 1..=SCHEMA_VERSION) => Ok(version),
        (APPLICATION_ID, _) => Err(OpenError::UnsupportedVersion {
            found: version,
            supported: SCHEMA_VERSION,
        }),
        _ => Err(OpenError::ForeignDatabase { application_id }),
    }
}

pub(super) fn validate_open_database(db: &Connection) -> Result<(), OpenError> {
    match inspect_header(db)? {
        0 => Err(OpenError::ForeignDatabase { application_id: 0 }),
        SCHEMA_VERSION => verify_history(db, SCHEMA_VERSION),
        found => Err(OpenError::UnsupportedVersion {
            found,
            supported: SCHEMA_VERSION,
        }),
    }
}

fn initialize(tx: &Transaction<'_>) -> Result<(), OpenError> {
    let schema_objects: i64 =
        tx.query_row("SELECT count(*) FROM sqlite_schema", [], |row| row.get(0))?;
    if schema_objects != 0 {
        return Err(OpenError::ForeignDatabase { application_id: 0 });
    }
    apply_migration(tx, 1, INITIAL_SQL, INITIAL_CHECKSUM)?;
    tx.pragma_update(None, "application_id", APPLICATION_ID)?;
    Ok(())
}

fn apply_migration(
    tx: &Transaction<'_>,
    version: i64,
    sql: &str,
    checksum: &str,
) -> Result<(), OpenError> {
    // Git can convert SQL files to CRLF. Migration checksums are pinned as UTF-8/LF.
    let sql = sql.replace("\r\n", "\n");
    verify_sql(version, &sql, checksum)?;
    tx.execute_batch(&sql)?;
    tx.execute(
        "INSERT INTO live_schema_migration (version, sha256) VALUES (?1, ?2)",
        (version, checksum),
    )?;
    tx.pragma_update(None, "user_version", version)?;
    Ok(())
}

fn verify_sql(version: i64, sql: &str, checksum: &str) -> Result<(), OpenError> {
    if format!("{:x}", Sha256::digest(sql.as_bytes())) != checksum {
        return Err(OpenError::MigrationChecksumMismatch { version });
    }
    Ok(())
}

fn verify_history(db: &Connection, version: i64) -> Result<(), OpenError> {
    let migration_table_exists: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'live_schema_migration')",
        [],
        |row| row.get(0),
    )?;
    if !migration_table_exists {
        return Err(OpenError::MissingMigrationRecord { version });
    }
    for (number, _, checksum) in MIGRATIONS.into_iter().rev() {
        if number > version {
            continue;
        }
        let stored: Option<String> = db
            .query_row(
                "SELECT sha256 FROM live_schema_migration WHERE version = ?1",
                [number],
                |row| row.get(0),
            )
            .optional()?;
        match stored.as_deref() {
            Some(value) if value == checksum => {}
            Some(_) => return Err(OpenError::MigrationChecksumMismatch { version: number }),
            None => return Err(OpenError::MissingMigrationRecord { version: number }),
        }
    }
    let total: i64 = db.query_row("SELECT count(*) FROM live_schema_migration", [], |row| {
        row.get(0)
    })?;
    if total != version {
        return Err(OpenError::MigrationChecksumMismatch { version });
    }
    Ok(())
}
