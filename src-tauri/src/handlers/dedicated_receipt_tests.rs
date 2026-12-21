use super::*;
use aixkom_dedicated_session::session::receipt_view;
use aixkom_store::{BatchChange, BatchTable, ReceiptInsert};
fn seed(store: &Store, c: &Value) {
    store
        .batch_transaction(|tx| {
            if let Some(rows) = c["api"].as_array() {
                for r in rows {
                    let t = |k: &str| {
                        r[k].as_str()
                            .map(|s| SqlCell::Text(s.into()))
                            .unwrap_or(SqlCell::Null)
                    };
                    tx.insert_api_creation(&aixkom_store::CreationRow {
                        account: t("account"),
                        product: t("product"),
                        name: t("name"),
                        plan: t("plan"),
                        stage: t("stage"),
                        pause: SqlCell::Integer(0),
                    })?;
                }
            }
            for row in c["receipts"].as_array().unwrap_or(&vec![]) {
                let t = |k: &str| SqlCell::Text(text(&row[k]).into());
                tx.insert_receipt(&ReceiptInsert {
                    account: t("account"),
                    product: t("product"),
                    name: t("name"),
                    authors: SqlCell::Text(aixkom_qianchuan_library::dumps(&row["authors"])),
                    created: SqlCell::Real(row["created"].as_f64().unwrap_or(2e9)),
                    stage: SqlCell::Text("waiting".into()),
                    message: t("message"),
                })?;
                tx.update_receipt(
                    text(&row["name"]),
                    row["plan"].as_str(),
                    row["stage"].as_str().unwrap_or("waiting"),
                    text(&row["message"]),
                )?;
            }
            if let Some(rows) = c["tables"].as_object() {
                for table in BatchTable::ALL {
                    for row in rows
                        .get(table.name())
                        .and_then(Value::as_array)
                        .unwrap_or(&vec![])
                    {
                        tx.apply(&[BatchChange::Upsert(*table, row.as_object().unwrap())])?;
                    }
                }
            }
            if let Some(rows) = c["preflights"].as_array() {
                for r in rows {
                    tx.insert_preflight(r["tracking"].as_str(), &r["proof"].to_string())?;
                }
            }
            Ok(())
        })
        .unwrap();
}
struct Page<'a> {
    store: &'a Store,
    observed: Value,
    after: Value,
    calls: Vec<Value>,
    failure: Option<String>,
    claim_seen: bool,
}
impl ReceiptPage for Page<'_> {
    fn account(&self) -> &str {
        "100001"
    }
    fn locate(&mut self, rec: &Value) -> Result<Value> {
        self.calls.push(json!(["locate", rec]));
        if self.observed.get("error").is_some() {
            return Err(err(text(&self.observed["error"])));
        }
        Ok(self.observed.clone())
    }
    fn pause(&mut self, rec: &Value, plan: &str, confirmed: bool) -> Result<()> {
        let rows = self
            .store
            .read_snapshot(|r| r.pending_receipts("100001"))
            .unwrap();
        assert!(
            rows.iter()
                .any(|r| cell(&r.stage) == "pause_requested" && cell(&r.plan) == plan)
        );
        self.claim_seen = true;
        self.calls.push(json!(["pause", rec, plan, confirmed]));
        if let Some(e) = &self.failure {
            return Err(err(e));
        }
        self.observed = self.after.clone();
        Ok(())
    }
}
fn snapshot(store: &Store) -> Value {
    let names = store.read_snapshot(|r| r.receipt_status()).unwrap();
    let mut receipts = vec![];
    // In fixtures display names differ from keys; read raw rows through both known pending accounts.
    for account in ["100001", "100003"] {
        let rows = store
            .read_snapshot(|r| r.pending_receipts(account))
            .unwrap();
        for r in rows {
            receipts.push(json!({"account":cell(&r.account),"product":cell(&r.product),"name":cell(&r.name),"authors":cell(&r.authors),"created":cell(&r.created),"plan":cell(&r.plan),"stage":cell(&r.stage),"message":cell(&r.message)}));
        }
    }
    // paused rows are no longer pending; a finite fixture key inventory uses closed lookups.
    for name in ["track", "other", "loose", "fresh"] {
        if let Some(r) = store.read_snapshot(|r| r.receipt_by_name(name)).unwrap()
            && cell(&r.stage) == "paused"
        {
            receipts.push(json!({"account":cell(&r.account),"product":cell(&r.product),"name":cell(&r.name),"authors":cell(&r.authors),"created":cell(&r.created),"plan":cell(&r.plan),"stage":cell(&r.stage),"message":cell(&r.message)}));
        }
    }
    receipts.sort_by_key(|r| r["name"].to_string());
    let mut tables = serde_json::Map::new();
    store
        .read_snapshot(|r| {
            for t in BatchTable::ALL {
                let values = r
                    .batch_keys(*t)?
                    .into_iter()
                    .map(|key| r.batch_row(*t, &key))
                    .collect::<aixkom_store::Result<Vec<_>>>()?;
                tables.insert(t.name().into(), json!(values));
            }
            Ok(())
        })
        .unwrap();
    let _ = names;
    json!({"receipts":receipts,"tables":tables})
}
fn run_case(c: &Value) -> Value {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(temp.path()).unwrap();
    seed(&store, c);
    let service = Receipts { store: &store };
    let mut calls = vec![];
    let result: Result<Value> = match text(&c["kind"]) {
        "cross" => {
            let rows = store
                .read_snapshot(|r| r.api_creation_evidence("100001", "100002"))
                .unwrap();
            let api:Vec<_>=rows.iter().map(|r|json!({"plan":cell(&r.plan),"stage":cell(&r.stage),"handles":cell(&r.handles)})).collect();
            let web = store
                .read_snapshot(|r| r.workbench_creation_evidence("100001", "100002", None))
                .unwrap();
            assert!(web.items.is_empty());
            let mut conflicts = BTreeSet::new();
            for raw in web.loose_authors {
                let ids: Value = serde_json::from_str(text(&cell(&raw))).unwrap();
                for h in qianchuan_domain::overlap(
                    &qianchuan_domain::handles(&json!(["sample_a"])),
                    &ids,
                )
                .unwrap()
                .as_array()
                .unwrap()
                {
                    conflicts.insert(text(h).to_owned());
                }
            }
            Ok(
                json!({"api":qianchuan_domain::api_claims::conflicts(&api,&json!(["sample_a"]),None).unwrap(),"web":conflicts}),
            )
        }
        "record" => record(
            &store,
            &c["payload"],
            &c["verified"],
            c["now"].as_f64().unwrap_or(2e9),
        )
        .map(Value::Bool),
        "record_borrowed" => store
            .batch_transaction(|tx| record_in(tx, &c["payload"], &c["verified"], 2e9, false))
            .map(Value::Bool)
            .map_err(err),
        "status" => service.status(),
        "new_named" => receipt_view::new_named_row(
            &c["rec"],
            text(&c["plan"]),
            c["words"].as_array().unwrap(),
            c["now"].as_f64().unwrap(),
        )
        .map(Value::Bool),
        "preflight" => {
            let ids = c["current"]
                .as_array()
                .map(|a| a.iter().map(|v| text(v).into()).collect());
            receipt_view::preflight_matches(
                &c["rec"],
                c["now"].as_f64().unwrap(),
                c["candidate"].as_str(),
                ids.as_ref(),
            )
            .map(Value::Bool)
        }
        _ => {
            let mut page = Page {
                store: &store,
                observed: c["observed"].clone(),
                after: c["after"].clone(),
                calls: vec![],
                failure: c["pause_error"].as_str().map(str::to_owned),
                claim_seen: false,
            };
            let confirmed = c.get("confirmed").filter(|v| !v.is_null());
            let r = service.reconcile(&mut page, confirmed, c["only_name"].as_str());
            calls = page.calls;
            r
        }
    };
    json!({"result":match result{Ok(v)=>json!({"ok":true,"data":v}),Err(e)=>json!({"ok":false,"error":e.message})},"snapshot":snapshot(&store),"calls":calls})
}
#[test]
#[ignore = "offline differential probe; invoked explicitly by migration/r17/a/compare.py"]
fn r17a_original_function_probe() {
    let Some(path) = std::env::var_os("R17A_CASES") else {
        return;
    };
    let input: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let values: Vec<_> = input.as_array().unwrap().iter().map(run_case).collect();
    std::fs::write(
        std::path::Path::new(&path).with_extension("rust.json"),
        serde_json::to_vec_pretty(&values).unwrap(),
    )
    .unwrap();
}

