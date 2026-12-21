use aixkom_qianchuan_http::{
    Ctx,
    http::{Reader, TokenProvider},
    jobs::{
        BatchAccountJobs, WEB_NOT_READY, WebBatchLease, WebReadError, WebReadFailure,
        WebRosterReader,
    },
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

struct Web {
    blocked: AtomicBool,
    entered: AtomicBool,
    calls: AtomicUsize,
    wrong_owner: bool,
}
impl WebRosterReader for Web {
    fn access(&self, _: &str) -> Result<Box<dyn WebBatchLease>, WebReadError> {
        Ok(Box::new(Lease))
    }
    fn read(
        &self,
        owner: Option<&str>,
        pid: &str,
        _: &[String],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value, WebReadFailure> {
        let owner = owner.unwrap_or("100001");
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.entered.store(true, Ordering::Release);
        let deadline = Instant::now() + Duration::from_secs(3);
        while self.blocked.load(Ordering::Acquire) && !cancelled() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(
            json!({"product_id":pid,"account_id":if self.wrong_owner{"100099"}else{owner},"source":"web","accounts_complete":true,"roster_complete":true,"accounts":[{"id":"sample1","name":"sample","eligible":true,"mall":true}],"message":"synthetic complete"}),
        )
    }
}
struct Lease;
impl WebBatchLease for Lease {}
fn wait(jobs: &BatchAccountJobs) -> Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let value = jobs.action("status", &Value::Null, None).unwrap();
        if value["state"] != "running" {
            return value;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
}
struct NoToken;
impl TokenProvider for NoToken {
    fn current(&self, _: &str) -> Result<String, String> {
        Err("synthetic unavailable".into())
    }
    fn invalidate(&self, _: &str, _: &str) {}
}

struct Legacy {
    calls: AtomicUsize,
    requests: std::sync::Mutex<Vec<Vec<String>>>,
    stamp: f64,
    fail: bool,
}
impl aixkom_qianchuan_http::jobs::LegacyRosterReader for Legacy {
    fn read(
        &self,
        owner: &str,
        ids: &[String],
        handles: &[String],
        _: f64,
    ) -> Result<
        std::collections::HashMap<String, aixkom_qianchuan_http::jobs::LegacyRosterProof>,
        WebReadError,
    > {
        assert!(!owner.is_empty() && !handles.is_empty());
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.requests.lock().unwrap().push(ids.to_vec());
        if self.fail {
            return Err(WebReadError {
                message: "合成 SQLite 读取失败。".into(),
                ..Default::default()
            });
        }
        Ok(ids.iter().map(|pid| (pid.clone(), aixkom_qianchuan_http::jobs::LegacyRosterProof(json!({
            "product_id":pid,"account_id":owner,"source":"legacy_batch","cache_source":"legacy",
            "evidence_scope":"selection","legacy_origin":"saved_selection","evidence_handles":handles,
            "evidence_at":self.stamp,"expires_at":self.stamp+86400.,"selection_ready":true,
            "accounts_complete":false,"roster_complete":false,"batch_id":"synthetic-batch","group":handles,
            "message":"synthetic original text","accounts":handles.iter().map(|h|json!({"id":h,"eligible":null,"mall":null,"issue":""})).collect::<Vec<_>>()
        })))).collect())
    }
}
fn stamp() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
        - 100.
}
fn web() -> Arc<Web> {
    Arc::new(Web {
        blocked: AtomicBool::new(false),
        entered: AtomicBool::new(false),
        calls: AtomicUsize::new(0),
        wrong_owner: false,
    })
}
fn legacy(stamp: f64, fail: bool) -> Arc<Legacy> {
    Arc::new(Legacy {
        calls: AtomicUsize::new(0),
        requests: Default::default(),
        stamp,
        fail,
    })
}
#[test]
fn original_ast_legacy_proofs_and_selection_projection_match() {
    use aixkom_qianchuan_http::jobs::{legacy_row, scope_web_result};
    let cases: Value =
        serde_json::from_str(include_str!("../../../migration/r16/legacy-fixtures.json")).unwrap();
    for case in cases.as_array().unwrap() {
        let row = legacy_row(
            &case["proof"],
            "100001",
            "100002",
            "sample",
            &["sample1".into()],
            1000.,
        );
        assert_eq!(
            row.as_ref().unwrap_or(&Value::Null),
            &case["row"],
            "{}",
            case["name"]
        );
        if let Some(mut row) = row {
            scope_web_result(&mut row, &["other".into()]);
            assert_eq!(row["status"], "partial");
            assert_eq!(row["selection_ready"], false);
            assert_eq!(
                row["selection_reason"],
                "上次批次仅记录了当时所选抖音号组合。"
            );
        }
    }
}
#[test]
fn legacy_history_restores_without_read_write_or_renewal_and_retry_rechecks_group() {
    use aixkom_store::BatchTable;
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(aixkom_store::Store::open(root.path()).unwrap());
    let jobs = BatchAccountJobs::new(store.clone(), "a".repeat(64)).unwrap();
    let web = web();
    let legacy = legacy(stamp(), false);
    jobs.set_web_reader(Some(web.clone()));
    jobs.set_legacy_reader(Some(legacy.clone()));
    let notices = Arc::new(std::sync::Mutex::new(Vec::new()));
    let out = notices.clone();
    jobs.set_notify(Arc::new(move |t, m| {
        out.lock().unwrap().push((t.into(), m.into()))
    }));
    let p = json!({"advertiser_id":"100001","product_ids":["100002","100003"],"account_ids":["sample1"]});
    let cached = jobs.action("cached", &p, None).unwrap();
    assert_eq!(cached["legacy_count"], 2);
    assert_eq!(cached["cached_count"], 2);
    assert_eq!(cached["retry_product_ids"], json!([]));
    jobs.action("start", &p, None).unwrap();
    let done = wait(&jobs);
    wait_notice(&notices, 1);
    assert_eq!(done["legacy_count"], 2);
    assert_eq!(web.calls.load(Ordering::SeqCst), 0);
    assert_eq!(notices.lock().unwrap()[0].1, "已沿用本机记录 2 款。");
    assert_eq!(done["rows"][0]["expires_at"], json!(legacy.stamp + 86400.));
    for pid in ["100002", "100003"] {
        assert!(
            store
                .read_snapshot(|s| s.batch_row(
                    BatchTable::RosterObservation,
                    &[json!(format!("{}:100001", "a".repeat(64))), json!(pid)]
                ))
                .unwrap()
                .is_none()
        );
    }
    assert!(
        jobs.action("retry", &json!({"job_id":done["job_id"]}), None)
            .is_err()
    );
    let before = legacy.calls.load(Ordering::SeqCst);
    jobs.action(
        "retry",
        &json!({"job_id":done["job_id"],"account_ids":["other"]}),
        None,
    )
    .unwrap();
    let retry = wait(&jobs);
    wait_notice(&notices, 2);
    assert_eq!(web.calls.load(Ordering::SeqCst), 2);
    assert_eq!(retry["legacy_count"], 0);
    assert_eq!(legacy.calls.load(Ordering::SeqCst), before);
    let mut force = p.clone();
    force["force_refresh"] = json!(true);
    jobs.action("start", &force, None).unwrap();
    wait(&jobs);
    wait_notice(&notices, 3);
    assert_eq!(legacy.calls.load(Ordering::SeqCst), before);
    assert_eq!(web.calls.load(Ordering::SeqCst), 4);
}
#[test]
fn first_row_owner_restores_legacy_pending_and_errors_propagate() {
    for fail in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let jobs = BatchAccountJobs::new(
            Arc::new(aixkom_store::Store::open(root.path()).unwrap()),
            "a".repeat(64),
        )
        .unwrap();
        let web = web();
        let legacy = legacy(stamp(), fail);
        jobs.set_web_reader(Some(web.clone()));
        jobs.set_legacy_reader(Some(legacy.clone()));
        let p = json!({"product_ids":["100002","100003"],"account_ids":["sample1"]});
        assert_eq!(jobs.action("cached", &p, None).unwrap()["legacy_count"], 0);
        assert_eq!(legacy.calls.load(Ordering::SeqCst), 0);
        jobs.action("start", &p, None).unwrap();
        let done = wait(&jobs);
        assert_eq!(web.calls.load(Ordering::SeqCst), 1);
        assert_eq!(done["advertiser_id"], "100001");
        assert_eq!(legacy.requests.lock().unwrap()[0], vec!["100003"]);
        if fail {
            for row in done["rows"].as_array().unwrap() {
                assert_eq!(row["status"], "failed");
                assert_eq!(row["message"], row["diagnostic"]["reason"]);
            }
        } else {
            assert_eq!(done["legacy_count"], 1);
        }
        let bound =
            json!({"advertiser_id":"100001","product_ids":["100004"],"account_ids":["sample1"]});
        if fail {
            assert!(
                jobs.action("cached", &bound, None)
                    .unwrap_err()
                    .message
                    .contains("SQLite")
            );
            assert!(
                jobs.action("start", &bound, None)
                    .unwrap_err()
                    .message
                    .contains("SQLite")
            );
        }
    }
}
#[test]
fn legacy_requires_strictly_newer_evidence_than_both_observation_and_attempt() {
    use aixkom_store::{BatchChange, BatchTable};
    let original: Value = serde_json::from_str(include_str!(
        "../../../migration/r16/legacy-ast-results.json"
    ))
    .unwrap();
    for case in original["strict_boundaries"].as_array().unwrap() {
        let observation = case["observation"].as_f64().unwrap();
        let attempt = case["attempt"].as_f64().unwrap();
        let expected = case["legacy_count"].clone();
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(aixkom_store::Store::open(root.path()).unwrap());
        let jobs = BatchAccountJobs::new(store.clone(), "a".repeat(64)).unwrap();
        jobs.set_web_reader(Some(web()));
        let ts = stamp();
        jobs.set_legacy_reader(Some(legacy(ts, false)));
        let owner = format!("{}:100001", "a".repeat(64));
        let invalid = json!({"product_id":"100099","account_id":"100001","status":"partial","accounts":[],"roster_complete":false,"message":"old"});
        let old = json!({"owner":owner,"product":"100002","scope":["sample1"],"observed":ts+observation,"data":invalid});
        let failed = json!({"owner":owner,"product":"100002","scope":["sample1"],"observed":ts+attempt,"retry_at":ts+900.,"data":invalid});
        store
            .batch_transaction(|tx| {
                tx.apply(&[
                    BatchChange::Upsert(BatchTable::RosterObservation, old.as_object().unwrap()),
                    BatchChange::Upsert(BatchTable::RosterAttempt, failed.as_object().unwrap()),
                ])
            })
            .unwrap();
        let p =
            json!({"advertiser_id":"100001","product_ids":["100002"],"account_ids":["sample1"]});
        assert_eq!(
            jobs.action("cached", &p, None).unwrap()["legacy_count"],
            expected
        );
        let proof = legacy(ts + 2., false);
        jobs.set_legacy_reader(Some(proof));
        assert_eq!(jobs.action("cached", &p, None).unwrap()["legacy_count"], 1);
    }
}
#[test]
fn local_attempt_api_and_empty_handles_do_not_query_legacy() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(aixkom_store::Store::open(root.path()).unwrap());
    let jobs = BatchAccountJobs::new(store.clone(), "a".repeat(64)).unwrap();
    jobs.set_web_reader(Some(web()));
    let p = json!({"advertiser_id":"100001","product_ids":["100002"],"account_ids":["sample1"]});
    jobs.action("start", &p, None).unwrap();
    wait(&jobs);
    let legacy = legacy(stamp(), true);
    jobs.set_legacy_reader(Some(legacy.clone()));
    assert_eq!(jobs.action("cached", &p, None).unwrap()["cached_count"], 1);
    let empty = json!({"advertiser_id":"100001","product_ids":["100003"]});
    assert_eq!(
        jobs.action("cached", &empty, None).unwrap()["legacy_count"],
        0
    );
    let ctx = Ctx::new(
        Reader::new("100001", Arc::new(NoToken)).unwrap(),
        store,
        "a".repeat(64),
        Arc::default(),
        vec![],
    )
    .unwrap();
    let api = json!({"read_mode":"api","product_ids":["100003"],"account_ids":["sample1"]});
    assert_eq!(
        jobs.action("cached", &api, Some(&ctx)).unwrap()["legacy_count"],
        0
    );
    assert_eq!(legacy.calls.load(Ordering::SeqCst), 0);
    jobs.set_web_reader(Some(Arc::new(BatchWeb {
        mode: 2,
        accesses: Arc::default(),
        drops: Arc::default(),
        reads: AtomicUsize::new(0),
    })));
    jobs.set_legacy_reader(None);
    jobs.action(
        "start",
        &json!({"advertiser_id":"100001","product_ids":["100004"],"account_ids":["sample1"]}),
        None,
    )
    .unwrap();
    wait(&jobs);
    jobs.set_legacy_reader(Some(legacy.clone()));
    assert_eq!(
        jobs.action(
            "cached",
            &json!({"advertiser_id":"100001","product_ids":["100004"],"account_ids":["sample1"]}),
            None
        )
        .unwrap()["attempt_count"],
        1
    );
    assert_eq!(legacy.calls.load(Ordering::SeqCst), 0);
}

