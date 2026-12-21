//! Lazy adapter for the single shared batch worker.
use aixkom_dedicated_session::session::{Error, Session};
use aixkom_qianchuan_http::jobs::{WebBatchLease, WebReadError, WebReadFailure, WebRosterReader};
use serde_json::{Value, json};
use std::sync::Arc;
pub(crate) struct WebRoster {
    pub session: Arc<dyn Fn() -> Arc<Session> + Send + Sync>,
    pub root: std::path::PathBuf,
}
#[cfg(all(test, feature = "test-doubles"))]
#[path = "dedicated_batch_tests.rs"]
mod legacy_tests;
impl WebRoster {
    /// Keep SessionError metadata intact until the structured WebReadError port arrives.
    pub(crate) fn observation(
        &self,
        advertiser: Option<&str>,
        product: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value, Error> {
        let raw = (self.session)().accounts_cancelled(product, advertiser, cancelled)?;
        normalize_result(raw, product, advertiser)
    }
}
/// Original BatchAccountJobs._result projection, after the DedicatedReader has read the page.
fn normalize_result(raw: Value, pid: &str, expected: Option<&str>) -> Result<Value, Error> {
    let error = |s: &str| Error::new(s, "", "");
    if raw["product_id"] != pid {
        return Err(error("后台返回的商品 ID 与本款不一致。"));
    }
    let owner = raw["account_id"]
        .as_str()
        .filter(|s| aixkom_dedicated_session::session::valid_id(s))
        .ok_or_else(|| error("商品和广告账户 ID 须为完整数字文本。"))?;
    if expected.is_some_and(|s| !s.is_empty() && s != owner) {
        return Err(error("后台返回的广告账户与本批不一致。"));
    }
    let records = raw["accounts"]
        .as_array()
        .ok_or_else(|| error("未取得该商品的抖音号候选列表。"))?;
    let mut roster_complete = raw
        .get("roster_complete")
        .unwrap_or(&raw["accounts_complete"])
        == true;
    let mut issues = Vec::<String>::new();
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut accounts: Vec<Value> = Vec::new();
    for record in records {
        let Some(id) = record["id"].as_str().filter(|s| {
            !s.is_empty()
                && s.chars().count() <= 80
                && !s.chars().any(qianchuan_domain::whitespace)
                && !s.contains("...")
                && !s.contains('…')
        }) else {
            issues.push("有候选号缺少完整抖音号。".into());
            roster_complete = false;
            continue;
        };
        let eligible = if record["eligible"].is_boolean() {
            record["eligible"].clone()
        } else {
            Value::Null
        };
        let mut reason = record["reason"]
            .as_str()
            .unwrap_or_default()
            .trim_matches(qianchuan_domain::whitespace)
            .to_owned();
        if eligible.is_null() {
            if reason.is_empty() {
                reason = "官方未确认该号的本款可投资格。".into();
            }
            issues.push(format!("{id} · {reason}"));
        } else if eligible == false && reason.is_empty() {
            reason = "官方显示该号在本款不可选。".into();
        }
        let name = record["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(id);
        let mut item = json!({"id":id,"name":name,"eligible":eligible,"mall":record["mall"]==true,"selected":record["selected"]==true,"reason":reason,"issue":if qianchuan_domain::truthy(&record["issue"]) {record["issue"].clone()} else {json!("")}});
        if [
            "active",
            "managed",
            "on_delivery",
            "requires_authorization",
            "denied",
            "unverified",
            "unselectable",
        ]
        .contains(&record["authorization_status"].as_str().unwrap_or_default())
        {
            item["authorization_status"] = record["authorization_status"].clone();
        }
        let key = super::dedicated_reads::casefold(id);
        if let Some(&index) = seen.get(&key) {
            let old = &mut accounts[index];
            let reason = "同一公开抖音号出现多条候选记录，账号身份不唯一。";
            for (k, v) in [
                ("eligible", Value::Null),
                ("mall", Value::Null),
                ("selected", json!(false)),
                ("issue", json!("duplicate")),
                ("reason", json!(reason)),
            ] {
                old[k] = v;
            }
            issues.push(format!("{id} · {reason}"));
        } else {
            seen.insert(key, accounts.len());
            accounts.push(item);
        }
    }
    let complete = roster_complete && raw["accounts_complete"] == true && issues.is_empty();
    let mut messages = vec![
        raw["message"]
            .as_str()
            .unwrap_or_default()
            .trim_matches(qianchuan_domain::whitespace)
            .to_owned(),
    ];
    messages.extend(issues);
    let mut unique = Vec::new();
    for s in messages {
        if !s.is_empty() && !unique.contains(&s) {
            unique.push(s);
        }
    }
    let message = if unique.is_empty() {
        if complete {
            "已核对本款完整候选列表。".into()
        } else {
            "本款候选列表尚未完整核实。".into()
        }
    } else {
        unique.join(" ")
    };
    Ok(
        json!({"product_id":pid,"name":"","status":if complete {"complete"} else {"partial"},"account_id":owner,"accounts_complete":complete,"roster_complete":roster_complete,"accounts":accounts,"message":message,"source":"web","requires_mall":raw["requires_mall"]==true}),
    )
}
fn structured_error(e: Error) -> WebReadError {
    WebReadError {
        product_id: e.evidence["product_id"].as_str().unwrap_or_default().into(),
        account_id: e.evidence["account_id"].as_str().unwrap_or_default().into(),
        category: e.evidence["category"].as_str().unwrap_or_default().into(),
        write_state: e.evidence["write_state"]
            .as_str()
            .unwrap_or_default()
            .into(),
        code: e.code,
        kind: e.kind,
        message: e.message,
    }
}
struct Lease {
    _file: std::fs::File,
}
impl WebBatchLease for Lease {}
impl WebRosterReader for WebRoster {
    fn access(&self, _: &str) -> Result<Box<dyn WebBatchLease>, WebReadError> {
        use std::os::windows::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(self.root.join("workbench.lock"))
            .map_err(|_| {
                structured_error(Error::new(
                    "工作台正在核对其他商品，请等该次操作结束。",
                    "",
                    "",
                ))
            })?;
        Ok(Box::new(Lease { _file: file }))
    }
    fn read(
        &self,
        advertiser: Option<&str>,
        product_id: &str,
        _handles: &[String],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value, WebReadFailure> {
        self.observation(advertiser, product_id, cancelled)
            .map_err(|e| {
                if e.evidence["interrupted"] == true {
                    WebReadFailure::WindowInterrupted(e.message)
                } else {
                    WebReadFailure::Session(structured_error(e))
                }
            })
    }
}
#[cfg(all(test, feature = "test-doubles"))]
mod tests {
    use super::*;
    use aixkom_dedicated_session::test_doubles::fixture;
    #[test]
    fn batch_lease_is_lazy_exclusive_and_released_before_notice() {
        let root = tempfile::tempdir().unwrap();
        let reader = Arc::new(WebRoster {
            root: root.path().to_owned(),
            session: Arc::new(|| panic!("lease must not read session")),
        });
        let lease = reader.access("").unwrap();
        assert!(reader.access("").is_err());
        drop(lease);
        assert!(reader.access("").is_ok());
    }
    #[test]
    fn actual_reader_product_proof_survives_shared_jobs_cache_retry_and_notification() {
        use aixkom_qianchuan_http::jobs::BatchAccountJobs;
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join("verified.json"),
            br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000}}"#,
        )
        .unwrap();
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../../../migration/r15b/reader-cases.json"))
                .unwrap();
        let c = cases
            .iter()
            .find(|c| c["case"]["name"] == "accounts-unavailable")
            .unwrap();
        let (factory, clock, _) = fixture(c["case"]["fixture"].clone());
        let session = Session::new(temp.path().to_owned(), factory, clock);
        let reader = Arc::new(WebRoster {
            root: temp.path().to_owned(),
            session: Arc::new(move || session.clone()),
        });
        let jobs = BatchAccountJobs::new(
            Arc::new(aixkom_store::Store::open(&temp.path().join("store")).unwrap()),
            "a".repeat(64),
        )
        .unwrap();
        jobs.set_web_reader(Some(reader.clone()));
        let notices = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = notices.clone();
        jobs.set_notify(Arc::new(move |_, _| {
            assert!(reader.access("").is_ok());
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }));
        let wait = || {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let s = jobs.action("status", &Value::Null, None).unwrap();
                if s["state"] != "running" {
                    return s;
                }
                assert!(std::time::Instant::now() < end);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let p = json!({"advertiser_id":"100001","product_ids":["100001"]});
        jobs.action("start", &p, None).unwrap();
        let first = wait();
        assert_eq!(first["rows"][0]["status"], "skipped");
        assert_eq!(first["rows"][0]["product_outcome"], "product_unavailable");
        assert_eq!(jobs.action("cached", &p, None).unwrap()["cached_count"], 1);
        jobs.action(
            "retry",
            &json!({"job_id":first["job_id"],"product_ids":["100001"],"force_refresh":true}),
            None,
        )
        .unwrap();
        assert_eq!(wait()["rows"][0]["status"], "skipped");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while notices.load(std::sync::atomic::Ordering::SeqCst) != 2 {
            assert!(std::time::Instant::now() < end);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    #[test]
    fn optional_owner_and_product_outcome_evidence_are_preserved() {
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../../../migration/r15b/reader-cases.json"))
                .unwrap();
        for (name, outcome) in [
            ("accounts-one", None),
            ("accounts-unavailable", Some("product_unavailable")),
            ("accounts-no-match", Some("product_no_match")),
        ] {
            let temp = tempfile::tempdir().unwrap();
            std::fs::write(
                temp.path().join("verified.json"),
                br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000}}"#,
            )
            .unwrap();
            let c = cases.iter().find(|r| r["case"]["name"] == name).unwrap();
            let (factory, clock, _) = fixture(c["case"]["fixture"].clone());
            let reader = WebRoster {
                session: {
                    let s = Session::new(temp.path().to_owned(), factory, clock);
                    Arc::new(move || s.clone())
                },
                root: temp.path().to_owned(),
            };
            match (reader.observation(None, "100001", &|| false), outcome) {
                (Ok(r), None) => {
                    assert_eq!(r["account_id"], "100001");
                    assert_eq!(r["product_id"], "100001");
                    assert_eq!(r["source"], "web");
                }
                (Err(e), Some(code)) => {
                    assert_eq!(e.code, code);
                    assert_eq!(e.kind, "qianchuan");
                    assert_eq!(e.evidence["account_id"], "100001");
                    assert_eq!(e.evidence["product_id"], "100001");
                }
                other => panic!("{name}: {other:?}"),
            }
        }
    }
    #[test]
    fn cancelled_reader_keeps_internal_interruption_and_never_opens_a_page() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join("verified.json"),
            br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000}}"#,
        )
        .unwrap();
        let (factory, clock, host) = fixture(json!({}));
        let reader = WebRoster {
            session: {
                let s = Session::new(temp.path().to_owned(), factory, clock);
                Arc::new(move || s.clone())
            },
            root: temp.path().to_owned(),
        };
        let e = reader
            .observation(Some("100001"), "100001", &|| true)
            .unwrap_err();
        assert_eq!(e.code, "cancelled");
        assert_eq!(e.evidence["interrupted"], true);
        assert!(host.calls.lock().unwrap().is_empty());
    }
}
