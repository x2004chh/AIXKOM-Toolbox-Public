use super::*;
use aixkom_contracts::EventSource;
use serde_json::json;
use std::{
    process::Command,
    sync::{Arc, Barrier},
    thread,
    time::Instant,
};

#[test]
fn concurrent_request_enqueues_and_claims_once() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let barrier = Arc::new(Barrier::new(8));
    let handles: Vec<_> = (0..8)
        .map(|i| {
            let (store, barrier) = (store.clone(), barrier.clone());
            thread::spawn(move || {
                barrier.wait();
                let caller = format!("worker-{i}");
                let result = store.enqueue(&caller, "request-1").unwrap();
                let claim = store.claim(&result.job.job_id, &caller, 10, 20).unwrap();
                (result, claim)
            })
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(results.iter().filter(|(r, _)| r.inserted).count(), 1);
    assert_eq!(results.iter().filter(|(_, l)| l.is_some()).count(), 1);
    assert!(
        results
            .iter()
            .all(|(r, _)| r.job.job_id == results[0].0.job.job_id)
    );
}

#[cfg(windows)]
#[test]
fn wal_sidecars_remain_linked_after_last_connection_closes() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let wal = root.path().join("toolbox-rust.sqlite3-wal");
    let shm = root.path().join("toolbox-rust.sqlite3-shm");

    for (job, request) in [("first", "request-1"), ("second", "request-2")] {
        assert!(store.enqueue(job, request).unwrap().inserted);
        let file = fs::File::open(&wal).expect("WAL persists after the write connection closes");
        check_single_link(&file).unwrap();
        assert_eq!(file.metadata().unwrap().len(), 0);
        check_single_link(&fs::File::open(&shm).unwrap()).unwrap();
    }

    drop(store);
    let reopened = Store::open(root.path()).unwrap();
    for job in ["first", "second"] {
        assert!(
            reopened
                .read_snapshot(|view| view.job(job))
                .unwrap()
                .is_some()
        );
    }
}

#[test]
fn lease_takeover_fences_old_worker_and_pruning_preserves_global_cursor() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store.enqueue("a", "request-a").unwrap();
    let first = store.claim("a", "worker", 10, 10).unwrap().unwrap();
    store.heartbeat(&first, 15, 10).unwrap();
    assert_eq!(
        store
            .append_event(&first, "progress", json!(1), 16)
            .unwrap()
            .sequence,
        1
    );
    assert!(store.claim("a", "other", 24, 10).unwrap().is_none());
    let second = store.claim("a", "worker", 25, 10).unwrap().unwrap();
    assert_eq!(second.generation, first.generation + 1);
    assert!(matches!(
        store.heartbeat(&first, 26, 10),
        Err(Error::LeaseLost)
    ));
    assert!(matches!(
        store.append_event(&first, "progress", json!(2), 26),
        Err(Error::LeaseLost)
    ));
    assert!(matches!(
        store.finish(&first, TerminalStatus::Succeeded, None, 27),
        Err(Error::LeaseLost)
    ));
    let error = JobError {
        code: "fixture".into(),
        message: "test".into(),
        retryable: false,
        diagnostic: Some(json!({"count":1})),
    };
    assert_eq!(
        store
            .finish(&second, TerminalStatus::Failed, Some(&error), 28)
            .unwrap()
            .sequence,
        2
    );
    assert_eq!(
        store.read_snapshot(|s| s.job("a")).unwrap().unwrap().error,
        Some(error)
    );
    assert_eq!(store.snapshot(Some(1)).unwrap().events.len(), 1);
    assert!(matches!(
        store.snapshot(Some(3)),
        Err(Error::CursorAhead { latest: 2 })
    ));
    store.prune_events(2).unwrap();
    drop(store);
    let store = Store::open(root.path()).unwrap();
    assert!(matches!(
        store.snapshot(None),
        Err(Error::CursorExpired { oldest: 2 })
    ));
    assert_eq!(store.snapshot(Some(2)).unwrap().cursor, 2);
    store.enqueue("b", "request-b").unwrap();
    let next = store.claim("b", "owner", 100, 50).unwrap().unwrap();
    assert_eq!(
        store
            .append_event(&next, "progress", Value::Null, 101)
            .unwrap()
            .sequence,
        3
    );
}