fn legacy_projection(snap: &Value) -> Value {
    let mut result = json!({});
    for k in [
        "state",
        "advertiser_id",
        "account_ids",
        "counts",
        "cached_count",
        "legacy_count",
        "attempt_count",
        "read_count",
        "retry_product_ids",
        "accounts",
    ] {
        result[k] = snap[k].clone();
    }
    result["rows"] = json!(
        snap["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                let mut out = json!({});
                for k in [
                    "product_id",
                    "status",
                    "source",
                    "cache_source",
                    "evidence_scope",
                    "selection_ready",
                    "selection_reason",
                    "accounts_complete",
                    "roster_complete",
                ] {
                    out[k] = row[k].clone();
                }
                out
            })
            .collect::<Vec<_>>()
    );
    result
}
#[test]
fn original_ast_legacy_queue_scenarios_match_cached_start_retry_owner_force_group_and_notices() {
    let original: Value = serde_json::from_str(include_str!(
        "../../../migration/r16/legacy-ast-results.json"
    ))
    .unwrap();
    for case in original["scenarios"].as_array().unwrap() {
        let root = tempfile::tempdir().unwrap();
        let jobs = BatchAccountJobs::new(
            Arc::new(aixkom_store::Store::open(root.path()).unwrap()),
            "a".repeat(64),
        )
        .unwrap();
        let web = web();
        let legacy = legacy(
            stamp(),
            case["name"].as_str().unwrap().starts_with("sqlite"),
        );
        jobs.set_web_reader(Some(web.clone()));
        jobs.set_legacy_reader(Some(legacy.clone()));
        let notices = Arc::new(std::sync::Mutex::new(Vec::new()));
        let out = notices.clone();
        jobs.set_notify(Arc::new(move |t, m| {
            out.lock().unwrap().push((t.into(), m.into()))
        }));
        let mut completed = 0;
        for step in case["steps"].as_array().unwrap() {
            let action = step["action"].as_str().unwrap();
            let mut payload = step["payload"].clone();
            if action == "retry" {
                payload["job_id"] =
                    jobs.action("status", &Value::Null, None).unwrap()["job_id"].clone();
            }
            let result = jobs.action(action, &payload, None);
            if let Some(error) = step["error"].as_str() {
                assert_eq!(result.unwrap_err().message, error, "{}", case["name"]);
            } else {
                let mut result = result.unwrap();
                if action != "cached" {
                    result = wait(&jobs);
                    completed += 1;
                    wait_notice(&notices, completed);
                }
                assert_eq!(
                    legacy_projection(&result),
                    step["result"],
                    "{} / {action}",
                    case["name"]
                );
            }
        }
        assert_eq!(
            json!(*legacy.requests.lock().unwrap()),
            case["legacy_calls"],
            "{}",
            case["name"]
        );
        assert_eq!(
            web.calls.load(Ordering::SeqCst),
            case["web_reads"].as_u64().unwrap() as usize,
            "{}",
            case["name"]
        );
        assert_eq!(
            json!(*notices.lock().unwrap()),
            case["notices"],
            "{}",
            case["name"]
        );
    }
}
#[test]
fn web_and_api_share_current_job_cancel_retry_cache_and_deduplication() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(aixkom_store::Store::open(root.path()).unwrap());
    let jobs = BatchAccountJobs::new(store.clone(), "a".repeat(64)).unwrap();
    let p = json!({"product_ids":["100002","100003"],"account_ids":["sample1"]});
    assert_eq!(
        jobs.action("start", &p, None).unwrap_err().message,
        WEB_NOT_READY
    );
    let web = Arc::new(Web {
        blocked: AtomicBool::new(true),
        entered: AtomicBool::new(false),
        calls: AtomicUsize::new(0),
        wrong_owner: false,
    });
    jobs.set_web_reader(Some(web.clone()));
    let first = jobs.action("start", &p, None).unwrap();
    assert_eq!(first["read_mode"], "web");
    let deadline = Instant::now() + Duration::from_secs(3);
    while !web.entered.load(Ordering::Acquire) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        jobs.action("start", &p, None).unwrap()["job_id"],
        first["job_id"]
    );
    let mut auto = p.clone();
    auto["read_mode"] = json!("auto");
    assert!(jobs.action("start", &auto, None).is_err());
    let reader = Reader::new("100001", Arc::new(NoToken)).unwrap();
    let api = Ctx::new(reader, store, "a".repeat(64), Arc::default(), vec![]).unwrap();
    let mut api_p = p.clone();
    api_p["read_mode"] = json!("api");
    assert!(
        jobs.action("start", &api_p, Some(&api))
            .unwrap_err()
            .message
            .contains("另一批")
    );
    assert!(
        jobs.action("cancel", &json!({"job_id":"wrong"}), None)
            .is_err()
    );
    jobs.action("cancel", &json!({"job_id":first["job_id"]}), None)
        .unwrap();
    let cancelled = wait(&jobs);
    assert_eq!(cancelled["state"], "cancelled");
    assert_eq!(web.calls.load(Ordering::Relaxed), 1);
    web.blocked.store(false, Ordering::Release);
    let retry = jobs
        .action("retry", &json!({"job_id":first["job_id"]}), None)
        .unwrap();
    assert_eq!(retry["job_id"], first["job_id"]);
    assert_eq!(retry["read_mode"], "web");
    let done = wait(&jobs);
    assert_eq!(done["state"], "complete");
    assert_eq!(jobs.action("cached", &p, None).unwrap()["cached_count"], 0);
    let mut bound = p.clone();
    bound["advertiser_id"] = json!("100001");
    let cached = jobs.action("cached", &bound, None).unwrap();
    assert_eq!(cached["cached_count"], 2);
    let again = jobs.action("start", &p, None).unwrap();
    wait(&jobs);
    assert_ne!(again["job_id"], first["job_id"]);
    assert_eq!(web.calls.load(Ordering::Relaxed), 3);
    let started = jobs.action("start", &api_p, Some(&api)).unwrap();
    let failed = wait(&jobs);
    assert_eq!(failed["job_id"], started["job_id"]);
    assert_eq!(failed["read_mode"], "api");
    assert_eq!(started["cached_count"], 0);
    assert!(
        jobs.action("status", &json!({"job_id":first["job_id"]}), None)
            .is_err()
    );
    let retry = jobs
        .action("retry", &json!({"job_id":started["job_id"]}), None)
        .unwrap();
    assert_eq!(retry["read_mode"], "api");
    wait(&jobs);
    jobs.set_web_reader(None);
    assert_eq!(
        jobs.action("start", &p, None).unwrap_err().message,
        WEB_NOT_READY
    );
}
#[test]
fn injected_web_observation_cannot_claim_another_advertiser() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(aixkom_store::Store::open(root.path()).unwrap());
    let jobs = BatchAccountJobs::new(store, "a".repeat(64)).unwrap();
    jobs.set_web_reader(Some(Arc::new(Web {
        blocked: AtomicBool::new(false),
        entered: AtomicBool::new(false),
        calls: AtomicUsize::new(0),
        wrong_owner: true,
    })));
    let p = json!({"product_ids":["100002"],"read_mode":"auto","advertiser_id":"100001"});
    jobs.action("start", &p, None).unwrap();
    let done = wait(&jobs);
    assert_eq!(done["rows"][0]["status"], "failed");
    assert_eq!(done["rows"][0]["source"], "web");
    assert_eq!(done["rows"][0]["account_id"], "100001");
    assert_eq!(jobs.action("cached", &p, None).unwrap()["cached_count"], 0);
}

