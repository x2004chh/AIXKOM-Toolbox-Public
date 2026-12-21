//! Full original BATCH snapshots with the actual legacy projection and HostFactory reader.
use super::*;
use aixkom_qianchuan_http::jobs::{BatchAccountJobs, LegacyRosterReader, WebBatchLease};
use aixkom_store::{BatchChange, BatchTable, Store};
use std::sync::Mutex;
#[test]
fn original_web_row_projection_preserves_order_conflicts_and_validation() {
    let cases: Vec<Value> = serde_json::from_str(include_str!(
        "../../../migration/r15c/batch-projection-cases.json"
    ))
    .unwrap();
    for case in cases {
        let actual = match normalize_result(case["raw"].clone(), "100001", Some("100001")) {
            Ok(data) => json!({"ok":true,"data":data}),
            Err(e) => json!({"ok":false,"error":e.message}),
        };
        assert_eq!(actual, case["expected"], "{}", case["name"]);
    }
}
struct CountedWeb {
    inner: WebRoster,
    reads: Arc<Mutex<Vec<Value>>>,
    leases: Arc<Mutex<Vec<Value>>>,
}
struct CountedLease {
    inner: Option<Box<dyn WebBatchLease>>,
    events: Arc<Mutex<Vec<Value>>>,
}
impl WebBatchLease for CountedLease {}
impl Drop for CountedLease {
    fn drop(&mut self) {
        drop(self.inner.take());
        self.events.lock().unwrap().push(json!("drop"));
    }
}
impl WebRosterReader for CountedWeb {
    fn access(&self, owner: &str) -> Result<Box<dyn WebBatchLease>, WebReadError> {
        let inner = self.inner.access(owner)?;
        self.leases.lock().unwrap().push(json!("enter"));
        Ok(Box::new(CountedLease {
            inner: Some(inner),
            events: self.leases.clone(),
        }))
    }
    fn read(
        &self,
        owner: Option<&str>,
        pid: &str,
        handles: &[String],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value, WebReadFailure> {
        self.reads.lock().unwrap().push(json!([pid, owner]));
        self.inner.read(owner, pid, handles, cancelled)
    }
}
fn canonical(value: &mut Value) {
    match value {
        Value::Array(a) => {
            for v in a {
                canonical(v)
            }
        }
        Value::Object(o) => {
            for (k, v) in o {
                if [
                    "job_id",
                    "evidence_at",
                    "expires_at",
                    "last_attempt_at",
                    "retry_after_at",
                    "observed",
                    "retry_at",
                ]
                .contains(&k.as_str())
                {
                    *v = json!(qianchuan_domain::truthy(v));
                } else {
                    canonical(v)
                }
            }
        }
        _ => {}
    }
}
fn settled(jobs: &BatchAccountJobs) -> Value {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(12);
    loop {
        let r = jobs.action("status", &Value::Null, None).unwrap();
        if r["state"] != "running" {
            return r;
        }
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}
#[test]
fn original_batch_full_snapshots_cache_tables_host_reads_and_notices() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("../../../migration/r15c/batch-cases.json")).unwrap();
    for c in cases {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(&root.path().join("store")).unwrap();
        for (table, rows) in c["seed"].as_object().unwrap() {
            let table = *BatchTable::ALL.iter().find(|t| t.name() == table).unwrap();
            for row in rows.as_array().unwrap() {
                store
                    .update_batch(&[BatchChange::Upsert(table, row.as_object().unwrap())])
                    .unwrap();
            }
        }
        let sidecar = store.root().join(super::super::dedicated_legacy::FILE);
        std::fs::write(&sidecar, serde_json::to_vec(&c["sidecar"]).unwrap()).unwrap();
        let before = std::fs::read(&sidecar).unwrap();
        let session_root = root.path().join("session");
        std::fs::create_dir_all(&session_root).unwrap();
        std::fs::write(
            session_root.join("verified.json"),
            br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000}}"#,
        )
        .unwrap();
        let (factory, clock, host) =
            aixkom_dedicated_session::test_doubles::fixture(c["fixture"].clone());
        let session = Session::new(session_root, factory, clock);
        let reads = Arc::new(Mutex::new(vec![]));
        let leases = Arc::new(Mutex::new(vec![]));
        let notices = Arc::new(Mutex::new(vec![]));
        let jobs = BatchAccountJobs::new(Arc::new(store.clone()), "c".repeat(64)).unwrap();
        jobs.set_web_reader(Some(Arc::new(CountedWeb {
            inner: WebRoster {
                root: root.path().to_owned(),
                session: Arc::new({
                    let session = session.clone();
                    move || session.clone()
                }),
            },
            reads: reads.clone(),
            leases: leases.clone(),
        })));
        let reader_root = if c["bad_root"] == true {
            let p = root.path().join("not-a-directory");
            std::fs::write(&p, b"synthetic").unwrap();
            p
        } else {
            store.root().to_owned()
        };
        let legacy = Arc::new(super::super::dedicated_legacy::LegacyReader { root: reader_root });
        jobs.set_legacy_reader(Some(legacy.clone()));
        let out = notices.clone();
        let lock = root.path().join("workbench.lock");
        jobs.set_notify(Arc::new(move |title, message| {
            use std::os::windows::fs::OpenOptionsExt;
            assert!(
                std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .share_mode(0)
                    .open(&lock)
                    .is_ok()
            );
            out.lock().unwrap().push(json!([title, message]));
        }));
        let mut replies = Vec::new();
        let mut id = Value::Null;
        for step in c["steps"].as_array().unwrap() {
            let action = step["action"].as_str().unwrap();
            let mut p = step["payload"].clone();
            if action == "retry" {
                p["job_id"] = id.clone();
            }
            let result = jobs.action(action, &p, None);
            let mut reply = match result {
                Ok(mut r) => {
                    if ["start", "retry"].contains(&action) {
                        r = settled(&jobs);
                        id = r["job_id"].clone();
                    }
                    for row in r["rows"].as_array().unwrap() {
                        if row["cache_source"] == "legacy" {
                            assert_eq!(row["evidence_at"], c["stamp"]);
                            assert_eq!(
                                row["expires_at"].as_f64().unwrap(),
                                c["stamp"].as_f64().unwrap() + 86400.
                            );
                            assert_eq!(row["accounts_complete"], false);
                            assert_eq!(row["roster_complete"], false);
                        }
                        if row["read_attempted"] == true && row["expires_at"].is_number() {
                            assert_eq!(
                                row["expires_at"].as_f64().unwrap()
                                    - row["evidence_at"].as_f64().unwrap(),
                                86400.
                            );
                        }
                    }
                    json!({"ok":true,"data":r})
                }
                Err(e) => json!({"ok":false,"error":e.message}),
            };
            canonical(&mut reply);
            replies.push(reply);
        }
        // Worker publishes completion before its final notification; join that observation explicitly.
        let wanted = c["expected"]["notices"].as_array().unwrap().len();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while notices.lock().unwrap().len() < wanted {
            assert!(std::time::Instant::now() < end);
            std::thread::yield_now();
        }
        let tables = store
            .read_snapshot(|db| {
                let mut tables = json!({});
                for table in [
                    BatchTable::Batch,
                    BatchTable::Item,
                    BatchTable::PlanName,
                    BatchTable::ItemGroup,
                    BatchTable::RosterObservation,
                    BatchTable::RosterAttempt,
                    BatchTable::RosterApiHold,
                ] {
                    let mut rows = Vec::new();
                    for key in db.batch_keys(table)? {
                        let mut row = json!(db.batch_row(table, &key)?.unwrap());
                        canonical(&mut row);
                        rows.push(row);
                    }
                    rows.sort_by_key(Value::to_string);
                    tables[table.name()] = json!(rows);
                }
                assert!(db.manual_roi(Some("100001"))?.is_none());
                assert!(
                    db.api_roi(aixkom_store::RoiKey {
                        account: Some("100001"),
                        plan: Some("100001")
                    })?
                    .is_none()
                );
                assert!(db.receipt_by_name("track")?.is_none());
                Ok(tables)
            })
            .unwrap();
        let actual = json!({"replies":replies,"tables":tables,"web_reads":*reads.lock().unwrap(),"notices":*notices.lock().unwrap(),"leases":*leases.lock().unwrap()});
        assert_eq!(actual, c["expected"], "{}", c["name"]);
        assert_eq!(before, std::fs::read(&sidecar).unwrap());
        if c["name"] == "cached_saved" {
            let output = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../migration/r15c/bridge-seed");
            std::fs::create_dir_all(&output).unwrap();
            std::fs::copy(
                store.root().join("toolbox-rust.sqlite3"),
                output.join("toolbox-rust.sqlite3"),
            )
            .unwrap();
            std::fs::copy(&sidecar, output.join(super::super::dedicated_legacy::FILE)).unwrap();
        }
        if reads.lock().unwrap().is_empty() {
            assert!(host.calls.lock().unwrap().is_empty());
        }
        if c["bad_root"] != true {
            let proof = legacy
                .read(
                    "100001",
                    &["100001".into()],
                    &["sample".into()],
                    c["stamp"].as_f64().unwrap() + 1.,
                )
                .unwrap();
            if let Some(p) = proof.get("100001") {
                assert_eq!(p.0["evidence_at"], c["stamp"]);
            }
        }
        session.close();
    }
}

