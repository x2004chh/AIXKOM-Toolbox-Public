use super::*;
use std::cell::Cell;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::Duration;

const OWNER: &str = "100001";
const BASE: f64 = 2_000_000_000.0;
const PRINCIPAL: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TIMEOUT: Duration = Duration::from_secs(10);
const TABLES: [(&str, BatchTable); 2] = [
    ("observation", BatchTable::RosterObservation),
    ("attempt", BatchTable::RosterAttempt),
];

fn setup() -> (
    tempfile::TempDir,
    Arc<aixkom_store::Store>,
    Arc<BatchAccountJobs>,
) {
    let temp = tempfile::tempdir().unwrap();
    let store = Arc::new(aixkom_store::Store::open(temp.path()).unwrap());
    let jobs = Arc::new(BatchAccountJobs::new(store.clone(), PRINCIPAL.into()).unwrap());
    (temp, store, jobs)
}

fn install(store: &aixkom_store::Store, seed: &Value) {
    for (kind, table) in TABLES {
        for row in seed[kind].as_array().into_iter().flatten() {
            store
                .update_batch(&[BatchChange::Upsert(table, row.as_object().unwrap())])
                .unwrap();
        }
    }
}

fn tables(store: &aixkom_store::Store) -> Value {
    store
        .read_snapshot(|db| {
            let mut out = json!({});
            for (kind, table) in TABLES {
                let mut rows = db
                    .batch_keys(table)?
                    .iter()
                    .map(|key| db.batch_row(table, key).map(|row| json!(row.unwrap())))
                    .collect::<aixkom_store::Result<Vec<_>>>()?;
                rows.sort_by_key(|row| row["product"].as_str().unwrap().to_owned());
                out[kind] = json!(rows);
            }
            Ok(out)
        })
        .unwrap()
}