struct BatchWeb {
    mode: u8,
    accesses: Arc<AtomicUsize>,
    drops: Arc<AtomicUsize>,
    reads: AtomicUsize,
}
struct CountedLease(Arc<AtomicUsize>);
impl WebBatchLease for CountedLease {}
impl Drop for CountedLease {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}
impl WebRosterReader for BatchWeb {
    fn access(&self, _: &str) -> Result<Box<dyn WebBatchLease>, WebReadError> {
        self.accesses.fetch_add(1, Ordering::SeqCst);
        if self.mode == 2 {
            return Err(WebReadError {
                message: "synthetic access failure".into(),
                code: "session_busy".into(),
                kind: "qianchuan".into(),
                ..Default::default()
            });
        }
        Ok(Box::new(CountedLease(self.drops.clone())))
    }
    fn read(
        &self,
        owner: Option<&str>,
        pid: &str,
        _: &[String],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value, WebReadFailure> {
        let owner = owner.unwrap_or("100001");
        self.reads.fetch_add(1, Ordering::SeqCst);
        if self.mode == 3 {
            return Err(WebReadFailure::WindowInterrupted(
                "后台工作台已被接管或关闭。".into(),
            ));
        }
        assert_ne!(self.mode, 4, "synthetic worker panic");
        if self.mode == 5 {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !cancelled() {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        Err(WebReadError {
            message: "synthetic product unavailable".into(),
            code: "product_unavailable".into(),
            kind: "qianchuan".into(),
            product_id: pid.into(),
            account_id: if self.mode == 1 {
                "100099".into()
            } else {
                owner.into()
            },
            ..Default::default()
        }
        .into())
    }
}
fn wait_notice(notices: &std::sync::Mutex<Vec<(String, String)>>, n: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while notices.lock().unwrap().len() < n {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
}
#[test]
fn terminal_proof_cache_expiry_and_explicit_retry_match_original() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(aixkom_store::Store::open(root.path()).unwrap());
    let jobs = BatchAccountJobs::new(store, "a".repeat(64)).unwrap();
    let reader = Arc::new(BatchWeb {
        mode: 0,
        accesses: Arc::default(),
        drops: Arc::default(),
        reads: AtomicUsize::new(0),
    });
    let notices = Arc::new(std::sync::Mutex::new(Vec::new()));
    let out = notices.clone();
    jobs.set_notify(Arc::new(move |title, message| {
        out.lock().unwrap().push((title.into(), message.into()))
    }));
    jobs.set_web_reader(Some(reader.clone()));
    let p = json!({"product_ids":["100002","100003"],"account_ids":["sample1"],"advertiser_id":"100001"});
    jobs.action("start", &p, None).unwrap();
    let done = wait(&jobs);
    for row in done["rows"].as_array().unwrap() {
        assert_eq!(row["status"], "skipped");
        assert!(row["expires_at"].as_f64().unwrap() > row["evidence_at"].as_f64().unwrap());
    }
    wait_notice(&notices, 1);
    let original: Value = serde_json::from_str(include_str!(
        "../../../migration/r16/batch-ast-results.json"
    ))
    .unwrap();
    assert_eq!(
        notices.lock().unwrap()[0],
        (
            original["notices"][0]["title"].as_str().unwrap().into(),
            original["notices"][0]["message"].as_str().unwrap().into()
        )
    );
    assert_eq!(reader.accesses.load(Ordering::SeqCst), 1);
    assert_eq!(reader.drops.load(Ordering::SeqCst), 1);
    assert_eq!(jobs.action("cached", &p, None).unwrap()["cached_count"], 2);
    jobs.action("start", &p, None).unwrap();
    let cached = wait(&jobs);
    assert_eq!(reader.accesses.load(Ordering::SeqCst), 1);
    assert!(
        jobs.action("retry", &json!({"job_id":cached["job_id"]}), None)
            .is_err()
    );
    jobs.action(
        "retry",
        &json!({"job_id":cached["job_id"],"product_ids":["100002"]}),
        None,
    )
    .unwrap();
    wait(&jobs);
    assert_eq!(reader.accesses.load(Ordering::SeqCst), 2);
}
#[test]
fn lease_lifetime_access_error_interruption_panic_and_cancel_are_batch_scoped() {
    for mode in 1..=5 {
        let root = tempfile::tempdir().unwrap();
        let jobs = Arc::new(
            BatchAccountJobs::new(
                Arc::new(aixkom_store::Store::open(root.path()).unwrap()),
                "a".repeat(64),
            )
            .unwrap(),
        );
        let reader = Arc::new(BatchWeb {
            mode,
            accesses: Arc::default(),
            drops: Arc::default(),
            reads: AtomicUsize::new(0),
        });
        jobs.set_web_reader(Some(reader.clone()));
        let notices = Arc::new(std::sync::Mutex::new(Vec::new()));
        let out = notices.clone();
        let r = reader.clone();
        jobs.set_notify(Arc::new(move |title, message| {
            assert_eq!(r.drops.load(Ordering::SeqCst), usize::from(mode != 2));
            out.lock()
                .unwrap()
                .push((title.to_owned(), message.to_owned()));
        }));
        let started = jobs
            .action(
                "start",
                &json!({"product_ids":["100002","100003"],"advertiser_id":"100001"}),
                None,
            )
            .unwrap();
        if mode == 5 {
            let deadline = Instant::now() + Duration::from_secs(3);
            while reader.reads.load(Ordering::SeqCst) == 0 {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
            jobs.action("cancel", &json!({"job_id":started["job_id"]}), None)
                .unwrap();
        }
        let done = wait(&jobs);
        wait_notice(&notices, 1);
        assert_eq!(reader.accesses.load(Ordering::SeqCst), 1);
        assert_eq!(notices.lock().unwrap().len(), 1);
        if mode == 1 {
            for row in done["rows"].as_array().unwrap() {
                assert_eq!(row["diagnostic"]["code"], "product_search_unverified");
                assert_eq!(row["status"], "failed");
            }
        }
        if mode == 2 {
            assert_eq!(reader.reads.load(Ordering::SeqCst), 0);
            assert_eq!(
                done["rows"][0]["diagnostic"]["code"],
                done["rows"][1]["diagnostic"]["code"]
            );
            assert_eq!(done["rows"][0]["message"], done["rows"][1]["message"]);
        }
        if mode == 3 {
            assert_eq!(done["rows"][0]["status"], "cancelled");
            assert_eq!(done["rows"][0]["source"], "web");
            assert_eq!(done["rows"][0]["read_attempted"], false);
            assert!(
                done["rows"][1]["message"]
                    .as_str()
                    .unwrap()
                    .contains("本款尚未读取。")
            );
        }
        assert_eq!(
            notices.lock().unwrap()[0].0,
            if mode == 3 || mode == 5 {
                "整批可选抖音号读取已取消"
            } else {
                "整批可选抖音号读取完成"
            }
        );
    }
}
#[test]
fn api_completion_sends_exactly_one_shared_notification_without_web_access() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(aixkom_store::Store::open(root.path()).unwrap());
    let jobs = BatchAccountJobs::new(store.clone(), "a".repeat(64)).unwrap();
    let notices = Arc::new(std::sync::Mutex::new(Vec::new()));
    let out = notices.clone();
    jobs.set_notify(Arc::new(move |t, m| {
        out.lock().unwrap().push((t.into(), m.into()))
    }));
    let reader = Reader::new("100001", Arc::new(NoToken)).unwrap();
    let ctx = Ctx::new(reader, store, "a".repeat(64), Arc::default(), vec![]).unwrap();
    jobs.action(
        "start",
        &json!({"read_mode":"api","product_ids":["100002"]}),
        Some(&ctx),
    )
    .unwrap();
    wait(&jobs);
    wait_notice(&notices, 1);
    assert_eq!(
        *notices.lock().unwrap(),
        vec![(
            "整批可选抖音号读取完成".into(),
            "还有 1 款待核对，可在整批结果中查看原因并重读。".into()
        )]
    );
}
#[test]
fn original_ast_row_scope_and_proof_match_all_fixtures() {
    use aixkom_qianchuan_http::jobs::{confirmed_product_outcome, scope_web_result, web_error_row};
    let cases: Value =
        serde_json::from_str(include_str!("../../../migration/r16/row-fixtures.json")).unwrap();
    for case in cases.as_array().unwrap() {
        let e = &case["error"];
        let error = WebReadError {
            message: e["message"].as_str().unwrap().into(),
            code: e["code"].as_str().unwrap().into(),
            kind: e["kind"].as_str().unwrap().into(),
            product_id: e["product_id"].as_str().unwrap().into(),
            account_id: e["account_id"].as_str().unwrap().into(),
            ..Default::default()
        };
        let owner = case["owner"].as_str().unwrap();
        let mut row = web_error_row("100002", "sample", "failed", &error, owner);
        assert_eq!(row, case["row"]);
        assert_eq!(
            confirmed_product_outcome(&row, owner, "100002"),
            case["terminal"].as_bool().unwrap()
        );
        scope_web_result(&mut row, &["sample1".into()]);
        assert_eq!(row, case["scoped"]);
    }
}
struct Establish {
    calls: AtomicUsize,
    second: AtomicBool,
}
impl WebRosterReader for Establish {
    fn access(&self, _: &str) -> Result<Box<dyn WebBatchLease>, WebReadError> {
        Ok(Box::new(Lease))
    }
    fn read(
        &self,
        owner: Option<&str>,
        pid: &str,
        _: &[String],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value, WebReadFailure> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            assert_eq!(owner, None);
        } else {
            assert_eq!(owner, Some("100001"));
            self.second.store(true, Ordering::Release);
            let deadline = Instant::now() + Duration::from_secs(3);
            while !cancelled() {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        Ok(
            json!({"product_id":pid,"account_id":"100001","source":"web","roster_complete":true,"accounts_complete":true,"accounts":[],"message":"已核对。"}),
        )
    }
}
#[test]
fn first_row_binds_owner_then_restores_pending_cache_and_matches_owner_deduplication() {
    let root = tempfile::tempdir().unwrap();
    let jobs = BatchAccountJobs::new(
        Arc::new(aixkom_store::Store::open(root.path()).unwrap()),
        "a".repeat(64),
    )
    .unwrap();
    jobs.set_web_reader(Some(Arc::new(Web {
        blocked: AtomicBool::new(false),
        entered: AtomicBool::new(false),
        calls: AtomicUsize::new(0),
        wrong_owner: false,
    })));
    jobs.action(
        "start",
        &json!({"advertiser_id":"100001","product_ids":["100004"]}),
        None,
    )
    .unwrap();
    wait(&jobs);
    let reader = Arc::new(Establish {
        calls: AtomicUsize::new(0),
        second: AtomicBool::new(false),
    });
    jobs.set_web_reader(Some(reader.clone()));
    let p = json!({"product_ids":["100002","100003","100004"]});
    let start = jobs.action("start", &p, None).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !reader.second.load(Ordering::Acquire) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        jobs.action("status", &Value::Null, None).unwrap()["rows"][2]["cache_source"],
        "local"
    );
    for owner in [None, Some("100001"), Some("100099")] {
        let mut payload = p.clone();
        if let Some(owner) = owner {
            payload["advertiser_id"] = json!(owner);
        }
        let result = jobs.action("start", &payload, None);
        if owner == Some("100099") {
            assert!(result.is_err());
        } else {
            assert_eq!(result.unwrap()["job_id"], start["job_id"]);
        }
    }
    jobs.action("cancel", &json!({"job_id":start["job_id"]}), None)
        .unwrap();
    let done = wait(&jobs);
    assert_eq!(done["advertiser_id"], "100001");
    assert_eq!(reader.calls.load(Ordering::SeqCst), 2);
}