fn saved_batch_fixture(products: usize) -> Value {
    let fixtures: Vec<Value> =
        serde_json::from_str(include_str!("../../../migration/r15b/reader-cases.json")).unwrap();
    let mut fixture = fixtures
        .iter()
        .find(|entry| entry["case"]["name"] == "accounts-one")
        .unwrap()["case"]["fixture"]
        .clone();
    let initial =
        json!({"hasMain":true,"empty":true,"products":false,"accounts":false,"onlyOne":false});
    let form =
        json!({"hasMain":true,"empty":true,"products":false,"accounts":false,"onlyOne":true});
    let picker =
        json!({"hasMain":true,"empty":true,"products":false,"accounts":true,"onlyOne":true});
    let page_one = json!({"records":[{"id":"sample","eligible":true,"selected":false}],
        "total":2,"selected":0,"filtered":false,"empty":false,"next":true,"page":1});
    let page_two = json!({"records":[{"id":"second","eligible":true,"selected":false}],
        "total":2,"selected":0,"filtered":false,"empty":false,"next":false,"page":2});
    fixture["ops"]["accounts:state"] = json!(
        (0..products)
            .flat_map(|_| [initial.clone(), form.clone(), picker.clone()])
            .collect::<Vec<_>>()
    );
    fixture["ops"]["accounts:openProducts"] = json!([true]);
    fixture["ops"]["accounts:openAccounts"] = json!([true]);
    fixture["ops"]["accounts:nextAccounts"] = json!([true]);
    fixture["ops"]["accounts:read"] = json!(
        (0..products)
            .flat_map(|_| [page_one.clone(), page_two.clone()])
            .collect::<Vec<_>>()
    );
    fixture
}