#[test]
fn committed_events_survive_process_kill_and_uncommitted_events_roll_back() {
    let tmp = tempfile::tempdir().unwrap();
    let ready = tmp.path().join("ready");
    let root = tmp.path().join("store");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::crash_writer", "--ignored"])
        .env("R08_CRASH_STORE", &root)
        .env("R08_CRASH_READY", &ready)
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !ready.is_file() && start.elapsed().as_secs() < 15 && child.try_wait().unwrap().is_none()
    {
        thread::sleep(Duration::from_millis(20));
    }
    let killed = child.kill();
    let status = child.wait().unwrap();
    assert!(ready.is_file(), "child failed to reach open transaction");
    killed.unwrap();
    assert!(!status.success());
    let store = Store::open(&root).unwrap();
    let snapshot = store.snapshot(None).unwrap();
    assert_eq!(
        snapshot
            .events
            .iter()
            .map(|e| e.kind.as_str())
            .collect::<Vec<_>>(),
        ["committed"]
    );
    assert_eq!(snapshot.cursor, 1);
    let lease = store.claim("a", "after-restart", 100, 50).unwrap().unwrap();
    let repeated = store
        .append_event_once(&lease, "fixture-step", "committed", Value::Null, 101)
        .unwrap();
    assert_eq!((repeated.sequence, repeated.ts), (1, 11));
    assert_eq!(
        store
            .append_event(&lease, "recovered", Value::Null, 101)
            .unwrap()
            .sequence,
        2
    );
}

#[test]
#[ignore = "launched and killed by the crash test"]
fn crash_writer() {
    let Some(root) = std::env::var_os("R08_CRASH_STORE") else {
        return;
    };
    let store = Store::open(Path::new(&root)).unwrap();
    let mut pin = store.connect().unwrap();
    store.enqueue("a", "rq").unwrap();
    let lease = store.claim("a", "child", 10, 10).unwrap().unwrap();
    store
        .append_event_once(&lease, "fixture-step", "committed", Value::Null, 11)
        .unwrap();
    let pending = pin
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    pending
        .execute("UPDATE event_clock SET high=2", [])
        .unwrap();
    pending
        .execute(
            "INSERT INTO events VALUES(2,'a','uncommitted','null',12)",
            [],
        )
        .unwrap();
    fs::write(std::env::var_os("R08_CRASH_READY").unwrap(), b"ready").unwrap();
    thread::sleep(Duration::from_secs(30));
    drop(pending);
}

#[test]
fn upgrades_existing_store_and_reads_consistent_wal_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let db = Connection::open(root.path().join(DB)).unwrap();
    db.execute_batch(MIGRATIONS[0]).unwrap();
    db.pragma_update(None, "application_id", APP_ID).unwrap();
    db.pragma_update(None, "user_version", 1).unwrap();
    db.execute(
        "INSERT INTO documents VALUES ('setting','theme','\"light\"')",
        [],
    )
    .unwrap();
    drop(db);
    let store = Store::open(root.path()).unwrap();
    assert_eq!(
        store
            .connect()
            .unwrap()
            .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
            .unwrap(),
        SCHEMA_VERSION
    );
    store
        .read_snapshot(|view| {
            assert_eq!(
                view.document(DocumentKind::Setting, "theme")?,
                Some(json!("light"))
            );
            store.update_documents(&[(DocumentKind::Setting, "theme", Some(&json!("dark")))])?;
            assert_eq!(
                view.document(DocumentKind::Setting, "theme")?,
                Some(json!("light"))
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(
        store
            .read_snapshot(|r| r.document(DocumentKind::Setting, "theme"))
            .unwrap(),
        Some(json!("dark"))
    );
    Store::open(root.path()).unwrap();
}

#[test]
fn writes_atomic_files_and_round_trips_batch_state() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let file = Path::new("exports/manifest.json");
    store.atomic_write(file, b"before").unwrap();
    store.atomic_write(file, b"after").unwrap();
    assert_eq!(fs::read(root.path().join(file)).unwrap(), b"after");
    assert!(store.atomic_write(Path::new("../escape"), b"x").is_err());
    let table = BatchTable::Archive;
    let value =
        json!({"account":"fixture","batch":"b","value":{"last_run":{"stage":"arbitrary-stage"}}});
    let row = value.as_object().unwrap();
    store
        .update_batch(&[BatchChange::Upsert(table, row)])
        .unwrap();
    let key = [json!("fixture"), json!("b")];
    assert_eq!(
        store
            .read_snapshot(|v| v.batch_row(table, &key))
            .unwrap()
            .unwrap(),
        *row
    );
    assert!(
        store
            .update_batch(&[
                BatchChange::Delete(table, &key),
                BatchChange::Upsert(table, &serde_json::Map::new())
            ])
            .is_err()
    );
    assert!(
        store
            .read_snapshot(|v| v.batch_row(table, &key))
            .unwrap()
            .is_some()
    );
    store
        .update_batch(&[BatchChange::Delete(table, &key)])
        .unwrap();
    assert!(
        store
            .read_snapshot(|v| v.batch_row(table, &key))
            .unwrap()
            .is_none()
    );
}
