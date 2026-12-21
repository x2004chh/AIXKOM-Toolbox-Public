use liveclip_store::*;
use rusqlite::Connection;
use serde_json::json;
use sha2::{Digest, Sha256};

#[test]
fn import_page_rolls_back_mapping_record_cursor_and_task_on_settlement_error() {
    let root = tempfile::Builder::new()
        .prefix("\u{65e7}\u{8d44}\u{6599} \u{79c1}\u{5e93} ")
        .tempdir()
        .unwrap();
    let store = LiveclipStore::open(root.path()).unwrap();
    let payload = json!({"historical_only":true});
    let hash = format!("{:x}", Sha256::digest(payload.to_string().as_bytes()));
    let snapshot = "a".repeat(64);
    let request = TaskSubmission {
        request_id: "request".into(),
        kind: TaskKind::Import,
        input_version: 1,
        max_attempts: 3,
        input: json!({
            "workspace_id":"workspace","snapshot_sha256":snapshot,
            "records":[{
                "source_kind":"jobs","source_key":"history","source_version":"1",
                "content_sha256":hash,"compatibility":"imported",
                "sanitized_payload":payload,"isolation_reason":null,"missing_refs":[],
            }],
        }),
    };
    let task = store
        .confirm_import(&request, "workspace", &snapshot, 10)
        .unwrap();
    let claim = store
        .claim_kinds("worker", 11, 200, &[TaskKind::Import])
        .unwrap()
        .unwrap();
    let identity = claim.lease.identity;
    let db = Connection::open(store.database_path()).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_import BEFORE INSERT ON live_legacy_import_page
         BEGIN SELECT RAISE(ABORT, 'injected error'); END;",
    )
    .unwrap();
    assert!(
        store
            .commit_legacy_import_batch(&identity, 0, 1, 12)
            .is_err()
    );
    let progress = store.legacy_import_progress(&task.task_id).unwrap();
    assert_eq!(progress.batch.state, "confirmed");
    assert_eq!(progress.next_record, 0);
    assert_eq!(store.task(&task.task_id).unwrap().state, TaskState::Running);
    for table in [
        "live_legacy_map",
        "live_legacy_record",
        "live_legacy_import_page",
    ] {
        let count: u32 = db
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 0);
    }
    db.execute_batch("DROP TRIGGER fail_import").unwrap();
    assert_eq!(
        store
            .commit_legacy_import_batch(&identity, 0, 1, 13)
            .unwrap()
            .batch
            .state,
        "complete"
    );
    assert_eq!(
        store.task(&task.task_id).unwrap().state,
        TaskState::Succeeded
    );
}