fn counted_saved_batch_reader(
    root: &std::path::Path,
    products: usize,
) -> (
    Arc<CountedWeb>,
    Arc<aixkom_dedicated_session::test_doubles::Fake>,
) {
    let session_root = root.join("session");
    std::fs::create_dir_all(&session_root).unwrap();
    std::fs::write(
        session_root.join("verified.json"),
        br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000}}"#,
    )
    .unwrap();
    let (factory, clock, host) =
        aixkom_dedicated_session::test_doubles::fixture(saved_batch_fixture(products));
    let session = Session::new(session_root, factory, clock);
    let reader = CountedWeb {
        inner: WebRoster {
            root: root.to_owned(),
            session: Arc::new(move || session.clone()),
        },
        reads: Arc::default(),
        leases: Arc::default(),
    };
    (Arc::new(reader), host)
}

#[test]
fn saved_batch_counts_real_dom_and_service_reads() {
    let root = tempfile::tempdir().unwrap();
    let (reader, host) = counted_saved_batch_reader(root.path(), 2);
    let store = Arc::new(Store::open(&root.path().join("store")).unwrap());
    let jobs = BatchAccountJobs::new(store, "c".repeat(64)).unwrap();
    jobs.set_web_reader(Some(reader.clone()));
    let lease = reader.inner.access("100001").unwrap();
    let products = json!(["100002", "100001"]);
    let handles = ["sample".into(), "second".into()];
    let rows = jobs
        .read_for_batch("100001", &products, &handles, false)
        .unwrap();
    let again = jobs
        .read_for_batch("100001", &products, &handles, false)
        .unwrap();
    assert_eq!(rows.keys().collect::<Vec<_>>(), ["100002", "100001"]);
    assert_eq!(again["100002"]["cache_source"], "local");
    assert_eq!(again["100001"]["cache_source"], "local");
    let trace = host.calls.lock().unwrap();
    for pid in ["100002", "100001"] {
        assert_eq!(rows[pid]["selection_ready"], true, "{pid}: {}", rows[pid]);
        for (op, expected) in [
            ("openProducts", 1),
            ("openAccounts", 1),
            ("nextAccounts", 1),
            ("read", 2),
        ] {
            let calls = trace
                .iter()
                .filter(|c| {
                    c[0] == "evaluate"
                        && c[2]["product"] == pid
                        && c[2]["op"] == op
                        && c[2]["account"] == "100001"
                })
                .count();
            assert_eq!(calls, expected, "{pid} {op}");
        }
    }
    assert_eq!(
        json!(*reader.reads.lock().unwrap()),
        json!([["100002", "100001"], ["100001", "100001"]])
    );
    assert!(reader.leases.lock().unwrap().is_empty());
    drop(lease);
}