#[test]
#[ignore = "seed an isolated offline bridge fixture through public Store ports"]
fn r17a_seed_bridge() {
    let root = std::path::PathBuf::from(std::env::var_os("R17A_SEED_ROOT").unwrap());
    let value: Value =
        serde_json::from_slice(&std::fs::read(root.join("bridge-seed.json")).unwrap()).unwrap();
    let store = Store::open(&root.join("qianchuan")).unwrap();
    seed(&store, &value);
}
#[test]
fn policy_denies_all_writes_without_opening_store_or_page() {
    let temp = tempfile::tempdir().unwrap();
    let state = super::super::tests::isolated_state(temp.path());
    let ctx = Context {
        state: &state,
        window: None,
    };
    let before = std::fs::read_dir(&state.info.data_root).unwrap().count();
    let result = serde_json::to_value(handle(
        &ctx,
        &[
            json!("confirm_pause"),
            json!({"allow":true,"write_policy":true}),
        ],
    ))
    .unwrap();
    assert_eq!(result["error"], "当前版本未开启千川写入操作。");
    assert_eq!(result["diagnostic"]["write_state"], "none");
    assert!(!state.info.data_root.join("qianchuan").exists());
    assert_eq!(
        before,
        std::fs::read_dir(&state.info.data_root).unwrap().count()
    );
    assert!(
        super::super::qianchuan_write_policy::WritePolicy::offline_allowed()
            .require()
            .is_ok()
    );
}
#[test]
fn paused_is_terminal_and_lost_pause_cannot_repeat_after_reopen() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(temp.path()).unwrap();
    let c = json!({"receipts":[{"account":"100001","product":"100002","name":"track","authors":["sample_a"],"plan":"200001","stage":"needs_confirmation","message":""}]});
    seed(&store, &c);
    let mut page = Page {
        store: &store,
        observed: json!({"id":"200001","state":"active","control":true,"same_roster":true,"words":[]}),
        after: Value::Null,
        calls: vec![],
        failure: Some("lost pause".into()),
        claim_seen: false,
    };
    let confirmed = json!({"account_id":"100001","plan_id":"200001","plan_name":"track"});
    Receipts { store: &store }
        .reconcile(&mut page, Some(&confirmed), None)
        .unwrap();
    assert!(page.claim_seen);
    drop(page);
    drop(store);
    let store = Store::open(temp.path()).unwrap();
    let mut page = Page {
        store: &store,
        observed: json!({"id":"200001","state":"active"}),
        after: Value::Null,
        calls: vec![],
        failure: None,
        claim_seen: false,
    };
    Receipts { store: &store }
        .reconcile(&mut page, None, None)
        .unwrap();
    assert!(!page.claim_seen);
    assert_eq!(
        store
            .read_snapshot(|r| r.receipt_by_name("track"))
            .unwrap()
            .unwrap()
            .stage,
        SqlCell::Text("pause_requested".into())
    );
    store
        .batch_transaction(|t| {
            t.update_receipt("track", Some("200001"), "paused", "")?;
            t.update_receipt("track", Some("200001"), "review", "must not change")?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        store
            .read_snapshot(|r| r.receipt_by_name("track"))
            .unwrap()
            .unwrap()
            .stage,
        SqlCell::Text("paused".into())
    );
}

