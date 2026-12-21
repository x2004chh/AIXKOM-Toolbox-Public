use liveclip_store::{
    APPLICATION_ID, ErrorCode, LiveclipStore, OpenError, SCHEMA_VERSION, TaskError,
};
use rusqlite::Connection;
use tempfile::tempdir;

#[test]
fn foreign_application_is_distinct_from_newer_liveclip_schema() {
    let root = tempdir().unwrap();
    let store = LiveclipStore::open(root.path()).unwrap();
    let db = Connection::open(store.database_path()).unwrap();
    db.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
        .unwrap();
    db.pragma_update(None, "application_id", 42).unwrap();
    assert!(matches!(
        LiveclipStore::open(root.path()),
        Err(OpenError::ForeignDatabase { application_id: 42 })
    ));
    db.pragma_update(None, "application_id", APPLICATION_ID)
        .unwrap();
    let error = LiveclipStore::open(root.path()).unwrap_err();
    assert!(
        matches!(error, OpenError::UnsupportedVersion { found, supported: SCHEMA_VERSION } if found == SCHEMA_VERSION + 1)
    );
    assert_eq!(TaskError::from(error).code, ErrorCode::SchemaUnsupported);
}

#[test]
fn missing_migration_record_has_distinct_error_and_is_not_recreated() {
    let root = tempdir().unwrap();
    let store = LiveclipStore::open(root.path()).unwrap();
    let db = Connection::open(store.database_path()).unwrap();
    db.execute("DELETE FROM live_schema_migration", []).unwrap();
    let error = LiveclipStore::open(root.path()).unwrap_err();
    assert!(matches!(
        error,
        OpenError::MissingMigrationRecord {
            version: SCHEMA_VERSION
        }
    ));
    assert_eq!(TaskError::from(error).code, ErrorCode::MigrationMismatch);
    let count: i64 = db
        .query_row("SELECT count(*) FROM live_schema_migration", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 0);
}