struct Scenario {
    config: Value,
    store: Arc<aixkom_store::Store>,
    calls: Mutex<Vec<Value>>,
    legacy_calls: Mutex<Vec<Value>>,
    leases: Arc<Mutex<Vec<&'static str>>>,
    writes_seen_by_reader: Mutex<Vec<Value>>,
}
struct Lease(Arc<Mutex<Vec<&'static str>>>);
impl WebBatchLease for Lease {}
impl Drop for Lease {
    fn drop(&mut self) {
        self.0.lock().unwrap().push("drop");
    }
}
impl WebRosterReader for Scenario {
    fn access(&self, owner: &str) -> Result<Box<dyn WebBatchLease>, WebReadError> {
        assert_eq!(self.config["worker"], true, "saved batch entered access()");
        assert_eq!(owner, OWNER);
        self.leases.lock().unwrap().push("enter");
        Ok(Box::new(Lease(self.leases.clone())))
    }
    fn read(
        &self,
        owner: Option<&str>,
        pid: &str,
        handles: &[String],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value, WebReadFailure> {
        assert!(!cancelled());
        self.calls
            .lock()
            .unwrap()
            .push(json!([pid, owner, handles]));
        if self.config["worker"] == true {
            let current = tables(&self.store);
            self.writes_seen_by_reader.lock().unwrap().push(json!(
                current["observation"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|row| &row["product"])
                    .collect::<Vec<_>>()
            ));
        }
        let read = &self.config["reads"][pid];
        assert!(!read.is_null(), "unexpected read for {pid}");
        if read["interrupted"] == true {
            return Err(WebReadFailure::WindowInterrupted(
                read["message"].as_str().unwrap().into(),
            ));
        }
        if read.get("code").is_some() || read["plain"] == true {
            return Err(WebReadError {
                message: read["message"].as_str().unwrap().into(),
                code: read["code"].as_str().unwrap_or_default().into(),
                kind: read["kind"].as_str().unwrap_or_default().into(),
                ..Default::default()
            }
            .into());
        }
        Ok(read.clone())
    }
}
impl LegacyRosterReader for Scenario {
    fn read(
        &self,
        owner: &str,
        products: &[String],
        handles: &[String],
        _: f64,
    ) -> Result<std::collections::HashMap<String, LegacyRosterProof>, WebReadError> {
        self.legacy_calls
            .lock()
            .unwrap()
            .push(json!([owner, products, handles]));
        install(&self.store, &self.config["late"]);
        Ok(products
            .iter()
            .filter_map(|pid| {
                self.config["legacy"]
                    .get(pid)
                    .map(|proof| (pid.clone(), LegacyRosterProof(proof.clone())))
            })
            .collect())
    }
}

fn fixture() -> Vec<Value> {
    serde_json::from_str(include_str!("../../../migration/r16c/oracle-cases.json")).unwrap()
}

fn original_synchronous_cases(select: impl Fn(&str) -> bool) {
    let mut matched = 0;
    for case in fixture() {
        let name = case["name"].as_str().unwrap();
        if !select(name) {
            continue;
        }
        matched += 1;
        let (_temp, store, jobs) = setup();
        install(&store, &case["seed"]);
        let reader = Arc::new(Scenario {
            config: case.clone(),
            store: store.clone(),
            calls: Mutex::default(),
            legacy_calls: Mutex::default(),
            leases: Arc::default(),
            writes_seen_by_reader: Mutex::default(),
        });
        jobs.set_web_reader(Some(reader.clone()));
        jobs.set_legacy_reader(Some(reader.clone()));
        jobs.set_notify(Arc::new(|_, _| panic!("saved batch sent a notification")));
        let prior_state = jobs.state.lock().unwrap().clone();
        let handles = serde_json::from_value::<Vec<String>>(case["handles"].clone()).unwrap();
        let time = Cell::new(BASE);
        let result = jobs.read_for_batch_with_clock(
            case["owner"].as_str().unwrap(),
            &case["products"],
            &handles,
            case["force"] == true,
            &|| {
                let stamp = time.get() + 1.0;
                time.set(stamp);
                stamp
            },
        );
        let actual = match result {
            Ok(rows) => {
                let expected_order = case["expected"]["rows"]
                    .as_object()
                    .unwrap()
                    .keys()
                    .collect::<Vec<_>>();
                assert_eq!(
                    rows.keys().collect::<Vec<_>>(),
                    expected_order,
                    "{name}: order"
                );
                json!({"rows": rows})
            }
            Err(error) => json!({"error": error.message}),
        };
        assert_eq!(actual, case["expected"], "{name}: returned rows");
        assert_eq!(
            json!(*reader.calls.lock().unwrap()),
            case["calls"],
            "{name}: web calls"
        );
        assert_eq!(
            json!(*reader.legacy_calls.lock().unwrap()),
            case["legacy_calls"],
            "{name}: legacy calls"
        );
        assert!(
            reader.leases.lock().unwrap().is_empty(),
            "{name}: unexpected access"
        );
        assert_eq!(
            *jobs.state.lock().unwrap(),
            prior_state,
            "{name}: changed job"
        );
        assert!(
            jobs.retained.lock().unwrap().is_none(),
            "{name}: retained job"
        );
        assert_eq!(tables(&store), case["tables"], "{name}: stored rows");
    }
    assert!(matched > 0);
}

#[test]
fn saved_batch_validation_matches_python() {
    original_synchronous_cases(|name| {
        matches!(
            name,
            "original-190"
                | "unicode-fold"
                | "casefold-version"
                | "owner-empty-first"
                | "invalid-owner"
                | "no-products"
                | "bad-products-type"
                | "invalid-product"
                | "numeric-product"
                | "empty-handles"
                | "bad-handle"
                | "bad-handle-first"
                | "max-handles"
        )
    });
}

#[test]
fn saved_batch_matches_selection_proofs() {
    original_synchronous_cases(|name| name == "original-183");
}

#[test]
fn saved_batch_uses_local_legacy_and_rechecked_cache_in_product_order() {
    original_synchronous_cases(|name| {
        matches!(
            name,
            "ordered-local-legacy-and-live"
                | "all-hits"
                | "narrowed-cache-scope"
                | "recheck-during-legacy"
        )
    });
}

#[test]
fn saved_batch_force_is_strict() {
    original_synchronous_cases(|name| name.starts_with("force-"));
}

#[test]
fn saved_batch_shares_only_route_web_errors() {
    original_synchronous_cases(|name| name.starts_with("route-") || name == "ordinary-row-failure");
}

#[test]
fn saved_batch_keeps_hits_and_marks_remaining_cancelled() {
    original_synchronous_cases(|name| name == "original-195");
}

#[test]
fn saved_batch_without_web_adapter_rejects_before_any_io() {
    let (_temp, store, jobs) = setup();
    let case = fixture()
        .into_iter()
        .find(|case| case["name"] == "all-hits")
        .unwrap();
    install(&store, &case["seed"]);
    let before = tables(&store);
    let no_reads = Arc::new(Scenario {
        config: Value::Null,
        store: store.clone(),
        calls: Mutex::default(),
        legacy_calls: Mutex::default(),
        leases: Arc::default(),
        writes_seen_by_reader: Mutex::default(),
    });
    jobs.set_legacy_reader(Some(no_reads.clone()));
    let error = jobs
        .read_for_batch_with_clock(
            OWNER,
            &json!(["100020", "100030"]),
            &["ActorOne".into()],
            false,
            &|| panic!("missing adapter tried to access the cache"),
        )
        .unwrap_err();
    assert_eq!(
        (
            error.message.as_str(),
            error.code.as_str(),
            error.kind.as_str()
        ),
        (WEB_NOT_READY, "login_required", "qianchuan")
    );
    assert_eq!(tables(&store), before);
    assert!(no_reads.legacy_calls.lock().unwrap().is_empty());
}

fn relative_times(value: &mut Value) {
    if let Some(rows) = value.as_array_mut() {
        for row in rows {
            relative_times(row);
        }
    } else if let Some(fields) = value.as_object_mut() {
        for (key, field) in fields {
            if [
                "evidence_at",
                "expires_at",
                "last_attempt_at",
                "retry_after_at",
                "observed",
                "retry_at",
            ]
            .contains(&key.as_str())
            {
                assert!(field.as_f64().is_some_and(|v| v > 0.));
                *field = json!(true);
            } else {
                relative_times(field);
            }
        }
    }
}

#[test]
fn worker_remembers_each_product_before_reading_the_next_as_in_python() {
    let (_temp, store, jobs) = setup();
    let case = fixture()
        .into_iter()
        .find(|case| case["worker"] == true)
        .unwrap();
    let reader = Arc::new(Scenario {
        config: case.clone(),
        store: store.clone(),
        calls: Mutex::default(),
        legacy_calls: Mutex::default(),
        leases: Arc::default(),
        writes_seen_by_reader: Mutex::default(),
    });
    jobs.set_web_reader(Some(reader.clone()));
    jobs.set_legacy_reader(Some(reader.clone()));
    let (done, finished) = sync_channel(1);
    jobs.set_notify(Arc::new(move |_, _| done.send(()).unwrap()));
    jobs.action("start", &json!({"advertiser_id":OWNER, "product_ids":case["products"],"account_ids":case["handles"]}), None).unwrap();
    finished.recv_timeout(TIMEOUT).unwrap();
    let status = jobs.action("status", &Value::Null, None).unwrap();
    let mut rows = json!({"rows":status["rows"].as_array().unwrap().iter().map(|row| {
        (row["product_id"].as_str().unwrap().to_owned(), row.clone())
    }).collect::<Map<_, _>>()});
    let mut expected = case["expected"].clone();
    relative_times(&mut rows);
    relative_times(&mut expected);
    assert_eq!(rows, expected, "worker row differential");
    let mut actual = tables(&store);
    let mut expected = case["tables"].clone();
    relative_times(&mut actual);
    relative_times(&mut expected);
    assert_eq!(actual, expected, "worker store differential");
    assert_eq!(json!(*reader.calls.lock().unwrap()), case["calls"]);
    assert_eq!(json!(*reader.leases.lock().unwrap()), case["accesses"]);
    assert_eq!(
        json!(*reader.writes_seen_by_reader.lock().unwrap()),
        case["settlement_order"]
    );
}

struct PausedReader {
    calls: Mutex<Vec<String>>,
    started: SyncSender<()>,
    resume: Mutex<Receiver<()>>,
}
impl WebRosterReader for PausedReader {
    fn access(&self, _: &str) -> Result<Box<dyn WebBatchLease>, WebReadError> {
        Ok(Box::new(Lease(Arc::default())))
    }
    fn read(
        &self,
        owner: Option<&str>,
        pid: &str,
        _: &[String],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value, WebReadFailure> {
        assert_eq!(owner, Some(OWNER));
        assert!(!cancelled());
        self.calls.lock().unwrap().push(pid.into());
        self.started.send(()).unwrap();
        self.resume.lock().unwrap().recv_timeout(TIMEOUT).unwrap();
        Ok(
            json!({"product_id":pid,"account_id":OWNER,"source":"web","roster_complete":true,
            "accounts_complete":true,"status":"complete","accounts":[{"id":"ActorOne","eligible":true}]}),
        )
    }
}

struct SignalLegacy(SyncSender<()>);
impl LegacyRosterReader for SignalLegacy {
    fn read(
        &self,
        owner: &str,
        products: &[String],
        handles: &[String],
        _: f64,
    ) -> Result<std::collections::HashMap<String, LegacyRosterProof>, WebReadError> {
        assert_eq!(owner, OWNER);
        assert_eq!(products, ["100010"]);
        assert_eq!(handles, ["ActorOne"]);
        self.0.send(()).unwrap();
        Ok(Default::default())
    }
}

#[test]
fn saved_batch_rechecks_cache_after_waiting_for_worker() {
    let (_temp, _store, jobs) = setup();
    let (started, reading) = sync_channel(1);
    let (resume, release) = sync_channel(1);
    let reader = Arc::new(PausedReader {
        calls: Mutex::default(),
        started,
        resume: Mutex::new(release),
    });
    jobs.set_web_reader(Some(reader.clone()));
    let (worker_done, worker_finished) = sync_channel(1);
    jobs.set_notify(Arc::new(move |_, _| worker_done.send(()).unwrap()));
    let p = json!(["100010"]);
    let h = vec!["ActorOne".to_string()];
    jobs.action(
        "start",
        &json!({"advertiser_id":OWNER, "product_ids":p, "account_ids":h}),
        None,
    )
    .unwrap();
    reading.recv_timeout(TIMEOUT).unwrap();
    let (miss, missed) = sync_channel(1);
    jobs.set_legacy_reader(Some(Arc::new(SignalLegacy(miss))));
    let (done, completed) = sync_channel(1);
    let child = jobs.clone();
    let sync = std::thread::spawn(move || {
        let result = child.read_for_batch(OWNER, &p, &h, false);
        done.send(result).unwrap();
    });
    missed.recv_timeout(TIMEOUT).unwrap();
    assert!(completed.try_recv().is_err());
    resume.send(()).unwrap();
    worker_finished.recv_timeout(TIMEOUT).unwrap();
    let rows = completed.recv_timeout(TIMEOUT).unwrap().unwrap();
    sync.join().unwrap();
    assert_eq!(rows["100010"]["cache_source"], "local");
    assert_eq!(*reader.calls.lock().unwrap(), ["100010"]);
}

struct PanickingWorker;
impl WebRosterReader for PanickingWorker {
    fn access(&self, _: &str) -> Result<Box<dyn WebBatchLease>, WebReadError> {
        Ok(Box::new(Lease(Arc::default())))
    }
    fn read(
        &self,
        _: Option<&str>,
        _: &str,
        _: &[String],
        _: &dyn Fn() -> bool,
    ) -> Result<Value, WebReadFailure> {
        panic!("synthetic worker adapter panic");
    }
}

#[test]
fn worker_finalization_keeps_recovering_after_an_adapter_panics() {
    let (_temp, store, jobs) = setup();
    jobs.set_web_reader(Some(Arc::new(PanickingWorker)));
    let (done, finished) = sync_channel(1);
    jobs.set_notify(Arc::new(move |_, _| done.send(()).unwrap()));
    let products = json!(["100010"]);
    let handles = ["ActorOne".into()];
    jobs.action(
        "start",
        &json!({"advertiser_id":OWNER, "product_ids":products, "account_ids":handles}),
        None,
    )
    .unwrap();
    finished.recv_timeout(TIMEOUT).unwrap();
    let status = jobs.action("status", &Value::Null, None).unwrap();
    assert_eq!(status["state"], "complete");
    assert_eq!(status["rows"][0]["status"], "failed");
    let config = fixture()
        .into_iter()
        .find(|case| case["name"] == "force-true")
        .unwrap();
    jobs.set_web_reader(Some(Arc::new(Scenario {
        config,
        store,
        calls: Mutex::default(),
        legacy_calls: Mutex::default(),
        leases: Arc::default(),
        writes_seen_by_reader: Mutex::default(),
    })));
    assert_eq!(
        jobs.read_for_batch(OWNER, &products, &handles, true)
            .unwrap()["100010"]["selection_ready"],
        true
    );
}