#[test]
fn recording_in_a_borrowed_transaction_rolls_back_all_rows_on_failure() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(temp.path()).unwrap();
    let c: Value =
        serde_json::from_str(include_str!("../../../migration/r17/a/cases.json")).unwrap();
    let c = c
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "record-valid")
        .unwrap();
    let result: aixkom_store::Result<()> = store.batch_transaction(|tx| {
        assert!(record_in(tx, &c["payload"], &c["verified"], 2e9, false)?);
        Err(aixkom_store::Error::Invalid(
            "synthetic transaction failure",
        ))
    });
    assert!(result.is_err());
    assert_eq!(
        Receipts { store: &store }.status().unwrap(),
        json!({"rows":[]})
    );
    assert!(
        store
            .read_snapshot(|r| r.batch_keys(BatchTable::PlanName))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn concurrent_pause_reservation_allows_only_one_platform_call() {
    use std::sync::{
        Arc, Barrier,
        atomic::{AtomicUsize, Ordering},
    };
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(temp.path()).unwrap();
    seed(
        &store,
        &json!({"receipts":[{"account":"100001","product":"100002","name":"track","authors":["sample_a"],"plan":"200001","stage":"needs_confirmation","message":""}]}),
    );
    let barrier = Arc::new(Barrier::new(2));
    let count = Arc::new(AtomicUsize::new(0));
    struct Race {
        barrier: Arc<Barrier>,
        count: Arc<AtomicUsize>,
        first: bool,
    }
    impl ReceiptPage for Race {
        fn account(&self) -> &str {
            "100001"
        }
        fn locate(&mut self, _: &Value) -> Result<Value> {
            if self.first {
                self.first = false;
                self.barrier.wait();
            }
            Ok(json!({"id":"200001","state":"active","control":true,"same_roster":true,"words":[]}))
        }
        fn pause(&mut self, _: &Value, _: &str, _: bool) -> Result<()> {
            self.count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }
    std::thread::scope(|scope| {
        for _ in 0..2 {
            let root = temp.path();
            let barrier = barrier.clone();
            let count = count.clone();
            scope.spawn(move || {
                let store = Store::open(root).unwrap();
                let mut page = Race {
                    barrier,
                    count,
                    first: true,
                };
                Receipts { store: &store }
                    .reconcile(
                        &mut page,
                        Some(
                            &json!({"account_id":"100001","plan_id":"200001","plan_name":"track"}),
                        ),
                        None,
                    )
                    .unwrap();
            });
        }
    });
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[test]
fn original_receipt_workflow_and_api_cross_scenarios() {
    let cases: Value =
        serde_json::from_str(include_str!("../../../migration/r17/a/cases.json")).unwrap();
    let report: Value =
        serde_json::from_str(include_str!("../../../migration/r17/a/results.json")).unwrap();
    for (case, expected) in cases
        .as_array()
        .unwrap()
        .iter()
        .zip(report["cases"].as_array().unwrap())
    {
        let mut actual = run_case(case);
        let mut expected = expected["expected"].clone();
        for value in [&mut actual, &mut expected] {
            for (_, rows) in value["snapshot"]["tables"].as_object_mut().unwrap() {
                rows.as_array_mut().unwrap().sort_by_key(|r| {
                    r.get("tracking")
                        .map(Value::to_string)
                        .unwrap_or_else(|| r.to_string())
                });
            }
        }
        assert_eq!(actual, expected, "{}", case["name"]);
    }
}

#[test]
#[cfg(feature = "test-doubles")]
fn denied_policy_still_allows_status_and_observational_reconcile() {
    let temp = tempfile::tempdir().unwrap();
    let state = super::super::tests::isolated_state(temp.path());
    let store = Store::open(&state.info.data_root.join("qianchuan")).unwrap();
    seed(
        &store,
        &json!({"receipts":[{"account":"100001","product":"100002","name":"track","authors":["sample_a"],"plan":"200001","stage":"needs_confirmation","message":""}]}),
    );
    let pages: Value =
        serde_json::from_str(include_str!("../../../migration/r17/a/page-cases.json")).unwrap();
    std::fs::write(
        state.info.data_root.join("r15a-session-fixture.json"),
        pages[0]["case"]["fixture"].to_string(),
    )
    .unwrap();
    let profile = state.info.data_root.join("千川专用会话");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(
        profile.join("verified.json"),
        br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000}}"#,
    )
    .unwrap();
    let ctx = Context {
        state: &state,
        window: None,
    };
    for action in ["status", "reconcile"] {
        let result = serde_json::to_value(handle(
            &ctx,
            &[json!(action), json!({"advertiser_id":"100001"})],
        ))
        .unwrap();
        assert_eq!(result["ok"], true, "{result}");
        assert_eq!(result["data"]["rows"][0]["status"], "needs_confirmation");
    }
    assert_eq!(
        store
            .read_snapshot(|r| r.receipt_by_name("track"))
            .unwrap()
            .unwrap()
            .stage,
        SqlCell::Text("needs_confirmation".into())
    );
}

#[test]
#[cfg(not(feature = "test-doubles"))]
fn default_test_reconcile_blocks_before_native_host_construction() {
    let temp = tempfile::tempdir().unwrap();
    let state = super::super::tests::isolated_state(temp.path());
    let store = Store::open(&state.info.data_root.join("qianchuan")).unwrap();
    seed(
        &store,
        &json!({"receipts":[{"account":"100001","product":"100002","name":"track","authors":["sample_a"],"plan":"200001","stage":"needs_confirmation","message":""}]}),
    );
    let profile = state.info.data_root.join("千川专用会话");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(
        profile.join("verified.json"),
        br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000}}"#,
    )
    .unwrap();
    let ctx = Context {
        state: &state,
        window: None,
    };
    let reply = serde_json::to_value(handle(
        &ctx,
        &[json!("reconcile"), json!({"advertiser_id":"100001"})],
    ))
    .unwrap();
    assert_eq!(reply["error"], "测试构建禁止启动原生专用会话。");
    assert_eq!(reply["diagnostic"]["write_state"], "none");
    assert!(!profile.join("session.lock").exists());
    assert!(!profile.join("webview").exists());
}
