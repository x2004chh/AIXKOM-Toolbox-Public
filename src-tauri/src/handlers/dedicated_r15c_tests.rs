//! Synthetic public-port fixtures; never open a production or 1.11 database.
use super::*;
use crate::handlers::{dedicated_legacy, dedicated_reads::StoreMemory};
use aixkom_store::*;
fn t(s: &str) -> SqlCell {
    SqlCell::Text(s.into())
}
fn v(c: &SqlCell) -> Value {
    match c {
        SqlCell::Null => Value::Null,
        SqlCell::Integer(i) => json!(i),
        SqlCell::Real(n) => json!(n),
        SqlCell::Text(s) => json!(s),
        SqlCell::Blob(b) => json!(b),
    }
}
fn seed(store: &Store, seed: &Value) {
    for (table, rows) in seed.as_object().unwrap() {
        for row in rows.as_array().unwrap() {
            if let Some(table) = BatchTable::ALL.iter().find(|t| t.name() == table) {
                store
                    .update_batch(&[BatchChange::Upsert(*table, row.as_object().unwrap())])
                    .unwrap();
            } else if table == "qc_existing_edits" {
                let s = |k: &str| t(row[k].as_str().unwrap());
                store
                    .batch_transaction(|tx| {
                        tx.insert_existing_edit(&ExistingEditRow {
                            ticket: s("ticket"),
                            advertiser: s("advertiser"),
                            product: s("product"),
                            target: s("target"),
                            request: s("request"),
                            proof: s("proof"),
                            stage: s("stage"),
                            message: s("message"),
                        })
                    })
                    .unwrap();
            } else if table == "qc_workbench_receipts" {
                let s = |k: &str| t(row[k].as_str().unwrap());
                store
                    .batch_transaction(|tx| {
                        tx.insert_receipt(&ReceiptInsert {
                            account: s("account"),
                            product: s("product"),
                            name: s("name"),
                            authors: s("authors"),
                            created: SqlCell::Real(row["created"].as_f64().unwrap()),
                            stage: s("stage"),
                            message: s("message"),
                        })
                    })
                    .unwrap();
            } else if table == "qc_roi" {
                store
                    .batch_transaction(|tx| {
                        tx.replace_api_roi(&RoiRow {
                            account: t(row["account"].as_str().unwrap()),
                            plan: t(row["plan"].as_str().unwrap()),
                            changed: SqlCell::Real(row["changed"].as_f64().unwrap()),
                            seen: SqlCell::Real(row["seen"].as_f64().unwrap()),
                        })
                    })
                    .unwrap();
            } else if table == "qc_workbench_roi" {
                store
                    .batch_transaction(|tx| {
                        tx.replace_manual_roi(&WorkbenchRoiRow {
                            plan: t(row["plan"].as_str().unwrap()),
                            changed: SqlCell::Real(row["changed"].as_f64().unwrap()),
                        })
                    })
                    .unwrap();
            } else {
                panic!("unsupported fixture table: {table}");
            }
        }
    }
}
fn cases() -> Vec<Value> {
    serde_json::from_str(include_str!("../../../migration/r15c/cases.json")).unwrap()
}
#[test]
fn original_legacy_ast_cases() {
    let mut count = 0;
    for c in cases().iter().filter(|c| c["kind"] == "legacy") {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        seed(&store, &c["seed"]);
        let path = root.path().join(dedicated_legacy::FILE);
        if let Some(sc) = c.get("sidecar") {
            std::fs::write(&path, serde_json::to_vec(sc).unwrap()).unwrap();
        }
        if let Some(raw) = c["raw"].as_array() {
            std::fs::write(
                &path,
                raw.iter()
                    .map(|v| v.as_u64().unwrap() as u8)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        }
        if let Some(n) = c["raw_repeat"].as_u64() {
            std::fs::write(&path, vec![b' '; n as usize]).unwrap();
        }
        if let Some(sc) = c.get("sidecar_padded") {
            let mut raw = serde_json::to_vec(sc).unwrap();
            raw.resize(c["padding_size"].as_u64().unwrap() as usize, b' ');
            std::fs::write(&path, raw).unwrap();
        }
        let before = std::fs::read(&path).ok();
        let actual = dedicated_legacy::legacy_roster(
            &store,
            &c["owner"],
            &c["products"],
            &c["handles"],
            c["at"].as_f64().unwrap(),
        )
        .unwrap();
        assert_eq!(actual, c["expected"], "{}", c["name"]);
        assert_eq!(before, std::fs::read(&path).ok());
        count += 1;
    }
    assert!(count >= 40);
}
#[test]
fn original_remember_ast_cases() {
    for c in cases().iter().filter(|c| c["kind"] == "remember") {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        seed(&store, &c["seed"]);
        for step in c["steps"].as_array().unwrap() {
            StoreMemory(store.clone())
                .remember_at(&step["lookup"], step["captured"].as_f64().unwrap(), 2e9)
                .unwrap();
        }
        let actual=store.read_snapshot(|db| {
            let mut relations=Vec::new();for target in ["demo002","other"] {if let Some(r)=db.relation_check(GroupKey{advertiser:"100001",product:"100002",target})? {relations.push(json!({"advertiser":v(&r.advertiser),"product":v(&r.product),"target":v(&r.target),"captured":v(&r.captured),"options":v(&r.options),"reason":v(&r.reason)}));}}
            let edit=db.existing_edit(Some("edit"))?.map(|r|json!({"ticket":v(&r.ticket),"advertiser":v(&r.advertiser),"product":v(&r.product),"target":v(&r.target),"request":v(&r.request),"proof":v(&r.proof),"stage":v(&r.stage),"message":v(&r.message)}));
            Ok(json!({"qc_existing_relation_checks":relations,"qc_existing_edits":edit.into_iter().collect::<Vec<_>>()}))
        }).unwrap();
        assert_eq!(actual, c["expected"], "{}", c["name"]);
    }
}
#[test]
fn original_live_compare_identity_repairs_and_product_children() {
    for c in cases().iter().filter(|c| c["kind"] == "live") {
        let actual = crate::handlers::dedicated_reads::live_compare(
            &c["products"],
            c["selected"].as_array().unwrap(),
            &c["snapshot"],
            &c["universe"],
        )
        .unwrap();
        assert_eq!(actual, c["expected"], "{}", c["name"]);
    }
}
#[test]
fn remember_rolls_back_entire_lookup_on_later_invalid_row() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let lookup = json!({"advertiser_id":"100001","items":[{"id":"100002","accounts":[{"id":"x","status":"missing"}]},{"accounts":[{"id":"y","status":"review"}]}]});
    assert!(
        StoreMemory(store.clone())
            .remember_at(&lookup, 10000., 10001.)
            .is_err()
    );
    assert!(
        store
            .read_snapshot(|db| db.relation_check(GroupKey {
                advertiser: "100001",
                product: "100002",
                target: "x"
            }))
            .unwrap()
            .is_none()
    );
}
struct FixedClock(f64);
impl Clock for FixedClock {
    fn wall(&self) -> f64 {
        self.0
    }
    fn mono(&self) -> f64 {
        0.
    }
    fn sleep(&self, _: f64) {}
}
fn tickets(store: Store, now: f64) -> StoreTickets {
    StoreTickets {
        store,
        clock: Arc::new(FixedClock(now)),
    }
}
fn fresh() -> Value {
    json!({"account_id":"100001","old":"1.00","action":"change","reason":"可修改"})
}
fn key() -> RoiKey<'static> {
    RoiKey {
        account: Some("100001"),
        plan: Some("100003"),
    }
}
#[test]
fn typed_claim_is_unique_under_barrier_and_repeat_does_not_claim() {
    let root = tempfile::tempdir().unwrap();
    let adapter = Arc::new(tickets(Store::open(root.path()).unwrap(), 10000.));
    let token = adapter
        .create_preview("100001", "100003", "1.00", "2.00")
        .unwrap();
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let results = std::thread::scope(|s| {
        let workers: Vec<_> = (0..2)
            .map(|_| {
                let b = barrier.clone();
                let a = adapter.clone();
                let t = token.clone();
                s.spawn(move || {
                    b.wait();
                    a.claim(&t, &fresh()).unwrap()
                })
            })
            .collect();
        barrier.wait();
        workers
            .into_iter()
            .map(|w| w.join().unwrap())
            .collect::<Vec<_>>()
    });
    let mut wins = 0;
    for r in results {
        match r {
            ClaimResult::Claimed(c) => {
                wins += 1;
                adapter.finish(c, "unknown", "pending").unwrap();
            }
            ClaimResult::Existing(_) => {}
            _ => panic!("unexpected skipped"),
        }
    }
    assert_eq!(wins, 1);
    assert!(matches!(
        adapter.claim(&token, &fresh()).unwrap(),
        ClaimResult::Existing(_)
    ));
    let later = tickets(adapter.store.clone(), 20000.);
    assert!(matches!(
        later.claim(&token, &fresh()).unwrap(),
        ClaimResult::Existing(_)
    ));
}
#[test]
fn roi_hour_boundaries_include_empty_history_zero_boundary() {
    for old in [0., 10000.] {
        for delta in [3599.999, 3600., 3600.001] {
            let root = tempfile::tempdir().unwrap();
            let store = Store::open(root.path()).unwrap();
            if old != 0. {
                store
                    .batch_transaction(|tx| {
                        tx.replace_manual_roi(&WorkbenchRoiRow {
                            plan: t("100003"),
                            changed: SqlCell::Real(old),
                        })
                    })
                    .unwrap();
            }
            let adapter = tickets(store, old + delta);
            let token = adapter
                .create_preview("100001", "100003", "1.00", "2.00")
                .unwrap();
            assert_eq!(
                matches!(
                    adapter.claim(&token, &fresh()).unwrap(),
                    ClaimResult::Claimed(_)
                ),
                delta >= 3600.
            );
        }
    }
}
#[test]
fn not_submitted_restores_old_values_while_api_rejection_zeros_recorded() {
    for old in [None, Some((100., 200.))] {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        if let Some((manual, api)) = old {
            store
                .batch_transaction(|tx| {
                    tx.replace_manual_roi(&WorkbenchRoiRow {
                        plan: t("100003"),
                        changed: SqlCell::Real(manual),
                    })?;
                    tx.replace_api_roi(&RoiRow {
                        account: t("100001"),
                        plan: t("100003"),
                        changed: SqlCell::Real(api),
                        seen: SqlCell::Real(1.),
                    })?;
                    Ok(())
                })
                .unwrap();
        }
        let adapter = tickets(store.clone(), 10000.);
        let token = adapter
            .create_preview("100001", "100003", "1.00", "2.00")
            .unwrap();
        let ClaimResult::Claimed(claim) = adapter.claim(&token, &fresh()).unwrap() else {
            panic!()
        };
        assert_eq!(
            store
                .batch_transaction(|tx| tx.claim_api_roi(key(), 10000., 1.))
                .unwrap(),
            0
        );
        adapter.finish(claim, "skipped", "not submitted").unwrap();
        let local = store.read_snapshot(|db| db.roi_local(key())).unwrap();
        assert_eq!(
            number(&local.manual.unwrap().changed).unwrap(),
            old.map_or(0., |v| v.0)
        );
        assert_eq!(
            number(&local.api.unwrap().changed).unwrap(),
            old.map_or(0., |v| v.1)
        );
        assert_eq!(
            store
                .batch_transaction(|tx| tx.claim_api_roi(key(), 11000., 1.))
                .unwrap(),
            1
        );
        let next = adapter
            .create_preview("100001", "100003", "1.00", "2.00")
            .unwrap();
        assert!(matches!(
            adapter.claim(&next, &fresh()).unwrap(),
            ClaimResult::Skipped(_)
        ));
        store
            .batch_transaction(|tx| tx.release_api_roi(key(), 11000.))
            .unwrap();
        let local = store.read_snapshot(|db| db.roi_local(key())).unwrap();
        assert_eq!(number(&local.api.unwrap().changed).unwrap(), 0.);
        assert_eq!(
            number(&local.manual.unwrap().changed).unwrap(),
            old.map_or(0., |v| v.0)
        );
    }
}
struct SyntheticPage<'a> {
    case: &'a Value,
    reads: std::cell::Cell<usize>,
    submissions: std::cell::RefCell<Vec<Value>>,
}
impl aixkom_dedicated_session::session::roi_workflow::RoiPage for SyntheticPage<'_> {
    fn read(&self, _: &str) -> aixkom_dedicated_session::session::Result<Value> {
        let snapshots = self.case["snapshots"].as_array().unwrap();
        let index = self.reads.get();
        self.reads.set(index + 1);
        Ok(snapshots[index.min(snapshots.len() - 1)].clone())
    }
    fn submit(
        &self,
        account: &str,
        plan: &str,
        old: &str,
        target: &str,
    ) -> std::result::Result<(), aixkom_dedicated_session::session::roi_reader::SubmissionError>
    {
        use aixkom_dedicated_session::session::roi_reader::SubmissionError;
        self.submissions
            .borrow_mut()
            .push(json!([account, plan, old, target]));
        match self.case["outcome"].as_str().unwrap() {
            "skipped" => Err(SubmissionError::NotSubmitted(err(
                "synthetic pre-submit failure",
            ))),
            "unknown" => Err(SubmissionError::Unknown),
            _ => Ok(()),
        }
    }
}
fn normalize(value: &mut Value, tokens: &[String]) {
    match value {
        Value::String(s) => {
            if !s.is_empty()
                && let Some(i) = tokens.iter().position(|t| t == s)
            {
                *s = format!("ticket{i}");
            }
        }
        Value::Array(a) => {
            for v in a {
                normalize(v, tokens)
            }
        }
        Value::Object(o) => {
            for v in o.values_mut() {
                normalize(v, tokens)
            }
        }
        _ => {}
    }
}
#[test]
fn original_roi_workflow_ast_full_replies_tables_and_submission_counts() {
    for c in cases().iter().filter(|c| c["kind"] == "roi") {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        seed(&store, &c["seed"]);
        let adapter = tickets(store.clone(), 2e9);
        let page = SyntheticPage {
            case: c,
            reads: std::cell::Cell::new(0),
            submissions: std::cell::RefCell::new(vec![]),
        };
        let clock = FixedClock(2e9);
        let roi = WorkbenchRoi {
            tickets: &adapter,
            page: &page,
            clock: &clock,
            diagnostic: roi_diagnostic,
        };
        let mut tokens = Vec::new();
        let mut replies = Vec::new();
        for step in c["steps"].as_array().unwrap() {
            let payload = step.get("payload").cloned().unwrap_or_else(
                || json!({"preview_id":tokens[step["token"].as_u64().unwrap() as usize]}),
            );
            let result = if step["action"] == "preview" {
                roi.preview(&payload)
            } else {
                roi.apply(&payload)
            };
            replies.push(match result {
                Ok(v) => {
                    if step["action"] == "preview" {
                        tokens.push(v["preview_id"].as_str().unwrap().to_owned());
                    }
                    json!({"ok":true,"data":v})
                }
                Err(e) => json!({"ok":false,"error":e.message}),
            });
        }
        let tables=store.read_snapshot(|db| {
            let manual=db.manual_roi(Some("100003"))?.map(|r|json!({"plan":v(&r.plan),"changed":v(&r.changed)})).into_iter().collect::<Vec<_>>();
            let api=["100001","100004"].into_iter().map(|account|db.api_roi(RoiKey{account:Some(account),plan:Some("100003")})).collect::<aixkom_store::Result<Vec<_>>>()?.into_iter().flatten().map(|r|json!({"account":v(&r.account),"plan":v(&r.plan),"changed":v(&r.changed),"seen":v(&r.seen)})).collect::<Vec<_>>();
            let tickets=tokens.iter().filter(|s|!s.is_empty()).map(|token|db.roi_ticket(Some(token))).collect::<aixkom_store::Result<Vec<_>>>()?.into_iter().flatten().map(|r|json!({"ticket":v(&r.ticket),"account":v(&r.account),"plan":v(&r.plan),"before_value":v(&r.before_value),"target":v(&r.target),"state":v(&r.state),"message":v(&r.message)})).collect::<Vec<_>>();
            Ok(json!({"qc_workbench_roi":manual,"qc_roi":api,"qc_workbench_roi_tickets":tickets}))
        }).unwrap();
        let mut actual = json!({"replies":replies,"tables":tables,"submissions":*page.submissions.borrow(),"reads":page.reads.get()});
        normalize(&mut actual, &tokens);
        assert_eq!(actual, c["expected"], "{}", c["name"]);
    }
}
#[test]
fn finish_cas_does_not_overwrite_a_newer_manual_or_recorded_lock() {
    for manual_changed in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let a = tickets(store.clone(), 10000.);
        let token = a
            .create_preview("100001", "100003", "1.00", "2.00")
            .unwrap();
        let ClaimResult::Claimed(claim) = a.claim(&token, &fresh()).unwrap() else {
            panic!()
        };
        store
            .batch_transaction(|tx| {
                if manual_changed {
                    tx.replace_manual_roi(&WorkbenchRoiRow {
                        plan: t("100003"),
                        changed: SqlCell::Real(11000.),
                    })?;
                } else {
                    tx.replace_api_roi(&RoiRow {
                        account: t("100001"),
                        plan: t("100003"),
                        changed: SqlCell::Real(11000.),
                        seen: SqlCell::Real(3.),
                    })?;
                }
                Ok(())
            })
            .unwrap();
        a.finish(claim, "skipped", "not submitted").unwrap();
        let local = store.read_snapshot(|db| db.roi_local(key())).unwrap();
        assert_eq!(
            number(&local.manual.unwrap().changed).unwrap(),
            if manual_changed { 11000. } else { 0. }
        );
        let api = local.api.unwrap();
        assert_eq!(
            number(&api.changed).unwrap(),
            if manual_changed { 0. } else { 11000. }
        );
        assert_eq!(
            number(&api.seen).unwrap(),
            if manual_changed { 1. } else { 3. }
        );
        assert_eq!(a.ticket(&json!(token)).unwrap().state, "skipped");
    }
}
#[test]
fn different_web_tickets_share_plan_manual_lock_and_api_observe_inherits_it() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let a = tickets(store.clone(), 10000.);
    let first = a
        .create_preview("100001", "100003", "1.00", "2.00")
        .unwrap();
    let second = a
        .create_preview("100004", "100003", "1.00", "2.00")
        .unwrap();
    let ClaimResult::Claimed(claim) = a.claim(&first, &fresh()).unwrap() else {
        panic!()
    };
    let mut f = fresh();
    f["account_id"] = json!("100004");
    assert!(matches!(
        a.claim(&second, &f).unwrap(),
        ClaimResult::Skipped(_)
    ));
    // Original _observe_roi folds manual.changed into the account's qc_roi row.
    store
        .batch_transaction(|tx| {
            let manual = tx.read().manual_roi(Some("100003"))?.unwrap();
            tx.replace_api_roi(&RoiRow {
                account: t("100004"),
                plan: t("100003"),
                changed: manual.changed,
                seen: SqlCell::Real(1.),
            })?;
            assert_eq!(
                tx.claim_api_roi(
                    RoiKey {
                        account: Some("100004"),
                        plan: Some("100003")
                    },
                    10000.,
                    1.
                )?,
                0
            );
            Ok(())
        })
        .unwrap();
    a.finish(claim, "unknown", "pending").unwrap();
}
#[test]
fn original_concurrent_apply_barrier_has_one_submission_and_one_unknown_receipt() {
    use std::sync::{Barrier, Condvar, Mutex};
    struct Page {
        barrier: Barrier,
        returned: (Mutex<bool>, Condvar),
        calls: Mutex<Vec<Value>>,
    }
    impl aixkom_dedicated_session::session::roi_workflow::RoiPage for Page {
        fn read(&self, _: &str) -> aixkom_dedicated_session::session::Result<Value> {
            self.barrier.wait();
            Ok(
                json!({"account_id":"100001","plan_id":"100003","current_roi":"1.00","captured_at":2000000000.0,"entries":[],"complete":true,"all_operations":true,"start":1999996400.0,"end":2000000000.0,"editable":true}),
            )
        }
        fn submit(
            &self,
            account: &str,
            plan: &str,
            old: &str,
            target: &str,
        ) -> std::result::Result<(), aixkom_dedicated_session::session::roi_reader::SubmissionError>
        {
            self.calls
                .lock()
                .unwrap()
                .push(json!([account, plan, old, target]));
            let (done, timeout) = self
                .returned
                .1
                .wait_timeout_while(
                    self.returned.0.lock().unwrap(),
                    std::time::Duration::from_secs(10),
                    |done| !*done,
                )
                .unwrap();
            assert!(*done && !timeout.timed_out());
            Ok(())
        }
    }
    let root = tempfile::tempdir().unwrap();
    let adapter = tickets(Store::open(root.path()).unwrap(), 2e9);
    let token = adapter
        .create_preview("100001", "100003", "1.00", "2.00")
        .unwrap();
    let page = Page {
        barrier: Barrier::new(2),
        returned: (Mutex::new(false), Condvar::new()),
        calls: Mutex::new(vec![]),
    };
    let clock = FixedClock(2e9);
    let roi = WorkbenchRoi {
        tickets: &adapter,
        page: &page,
        clock: &clock,
        diagnostic: roi_diagnostic,
    };
    let mut replies = std::thread::scope(|s| {
        let workers: Vec<_> = (0..2)
            .map(|_| {
                s.spawn(|| {
                    let reply = roi.apply(&json!({"preview_id":token})).unwrap();
                    if reply["rows"][0]["status"] == "unknown" {
                        *page.returned.0.lock().unwrap() = true;
                        page.returned.1.notify_all();
                    }
                    reply
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|w| w.join().unwrap())
            .collect::<Vec<_>>()
    });
    replies.sort_by_key(|r| r["rows"][0]["status"].as_str().unwrap().to_owned());
    let actual = json!({"replies":replies,"submissions":*page.calls.lock().unwrap()});
    let expected: Value =
        serde_json::from_str(include_str!("../../../migration/r15c/race-expected.json")).unwrap();
    assert_eq!(actual, expected);
}
#[test]
fn truthy_non_string_expected_account_is_not_submitted_even_if_stringified_id_matches() {
    use aixkom_dedicated_session::session::{
        Session, roi_reader::SubmissionError, roi_workflow::RoiPage,
    };
    let root = tempfile::tempdir().unwrap();
    for expected in [
        json!(100001),
        json!(true),
        json!(["100001"]),
        json!({"id":"100001"}),
    ] {
        let session = Session::new(
            root.path().to_owned(),
            Arc::new(|_, _| panic!("pre-submit mismatch must not open a page")),
            Arc::new(FixedClock(2e9)),
        );
        let page = ExpectedPage {
            page: DedicatedRoi {
                session,
                expected: Some("100001".into()),
            },
            expected,
        };
        assert!(matches!(
            page.submit("100001", "100003", "1.00", "2.00"),
            Err(SubmissionError::NotSubmitted(_))
        ));
    }
}