struct AccessGate {
    web: Arc<CountedWeb>,
    entered: std::sync::mpsc::SyncSender<()>,
    proceed: Mutex<std::sync::mpsc::Receiver<()>>,
    outcome: std::sync::mpsc::SyncSender<String>,
}
impl WebRosterReader for AccessGate {
    fn access(&self, owner: &str) -> Result<Box<dyn WebBatchLease>, WebReadError> {
        self.entered.send(()).unwrap();
        self.proceed
            .lock()
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(8))
            .unwrap();
        let result = self.web.access(owner);
        self.outcome
            .send(result.as_ref().err().unwrap().message.clone())
            .unwrap();
        result
    }
    fn read(
        &self,
        owner: Option<&str>,
        pid: &str,
        handles: &[String],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value, WebReadFailure> {
        assert_eq!(owner, Some("100001"));
        assert_eq!(pid, "100001");
        assert_eq!(handles, ["sample"]);
        assert!(
            !cancelled(),
            "the running worker's cancellation leaked into saved-batch read"
        );
        self.web.read(owner, pid, handles, cancelled)
    }
}
struct LegacyMiss(std::sync::mpsc::SyncSender<()>);
impl LegacyRosterReader for LegacyMiss {
    fn read(
        &self,
        owner: &str,
        products: &[String],
        handles: &[String],
        _: f64,
    ) -> Result<
        std::collections::HashMap<String, aixkom_qianchuan_http::jobs::LegacyRosterProof>,
        WebReadError,
    > {
        assert_eq!(owner, "100001");
        assert_eq!(products, ["100001"]);
        assert_eq!(handles, ["sample"]);
        self.0.send(()).unwrap();
        Ok(Default::default())
    }
}

#[test]
fn saved_batch_and_worker_do_not_deadlock() {
    use std::sync::mpsc::sync_channel;
    use std::time::Duration;
    let timeout = Duration::from_secs(8);
    let root = tempfile::tempdir().unwrap();
    let (reader, _host) = counted_saved_batch_reader(root.path(), 1);
    let lease = reader.inner.access("100001").unwrap();
    let store = Arc::new(Store::open(&root.path().join("store")).unwrap());
    let jobs = Arc::new(BatchAccountJobs::new(store, "c".repeat(64)).unwrap());
    let (entered, at_access) = sync_channel(1);
    let (resume, proceed) = sync_channel(1);
    let (outcome, attempted) = sync_channel(1);
    jobs.set_web_reader(Some(Arc::new(AccessGate {
        web: reader.clone(),
        entered,
        proceed: Mutex::new(proceed),
        outcome,
    })));
    let (notice, finished) = sync_channel(1);
    jobs.set_notify(Arc::new(move |_, _| notice.send(()).unwrap()));
    let job = jobs
        .action(
            "start",
            &json!({"advertiser_id":"100001","product_ids":["100002","100003"],
        "account_ids":["sample"],"force_refresh":true}),
            None,
        )
        .unwrap();
    at_access.recv_timeout(timeout).unwrap();

    let (missed, initial_cache_miss) = sync_channel(1);
    jobs.set_legacy_reader(Some(Arc::new(LegacyMiss(missed))));
    let sync_jobs = jobs.clone();
    let (reply, result) = sync_channel(1);
    let sync = std::thread::spawn(move || {
        // Keep the actual exclusive file lease through the entire synchronous call.
        let rows =
            sync_jobs.read_for_batch("100001", &json!(["100001"]), &["sample".into()], false);
        drop(lease);
        reply.send(rows).unwrap();
    });
    initial_cache_miss.recv_timeout(timeout).unwrap();
    assert!(result.try_recv().is_err());

    let (control_reply, controlled) = sync_channel(1);
    let control_jobs = jobs.clone();
    let control = std::thread::spawn(move || {
        let state = control_jobs.action("status", &Value::Null, None).unwrap();
        let cancel = control_jobs
            .action("cancel", &json!({"job_id":job["job_id"]}), None)
            .unwrap();
        control_reply.send((state, cancel)).unwrap();
    });
    let (state, cancel) = controlled.recv_timeout(timeout).unwrap();
    assert_eq!(state["rows"][0]["status"], "reading");
    assert_eq!(cancel["cancel_requested"], true);
    control.join().unwrap();

    resume.send(()).unwrap();
    assert_eq!(
        attempted.recv_timeout(timeout).unwrap(),
        "工作台正在核对其他商品，请等该次操作结束。"
    );
    let rows = result.recv_timeout(timeout).unwrap().unwrap();
    assert_eq!(rows["100001"]["selection_ready"], true);
    sync.join().unwrap();
    finished.recv_timeout(timeout).unwrap();
    let state = jobs.action("status", &Value::Null, None).unwrap();
    assert_eq!(state["rows"][0]["status"], "failed");
    assert_eq!(state["rows"][1]["status"], "cancelled");
    assert_eq!(
        json!(*reader.reads.lock().unwrap()),
        json!([["100001", "100001"]])
    );
    assert!(reader.leases.lock().unwrap().is_empty());
}
