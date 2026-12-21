use super::*;
#[cfg(all(test, feature = "test-doubles"))]
mod desktop_failure_tests {
    use super::*;
    #[test]
    fn r17d_desktop_failure_probe() {
        use aixkom_dedicated_session::session::Session;
        let path = std::env::var_os("R17D_DESKTOP_CASES").map(std::path::PathBuf::from);
        let cases: Value = if let Some(p) = &path {
            serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
        } else {
            serde_json::from_str(include_str!("../../../migration/r17/d/desktop-cases.json"))
                .unwrap()
        };
        let mut results = vec![];
        for (index, c) in array(&cases).iter().enumerate() {
            let root = tempfile::tempdir().unwrap();
            let mut state = super::super::super::tests::isolated_state(root.path());
            state.registry.qianchuan_write_policy =
                super::super::super::qianchuan_write_policy::WritePolicy::offline_allowed();
            let store = Store::open(&state.info.data_root.join("qianchuan")).unwrap();
            seed_batch(&store, &c["seed"]);
            let calls = Arc::new(Mutex::new(vec![]));
            let recorded = calls.clone();
            let backend = store.clone();
            let corrupt = c["factory_error"] == true;
            let (_, clock, _) = aixkom_dedicated_session::test_doubles::fixture(json!({}));
            let factory: aixkom_dedicated_session::session::Factory = Arc::new(move |_, _| {
                assert!(corrupt, "no factory before entry validation");
                recorded.lock().unwrap().push(json!("factory"));
                backend
                    .batch_transaction(|tx| {
                        tx.replace_preference(Some("workbench_archive:100001"), Some("seed"), "{")
                    })
                    .unwrap();
                Err(err("合成工厂中断。"))
            });
            state.registry.dedicated.install_fixture(Session::new(
                state.info.data_root.join("千川专用会话"),
                factory,
                clock,
            ));
            let _ = state
                .registry
                .notice
                .set(crate::notice::sink(state.info.data_root.clone()));
            let ctx = Context {
                state: &state,
                window: None,
            };
            let reply =
                serde_json::to_value(handle(&ctx, &[c["action"].clone(), c["payload"].clone()]))
                    .unwrap();
            let status = serde_json::to_value(handle(
                &ctx,
                &[
                    json!("status"),
                    json!({"batch_id":"seed","advertiser_id":"100001"}),
                ],
            ))
            .unwrap();
            assert_eq!(reply["code"], "invalid_args");
            if reply.get("data").is_some() {
                assert_eq!(reply["data"], status["data"]);
            }
            assert!(
                std::fs::read_to_string(state.info.data_root.join("r15a-notices.jsonl"))
                    .unwrap_or_default()
                    .is_empty()
            );
            if let Some(folder) = std::env::var_os("R17D_DESKTOP_EXPORT") {
                let target = std::path::PathBuf::from(folder).join(index.to_string());
                std::fs::create_dir_all(&target).unwrap();
                for entry in std::fs::read_dir(state.info.data_root.join("qianchuan")).unwrap() {
                    let entry = entry.unwrap();
                    if entry.file_type().unwrap().is_file() {
                        std::fs::copy(entry.path(), target.join(entry.file_name())).unwrap();
                    }
                }
            }
            results.push(json!({"reply":reply,"status":status,"calls":*calls.lock().unwrap(),"notifications":[]}));
        }
        if let Some(path) = path {
            std::fs::write(
                path.with_extension("rust.json"),
                serde_json::to_vec_pretty(&results).unwrap(),
            )
            .unwrap();
        }
        assert_eq!(results.len(), 4);
    }
}
#[test]
fn r17d_original_plan_probe() {
    let path = std::env::var_os("R17D_PLAN_CASES").map(std::path::PathBuf::from);
    let cases: Value = if let Some(p) = &path {
        serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
    } else {
        serde_json::from_str(include_str!("../../../migration/r17/d/plan-cases.json")).unwrap()
    };
    let expected: Value =
        serde_json::from_str(include_str!("../../../migration/r17/d/plan-original.json")).unwrap();
    let mut results = vec![];
    for c in array(&cases) {
        let products = strings(&c["products"]);
        let handles = strings(&c["handles"]);
        let scope = PlanScope {
            owner: text(&c["owner"]),
            products: &products,
            handles: &handles,
            separate: truth(&c["separate"]),
            final_pass: truth(&c["final"]),
            universe: &c["universe"],
        };
        let read = match text(&c["error"]) {
            "ordinary" => Err(err("合成读取失败。")),
            "session" => Err(Error::new(
                "合成账户失效。",
                "account_mismatch",
                "qianchuan",
            )),
            kind @ ("unavailable" | "unverified" | "incomplete" | "incomplete-other-owner") => {
                let message = match kind {
                    "unavailable" => "合成筛选不可用。",
                    "unverified" => "合成范围未核实。",
                    _ => "计划视图未确认商品 100002 的搜索结果。合成未读完。",
                };
                let mut e = err(message);
                e.evidence = Box::new(
                    json!({"filter_failure":if kind.starts_with("incomplete"){"incomplete"}else{kind},"account_id":if kind=="incomplete-other-owner"{"100003"}else{"100001"},"product_id":"100002"}),
                );
                Err(e)
            }
            _ => Ok(c["snapshot"].clone()),
        };
        let result = plan_decisions(&scope, read, 2e9);
        let reply = match result {
            Ok(v) => json!({"ok":true,"data":v}),
            Err(e) => {
                json!({"ok":false,"error":e.message,"code":e.code,"kind":e.kind,"retryable":retryable(&e),"item_read":e.evidence["filter_failure"]=="incomplete"})
            }
        };
        results.push(json!({"name":c["name"],"reply":reply}));
    }
    if let Some(path) = path {
        std::fs::write(
            path.with_extension("rust.json"),
            serde_json::to_vec_pretty(&results).unwrap(),
        )
        .unwrap();
    } else {
        for (a, e) in results.iter().zip(array(&expected)) {
            assert_eq!(a, e, "{}", a["name"]);
        }
    }
    assert_eq!(results.len(), array(&expected).len());
}
#[test]
fn r17d_original_rules_probe() {
    let path = std::env::var_os("R17D_RULES_CASES").map(std::path::PathBuf::from);
    let cases: Value = if let Some(p) = &path {
        serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
    } else {
        serde_json::from_str(include_str!("../../../migration/r17/d/rules-cases.json")).unwrap()
    };
    let expected: Value =
        serde_json::from_str(include_str!("../../../migration/r17/d/rules-original.json")).unwrap();
    let mut results = vec![];
    for c in array(&cases) {
        let v = &c["value"];
        let result: Result<Value> = match text(&c["kind"]) {
            "guidance" => Ok(guidance::row_guidance(v, None, &c["state"])),
            "uuid" => Ok(json!(regroup_uuid(text(v)))),
            "roster" => {
                let (yes, reason) =
                    selected_roster(v, "100001", "100002", &strings(&c["handles"]), 2e9);
                Ok(json!([yes, reason]))
            }
            "requested" => requested(array(v), &c["products"], &c["items"]).map(|r| json!(r)),
            "remaining" => Ok(json!(remaining(array(v), truth(&c["include"])))),
            "wait" => with_wait_progress(v.clone(), 2e9),
            other => panic!("invalid rule {other}"),
        };
        let reply = match result {
            Ok(v) => json!({"ok":true,"data":v}),
            Err(e) => json!({"ok":false,"error":e.message}),
        };
        results.push(json!({"name":c["name"],"reply":reply}));
    }
    if let Some(path) = path {
        std::fs::write(
            path.with_extension("rust.json"),
            serde_json::to_vec_pretty(&results).unwrap(),
        )
        .unwrap();
    } else {
        for (a, e) in results.iter().zip(array(&expected)) {
            assert_eq!(a, e, "{}", a["name"]);
        }
    }
    assert_eq!(results.len(), array(&expected).len());
}

#[test]
fn r17d_original_notification_probe() {
    let source = std::env::var_os("R17D_NOTICE_CASES").map(std::path::PathBuf::from);
    let cases: Value = if let Some(path) = &source {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    } else {
        serde_json::from_str(include_str!("../../../migration/r17/d/notice-cases.json")).unwrap()
    };
    let output:Vec<_>=array(&cases).iter().map(|c|{
        let before=&c["before"];let result=if truth(&before["archived"]){before}else{&c["result"]};
        let notices:Vec<_>=notification(before,result,text(&c["action"])).into_iter().map(|(title,message)|json!([title,message])).collect();
        json!({"name":c["name"],"reply":serde_json::to_value(BridgeReply::success(with_wait_progress(result.clone(),2e9).unwrap())).unwrap(),"notifications":notices})
    }).collect();
    if let Some(path) = source {
        std::fs::write(
            path.with_extension("rust.json"),
            serde_json::to_vec_pretty(&output).unwrap(),
        )
        .unwrap();
    } else {
        let expected: Vec<Value> = serde_json::from_str(include_str!(
            "../../../migration/r17/d/notice-original.json"
        ))
        .unwrap();
        assert_eq!(output, expected);
    }
}
fn seed_batch(store: &Store, seed: &Value) {
    store
        .batch_transaction(|tx| {
            for table in BatchTable::ALL {
                for row in array(&seed[table.name()]) {
                    tx.apply(&[BatchChange::Upsert(*table, row.as_object().unwrap())])?;
                }
            }
            for row in array(&seed["qc_preferences"]) {
                tx.replace_preference(
                    row["account"].as_str(),
                    row["name"].as_str(),
                    &row["value"]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| aixkom_qianchuan_library::dumps(&row["value"])),
                )?;
            }
            for row in array(&seed["qc_workbench_preflight"]) {
                tx.insert_preflight(
                    row["tracking"].as_str(),
                    &aixkom_qianchuan_library::dumps(&row["proof"]),
                )?;
            }
            for row in array(&seed["qc_workbench_receipts"]) {
                let t = |k: &str| SqlCell::Text(text(&row[k]).into());
                tx.insert_receipt(&aixkom_store::ReceiptInsert {
                    account: t("account"),
                    product: t("product"),
                    name: t("name"),
                    authors: SqlCell::Text(aixkom_qianchuan_library::dumps(&row["authors"])),
                    created: SqlCell::Real(row["created"].as_f64().unwrap()),
                    stage: SqlCell::Text("waiting".into()),
                    message: t("message"),
                })?;
                tx.update_receipt(
                    text(&row["name"]),
                    row["plan"].as_str(),
                    text(&row["stage"]),
                    text(&row["message"]),
                )?;
            }
            for row in array(&seed["qc_creations"]) {
                let t = |k: &str| SqlCell::Text(text(&row[k]).into());
                tx.insert_api_creation(&aixkom_store::CreationRow {
                    account: t("account"),
                    product: t("product"),
                    name: t("name"),
                    plan: row["plan"]
                        .as_str()
                        .map(|v| SqlCell::Text(v.into()))
                        .unwrap_or(SqlCell::Null),
                    stage: t("stage"),
                    pause: SqlCell::Integer(row["pause"].as_i64().unwrap_or(0)),
                })?;
            }
            for row in array(&seed["qc_api_creation_scopes"]) {
                let t = |k: &str| SqlCell::Text(text(&row[k]).into());
                tx.replace_api_scope(&aixkom_store::ApiScopeRow {
                    account: t("account"),
                    product: t("product"),
                    actors: t("actors"),
                    name: t("name"),
                    plan: t("plan"),
                    handles: SqlCell::Text(aixkom_qianchuan_library::dumps(&row["handles"])),
                })?;
            }
            Ok(())
        })
        .unwrap();
}
fn resolved(value: &Value, last: &Value) -> Value {
    match value {
        Value::String(s) if s == "$batch" => last["batch_id"].clone(),
        Value::String(s) if s == "$items" => json!(
            array(&last["rows"])
                .iter()
                .map(|r| r["item_id"].clone())
                .collect::<Vec<_>>()
        ),
        Value::Array(a) => Value::Array(a.iter().map(|v| resolved(v, last)).collect()),
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, v)| (k.clone(), resolved(v, last)))
                .collect(),
        ),
        _ => value.clone(),
    }
}
struct Synthetic<'a> {
    case: &'a Value,
    store: &'a Store,
    calls: std::cell::RefCell<Vec<Value>>,
    sent: std::cell::RefCell<BTreeSet<String>>,
    paused: std::cell::RefCell<BTreeSet<String>>,
    elapsed: std::cell::Cell<f64>,
}
impl Synthetic<'_> {
    fn mode(&self) -> &str {
        self.case["io"]["mode"].as_str().unwrap_or("normal")
    }
    fn call(&self, value: Value) {
        self.calls.borrow_mut().push(value);
    }
    fn proof(&self, req: &Value) -> Value {
        let mut settings = json!({"auto_accounts":req["auto_accounts"]==true,"auto_budget":false});
        for key in ["commission", "smart_coupon", "aigc_creative"] {
            if let Some(v) = req.get(key) {
                settings[key] = v.clone();
            }
        }
        let mut proof = json!({"stage":"filled","product_id":req["product_id"],"account_id":req["expected_account_id"],"plan_name":req["plan_name"],"budget":req["budget"],"roi":req["roi"],"budget_verified":true,"roi_verified":true,"author_ids":req["account_ids"],"settings":settings,"staged":true,"all_videos_verified":true,"video_results":array(&req["account_ids"]).iter().map(|h|json!({"account_id":h,"count":0,"added":0})).collect::<Vec<_>>()});
        if self.mode() == "proof-mismatch" {
            proof["plan_name"] = json!("其他计划");
        }
        if self.mode() == "register-failure" {
            proof["video_results"][0]["selected_ids"] = json!(["300001"]);
        }
        proof
    }
}
impl Workbench for Synthetic<'_> {
    fn owner(&self) -> Result<String> {
        self.call(json!(["owner"]));
        Ok("100001".into())
    }
    fn verify_owner(&self, owner: &str) -> Result<String> {
        self.call(json!(["verify_owner", owner]));
        Ok(owner.into())
    }
    fn catalog(&self) -> Result<Value> {
        self.call(json!(["catalog"]));
        Ok(self.case["io"]
            .get("catalog")
            .cloned()
            .unwrap_or(json!({"complete":true,"items":[{"id":"100002"},{"id":"100003"}]})))
    }
    fn rosters(
        &self,
        owner: &str,
        products: &Value,
        handles: &[String],
        force: bool,
    ) -> Result<Value> {
        self.call(json!(["rosters", owner, products, handles, force]));
        let mode = self.case["io"]["roster"].as_str().unwrap_or("normal");
        if mode == "read-error" {
            return Err(Error::new("页面加载中。", "page_loading", "qianchuan"));
        }
        let mut result = json!({});
        for pid in array(products) {
            let mut row = json!({"account_id":owner,"product_id":pid,"roster_complete":mode!="incomplete","selection_ready":true,"accounts":handles.iter().map(|h|json!({"id":h,"eligible":mode!="ineligible"})).collect::<Vec<_>>()});
            if mode == "outcome" {
                row.as_object_mut().unwrap().extend(json!({"status":"skipped","source":"web","product_outcome":"product_no_match","diagnostic":{"code":"product_no_match","reason":"合成商品不可选。"}}).as_object().unwrap().clone());
            }
            if ["legacy", "forced-legacy"].contains(&mode) {
                row.as_object_mut().unwrap().extend(json!({"source":"legacy_batch","legacy_origin":"official_selection","evidence_scope":"selection","evidence_handles":handles,"evidence_at":2e9-1.0,"expires_at":2e9+86400.0}).as_object().unwrap().clone());
            }
            result[text(pid)] = row;
        }
        Ok(result)
    }
    fn plans(
        &self,
        owner: &str,
        products: &[String],
        handles: &[String],
        separate: bool,
        _: bool,
    ) -> Result<Value> {
        let first = !self.calls.borrow().iter().any(|c| c[0] == "plans");
        self.call(json!(["plans", owner, products, handles, separate]));
        if first {
            let change = text(&self.case["io"]["interference"]);
            if change == "archive" {
                archive::change(
                    self.store,
                    "seed",
                    owner,
                    "archive",
                    None,
                    &Value::Null,
                    &|| 2e9,
                )?;
            } else if !change.is_empty() {
                transaction(self.store, |tx| {
                    match change {
                        "receipt" => {
                            tx.insert_receipt(&aixkom_store::ReceiptInsert {
                                account: SqlCell::Text(owner.into()),
                                product: SqlCell::Text("100002".into()),
                                name: SqlCell::Text("track".into()),
                                authors: SqlCell::Text(aixkom_qianchuan_library::dumps(&json!(
                                    handles
                                ))),
                                created: SqlCell::Real(2e9),
                                stage: SqlCell::Text("waiting".into()),
                                message: SqlCell::Text("".into()),
                            })
                            .map_err(err)?;
                        }
                        "submitted" => {
                            tx.set_plan_submitted("track", Some(2e9)).map_err(err)?;
                        }
                        "excluded" => put(
                            tx,
                            BatchTable::ExcludedProduct,
                            &json!({"id":"100002","name":"合成商品","product_code":"S1"}),
                        )?,
                        "stage-change" => {
                            let mut row = raw_row(&tx.read(), BatchTable::Item, "track")?.unwrap();
                            row["stage"] = json!("product_failed");
                            put(tx, BatchTable::Item, &row)?;
                        }
                        _ => panic!("invalid interference"),
                    }
                    Ok(())
                })?;
            }
        }
        let mode = self.case["io"]["preflight"].as_str().unwrap_or("new");
        if mode == "read-error" {
            return Err(Error::new("页面加载中。", "page_loading", "qianchuan"));
        }
        let mut value = json!({});
        for pid in products {
            if ["review", "skip", "repair"].contains(&mode) {
                value[pid] = json!(mode);
                continue;
            }
            let mut sorted = handles.to_vec();
            sorted.sort();
            let mut zero = json!({"account_id":owner,"product_id":pid,"account_ids":sorted,"source":"web_product_filter","complete":true,"total":0,"checked_at":2e9});
            match mode {
                "stale" => zero["checked_at"] = json!(2e9 - 61.0),
                "future" => zero["checked_at"] = json!(2e9 + 1.0),
                "prior" | "prior-invalid" => {
                    zero["total"] = json!(1);
                    zero["prior_plan_ids"] =
                        json!([if mode == "prior" { "200003" } else { "bad" }]);
                }
                _ => {}
            }
            value[pid] = if mode == "empty" {
                json!("new")
            } else {
                json!({"action":"new","preflight_zero":zero})
            };
        }
        Ok(value)
    }
    fn prepare(
        &self,
        request: &Value,
        note: &dyn Fn(&str) -> Result<()>,
        f: &mut Prepared<'_>,
    ) -> Result<()> {
        self.call(json!(["prepare", request]));
        match self.mode() {
            "prepare-error" => {
                return Err(err(self.case["io"]["error_message"]
                    .as_str()
                    .unwrap_or("合成草稿中断。")));
            }
            "product-issue" => {
                let mut e = err("合成商品问题。");
                e.evidence = Box::new(json!({"product_issue":true}));
                return Err(e);
            }
            "read-retry" => return Err(Error::new("页面加载中。", "page_loading", "qianchuan")),
            _ => {}
        }
        if self.mode() == "partial" && request["product_id"] == "100002" {
            let mut e = err("合成商品问题。");
            e.evidence = Box::new(json!({"product_issue":true}));
            return Err(e);
        }
        let proof = self.proof(request);
        let mut submit = || {
            let key = request["receipt_key"]
                .as_str()
                .unwrap_or(text(&request["plan_name"]));
            assert_eq!(
                snapshot(self.store, |r| raw_row(r, BatchTable::Item, key))?.unwrap()["stage"],
                "sending"
            );
            if self.mode() == "crash-after-claim" {
                let root = std::path::PathBuf::from(
                    std::env::var_os("R17D_PROCESS_ROOT").expect("private restart root"),
                );
                std::fs::write(
                    root.join("before-invoke.json"),
                    serde_json::to_vec_pretty(
                        &json!({"claim_committed":true,"clicks":0,"request":request}),
                    )
                    .unwrap(),
                )
                .unwrap();
                std::process::exit(73);
            }
            self.call(json!(["submit", request["product_id"]]));
            note("primary_dispatched")?;
            if self.mode() == "cancelled" {
                note("conflict_detected")?;
                note("conflict_cancelled")?;
                let mut e = err(CANCELLED);
                e.evidence = Box::new(json!({"delivery_conflict_cancelled":true}));
                return Err(e);
            }
            if self.mode() == "submit-error" {
                return Err(err(self.case["io"]["error_message"]
                    .as_str()
                    .unwrap_or("合成提交响应中断。")));
            }
            self.sent
                .borrow_mut()
                .insert(text(&request["product_id"]).into());
            if ["pause-restart", "pause-guard-error"].contains(&self.mode()) {
                self.elapsed.set(self.elapsed.get() + 61.0);
            }
            Ok(Some(
                (text(&request["product_id"]).parse::<u64>().unwrap() + 100000).to_string(),
            ))
        };
        f(&proof, &mut submit)
    }
    fn receipts(
        &self,
        f: &mut dyn FnMut(
            &mut dyn aixkom_dedicated_session::session::receipt_view::BatchReceiptPage,
        ) -> Result<()>,
    ) -> Result<()> {
        f(&mut SyntheticView { io: self })
    }
    fn mono(&self) -> f64 {
        self.elapsed.get()
    }
    fn sleep(&self, seconds: f64) {
        self.elapsed.set(self.elapsed.get() + seconds);
    }
    fn write(&self) -> Result<()> {
        Ok(())
    }
}

#[test]
fn r17d_process_restart_probe() {
    use std::os::windows::process::CommandExt;
    if let Some(phase) = std::env::var_os("R17D_PROCESS_PHASE") {
        let root = std::path::PathBuf::from(
            std::env::var_os("R17D_PROCESS_ROOT").expect("private restart root"),
        );
        assert!(root.is_dir());
        let store = Store::open(&root).unwrap();
        let cases: Value =
            serde_json::from_str(include_str!("../../../migration/r17/d/batch-cases.json"))
                .unwrap();
        let mut case = array(&cases)
            .iter()
            .find(|c| c["name"] == "publish-normal")
            .unwrap()
            .clone();
        let phase = phase.to_str().unwrap();
        if phase == "claim" {
            seed_batch(&store, &case["seed"]);
            case["io"]["mode"] = json!("crash-after-claim");
        } else {
            case["io"]["mode"] = json!("no-receipt");
        }
        let progress = Progress::default();
        let clock = || 2e9;
        let ids = || "00000000000000010000000000000001".to_owned();
        let batch = Batch {
            store: &store,
            clock: &clock,
            ids: &ids,
            progress: &progress,
        };
        let io = Synthetic {
            case: &case,
            store: &store,
            calls: Default::default(),
            sent: Default::default(),
            paused: Default::default(),
            elapsed: std::cell::Cell::new(10.0),
        };
        let data = json!({"batch_id":"seed","advertiser_id":"100001"});
        let value = match phase {
            "claim" => batch.publish(&io, "seed", "publish", &data),
            "resume" => batch.publish(&io, "seed", "resume", &data),
            "reconcile" => batch.reconcile(&io, "seed", Some("100001")),
            _ => panic!("invalid restart phase"),
        }
        .unwrap();
        assert_eq!(value["receipt_pending_count"], 1);
        assert_eq!(value["rows"][0]["diagnostic"]["write_state"], "unknown");
        assert!(
            !io.calls
                .borrow()
                .iter()
                .any(|c| c[0] == "prepare" || c[0] == "submit" || c[0] == "pause")
        );
        std::fs::write(
            root.join(format!("rust-{phase}.json")),
            serde_json::to_vec_pretty(
                &json!({"data":value,"calls":*io.calls.borrow(),"notifications":[]}),
            )
            .unwrap(),
        )
        .unwrap();
        return;
    }
    let root = tempfile::Builder::new()
        .prefix("aixkom-r17d-restart-")
        .tempdir()
        .unwrap();
    for phase in ["claim", "resume", "reconcile"] {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "handlers::dedicated_workbench_batch::tests::r17d_process_restart_probe",
                "--nocapture",
            ])
            .env("R17D_PROCESS_PHASE", phase)
            .env("R17D_PROCESS_ROOT", root.path())
            .creation_flags(0x08000000 | 0x00004000)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(if phase == "claim" { 73 } else { 0 }),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let marker: Value =
        serde_json::from_slice(&std::fs::read(root.path().join("before-invoke.json")).unwrap())
            .unwrap();
    assert_eq!(marker["clicks"], 0);
    assert_eq!(marker["claim_committed"], true);
}
struct SyntheticView<'a, 'b> {
    io: &'a Synthetic<'b>,
}
impl aixkom_dedicated_session::session::receipt_view::ReceiptPage for SyntheticView<'_, '_> {
    fn account(&self) -> &str {
        if self.io.mode() == "wrong-owner" {
            "100003"
        } else {
            "100001"
        }
    }
    fn locate(&mut self, rec: &Value) -> Result<Value> {
        self.io.call(json!(["locate", rec]));
        let pid = text(&rec["product"]);
        if self.io.mode() == "no-receipt" || !self.io.sent.borrow().contains(pid) {
            return Ok(Value::Null);
        }
        let words = if self.io.mode() == "pause-confirmed" {
            json!(["所选抖音号ID：sample_a"])
        } else {
            json!(["已选主页视频：0 条", "所选抖音号ID：sample_a"])
        };
        Ok(
            json!({"id":(pid.parse::<u64>().unwrap()+100000).to_string(),"state":if self.io.paused.borrow().contains(pid){"paused"}else{"active"},"control":true,"same_roster":true,"submission_verified":true,"signature":["synthetic"],"words":words}),
        )
    }
    fn pause(&mut self, rec: &Value, plan: &str, confirmed: bool) -> Result<()> {
        aixkom_dedicated_session::session::receipt_view::BatchReceiptPage::pause_verified(
            self, rec, plan, confirmed, None,
        )
    }
}
impl aixkom_dedicated_session::session::receipt_view::BatchReceiptPage for SyntheticView<'_, '_> {
    fn verify_empty(&mut self, rec: &Value, plan: &str) -> Result<Value> {
        self.io.call(json!(["verify_empty", rec, plan]));
        if self.io.mode() == "pause-guard-error" {
            return Err(err(
                "专用编辑页的广告账户、计划 ID、编辑标题或保存控件无法核实。",
            ));
        }
        aixkom_dedicated_session::session::receipt_view::ReceiptPage::locate(self, rec)
    }
    fn pause_verified(
        &mut self,
        rec: &Value,
        plan: &str,
        confirmed: bool,
        signature: Option<&Value>,
    ) -> Result<()> {
        assert_eq!(
            self.io
                .store
                .read_snapshot(|r| r.receipt_by_name("track"))
                .map_err(err)?
                .unwrap()
                .stage,
            SqlCell::Text("pause_requested".into())
        );
        self.io
            .call(json!(["pause", rec, plan, confirmed, signature]));
        self.io
            .paused
            .borrow_mut()
            .insert(text(&rec["product"]).into());
        Ok(())
    }
}
#[test]
fn r17d_original_batch_probe() {
    let source = std::env::var_os("R17D_BATCH_CASES").map(std::path::PathBuf::from);
    let cases: Value = if let Some(path) = &source {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    } else {
        serde_json::from_str(include_str!("../../../migration/r17/d/batch-cases.json")).unwrap()
    };
    let mut output = vec![];
    for (index, case) in array(&cases).iter().enumerate() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        seed_batch(&store, &case["seed"]);
        let count = std::cell::Cell::new(0u64);
        let ids = || {
            count.set(count.get() + 1);
            format!("{0:016x}{0:016x}", count.get())
        };
        let clock = || 2e9;
        let progress = Progress::default();
        let batch = Batch {
            store: &store,
            ids: &ids,
            clock: &clock,
            progress: &progress,
        };
        let io = Synthetic {
            case,
            store: &store,
            calls: Default::default(),
            sent: Default::default(),
            paused: Default::default(),
            elapsed: std::cell::Cell::new(10.0),
        };
        let mut results = vec![];
        let mut last = Value::Null;
        for action in array(&case["actions"]) {
            let p = resolved(&action["payload"], &last);
            let bid = text(&p["batch_id"]);
            let owner = p["advertiser_id"].as_str();
            let result = match text(&action["kind"]) {
                "status" => batch.status(p["batch_id"].as_str(), owner),
                "preview" => batch.preview(&p),
                "archives" => batch.archives(owner),
                action @ ("archive" | "restore" | "rename_archive") => archive::change(
                    &store,
                    bid,
                    owner.unwrap_or_default(),
                    if action == "rename_archive" {
                        "rename"
                    } else {
                        action
                    },
                    p.get("title"),
                    &progress.get(bid),
                    &clock,
                )
                .and_then(|_| batch.status(Some(bid), owner)),
                action @ ("regroup" | "regroup_preview") => batch.regroup(
                    bid,
                    owner.unwrap_or_default(),
                    &p["independent_account_ids"],
                    &p["expected_item_ids"],
                    action == "regroup_preview",
                ),
                "skip_conflict" => batch.skip_conflict(
                    bid,
                    owner.unwrap_or_default(),
                    &p["product_ids"],
                    &p["item_ids"],
                ),
                "prioritize" => batch.prioritize(bid, owner.unwrap_or_default(), &p["item_ids"]),
                "publish" | "resume" | "retry_failed" | "resolve_conflicts"
                | "publish_remaining" => batch.publish(&io, bid, text(&action["kind"]), &p),
                "reconcile" => batch.reconcile(&io, bid, owner),
                "recheck" => batch.recheck(&io, bid, owner, &p["product_ids"], &p["item_ids"]),
                action @ ("save_draft" | "restore_draft") => {
                    batch.scoped_draft(&io, &"0".repeat(64), action, &p)
                }
                other => panic!("unknown batch fixture {other}"),
            };
            results.push(match result {
                Ok(v) => {
                    if v.get("batch_id").is_some() {
                        last = v.clone();
                    }
                    json!({"ok":true,"data":v})
                }
                Err(e) => json!({"ok":false,"error":e.message}),
            });
        }
        if let Some(folder) = std::env::var_os("R17D_BATCH_EXPORT") {
            let to = std::path::PathBuf::from(folder).join(index.to_string());
            std::fs::create_dir_all(&to).unwrap();
            for entry in std::fs::read_dir(root.path()).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_file() {
                    std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
                }
            }
        }
        output.push(json!({"results":results,"notifications":[],"calls":*io.calls.borrow()}));
    }
    if let Some(path) = source {
        std::fs::write(
            path.with_extension("rust.json"),
            serde_json::to_vec_pretty(&output).unwrap(),
        )
        .unwrap();
    }
    assert_eq!(output.len(), array(&cases).len());
}

#[test]
fn batch_failure_state_is_same_projection_as_success_and_policy_never_initializes_store() {
    let root = tempfile::tempdir().unwrap();
    let state = super::super::tests::isolated_state(root.path());
    let ctx = Context {
        state: &state,
        window: None,
    };
    assert_eq!(METHODS[0].0, "qianchuan_workbench_batch");
    for action in [
        "publish",
        "resume",
        "retry_failed",
        "resolve_conflicts",
        "publish_remaining",
    ] {
        let reply = serde_json::to_value(handle(
            &ctx,
            &[
                json!(action),
                json!({"batch_id":"seed","advertiser_id":"100001"}),
            ],
        ))
        .unwrap();
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["error"], "当前版本未开启千川写入操作。");
        assert_eq!(reply["diagnostic"]["write_state"], "none");
        assert!(reply.get("data").is_none());
    }
    assert!(!root.path().join("qianchuan").exists());
    assert!(state.registry.notice.get().is_none());
    let store = Store::open(&root.path().join("local")).unwrap();
    seed_batch(
        &store,
        &json!({"qc_workbench_batches":[{"batch":"seed","account":"100001","config":{"budget":"100","roi":"2","account_ids":["sample_a"]},"created":2e9,"started":0}],"qc_workbench_batch_items":[{"batch":"seed","position":0,"account":"100001","product":"100002","name":"track","stage":"ready","plan":"","message":""}]}),
    );
    let clock = || 2e9;
    let ids = || "test".to_owned();
    let progress = Progress::default();
    let batch = Batch {
        store: &store,
        ids: &ids,
        clock: &clock,
        progress: &progress,
    };
    let e = err("合成进入后失败。");
    for stage in ["ready", "submitted"] {
        transaction(&store, |tx| {
            let mut row = raw_row(&tx.read(), BatchTable::Item, "track")?.unwrap();
            row["stage"] = json!(stage);
            put(tx, BatchTable::Item, &row)
        })
        .unwrap();
        let raw = batch.status(Some("seed"), Some("100001")).unwrap();
        let success = serde_json::to_value(BridgeReply::success(
            with_wait_progress(raw.clone(), 2e9).unwrap(),
        ))
        .unwrap();
        let failed = serde_json::to_value(failure_reply(
            &e,
            "publish",
            &json!({}),
            true,
            Some(raw),
            2e9,
        ))
        .unwrap();
        assert_eq!(failed["data"], success["data"]);
        assert_eq!(
            failed["diagnostic"]["write_state"],
            if stage == "ready" { "none" } else { "unknown" }
        );
    }
    let failed =
        serde_json::to_value(failure_reply(&e, "publish", &json!({}), true, None, 2e9)).unwrap();
    assert!(failed.get("data").is_none());
    assert_eq!(failed["diagnostic"]["write_state"], "unknown");
}

#[test]
fn parallel_publish_of_one_batch_invokes_platform_once() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let cases: Value =
        serde_json::from_str(include_str!("../../../migration/r17/d/batch-cases.json")).unwrap();
    let case = array(&cases)
        .iter()
        .find(|c| c["name"] == "publish-normal")
        .unwrap()
        .clone();
    seed_batch(&store, &case["seed"]);
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let progress = std::sync::Arc::new(Progress::default());
    let handles: Vec<_> = (0..2)
        .map(|_| {
            let root = root.path().to_path_buf();
            let case = case.clone();
            let barrier = barrier.clone();
            let progress = progress.clone();
            std::thread::spawn(move || {
                let store = Store::open(&root).unwrap();
                let clock = || 2e9;
                let ids = || uuid::Uuid::new_v4().simple().to_string();
                let batch = Batch {
                    store: &store,
                    clock: &clock,
                    ids: &ids,
                    progress: &progress,
                };
                let io = Synthetic {
                    case: &case,
                    store: &store,
                    calls: Default::default(),
                    sent: Default::default(),
                    paused: Default::default(),
                    elapsed: std::cell::Cell::new(10.0),
                };
                barrier.wait();
                let result = batch.publish(
                    &io,
                    "seed",
                    "publish",
                    &json!({"batch_id":"seed","advertiser_id":"100001"}),
                );
                (
                    result.is_ok(),
                    io.calls
                        .into_inner()
                        .into_iter()
                        .filter(|c| c[0] == "submit")
                        .count(),
                )
            })
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert!(results.iter().any(|r| r.0));
    assert_eq!(results.iter().map(|r| r.1).sum::<usize>(), 1);
    assert_eq!(
        snapshot(&store, |r| raw_row(r, BatchTable::Item, "track"))
            .unwrap()
            .unwrap()["stage"],
        "published"
    );
}

#[test]
fn release_requires_exact_attempt_and_commits_all_four_changes_together() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let cases: Value =
        serde_json::from_str(include_str!("../../../migration/r17/d/batch-cases.json")).unwrap();
    let mut seed = array(&cases)
        .iter()
        .find(|c| c["name"] == "publish-normal")
        .unwrap()["seed"]
        .clone();
    seed["qc_workbench_batch_items"][0]["stage"] = json!("sending");
    seed["qc_workbench_plan_names"][0]["submitted"] = json!(123.0);
    seed["qc_workbench_preflight"] = json!([{"tracking":"track","proof":{}}]);
    seed["qc_workbench_receipts"] = json!([{"account":"100001","product":"100002","name":"track","authors":["sample_a"],"created":123.0,"stage":"waiting","message":""}]);
    seed_batch(&store, &seed);
    for attempted in [None, Some(124.0)] {
        let counts = transaction(&store, |tx| {
            tx.release_workbench_creation("seed", "track", attempted, "released")
                .map_err(err)
        })
        .unwrap();
        assert!(!counts.released);
        assert_eq!(
            (
                counts.receipts,
                counts.names,
                counts.preflight,
                counts.items
            ),
            (0, 0, 0, 0)
        );
        assert!(
            store
                .read_snapshot(|r| r.receipt_by_name("track"))
                .unwrap()
                .is_some()
        );
    }
    let counts = transaction(&store, |tx| {
        tx.release_workbench_creation("seed", "track", Some(123.0), "released")
            .map_err(err)
    })
    .unwrap();
    assert!(counts.released);
    assert_eq!(
        (
            counts.receipts,
            counts.names,
            counts.preflight,
            counts.items
        ),
        (1, 1, 1, 1)
    );
    assert!(
        store
            .read_snapshot(|r| r.receipt_by_name("track"))
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .read_snapshot(|r| r.preflight(Some("track")))
            .unwrap()
            .is_none()
    );
    assert_eq!(
        snapshot(&store, |r| raw_row(r, BatchTable::Item, "track"))
            .unwrap()
            .unwrap()["stage"],
        "delivery_conflict"
    );
}
#[test]
fn scoped_draft_principal_matches_original_os_user() {
    use sha2::{Digest, Sha256};
    let value = super::super::qianchuan_oauth::principal().unwrap();
    assert_eq!(value.len(), 64);
    assert!(
        value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    if let Some(path) = std::env::var_os("R17D_PRINCIPAL_INPUT") {
        let path = std::path::PathBuf::from(path);
        let original: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(value, original["user_key"].as_str().unwrap());
        let sid = original["sid"].as_str().unwrap();
        assert!(sid.is_ascii());
        assert_eq!(format!("{:x}", Sha256::digest(sid.as_bytes())), value);
        let scope = format!("workbench_draft_v1:{value}:100001");
        assert_eq!(scope, original["scope_key"]);
        std::fs::write(path.with_extension("rust.json"),serde_json::to_vec_pretty(&json!({"user_key":value,"hash_utf8_bytes":value.as_bytes(),"scope_key":scope,"hex":"lowercase","encoding":"UTF-8"})).unwrap()).unwrap();
    }
}
#[test]
fn archive_and_journal_keep_one_transaction_and_never_reuse_recorded_consent() {
    use super::super::{dedicated_batch_archive as archive, dedicated_batch_journal as journal};
    use aixkom_store::{BatchChange, BatchTable};
    use std::sync::atomic::{AtomicU64, Ordering};
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let metadata =
        json!({"batch":"batch-a","account":"100001","config":{},"created":1000.0,"started":0});
    store
        .update_batch(&[BatchChange::Upsert(
            BatchTable::Batch,
            metadata.as_object().unwrap(),
        )])
        .unwrap();
    let stamp = AtomicU64::new(2000);
    let clock = || stamp.fetch_add(1, Ordering::SeqCst) as f64;
    let read = || {
        store
            .read_snapshot(|r| Ok(archive::read(r, "batch-a", "100001").unwrap()))
            .unwrap()
    };
    assert_eq!(read(), json!({}));
    assert_eq!(
        archive::public(&json!({}), &metadata, 1, &Value::Null).unwrap()["title"],
        "1970-01-01 08:16 · 1 条计划"
    );
    assert!(archive::process(&json!(std::process::id())).0);
    archive::run(&store, "batch-a", "100001", "run-a", &clock, || {
        assert!(archive::running(&read()));
        transaction(&store, |tx| {
            journal::begin(
                tx,
                "batch-a",
                "100001",
                &json!(["item-a"]),
                "queue",
                false,
                &clock,
            )?;
            journal::attempt(tx, "batch-a", "100001", "item-a", &clock)?;
            journal::attempt(tx, "batch-a", "100001", "not-authorized", &clock)?;
            journal::submission_event(
                tx,
                "batch-a",
                "100001",
                "item-a",
                "primary_dispatched",
                &clock,
            )?;
            journal::submission_event(
                tx,
                "batch-a",
                "100001",
                "item-a",
                "primary_dispatched",
                &clock,
            )?;
            journal::submission_event(tx, "batch-a", "100001", "item-a", "not-allowed", &clock)?;
            journal::outcome(
                tx,
                "batch-a",
                "100001",
                "item-a",
                &journal::Outcome {
                    status: "needs_draft",
                    message: "读取未完成。",
                    error: Some(&Error::new("页面仍在加载。", "page_loading", "qianchuan")),
                    stage: "draft",
                },
                &clock,
            )?;
            Ok(())
        })?;
        let value = read();
        let mut rows = vec![json!({"item_id":"item-a","status":"needs_draft"})];
        assert_eq!(journal::attach(&value, &mut rows)["run_id"], "run-a");
        assert_eq!(rows[0]["attempt_run"]["accept_delivery_conflicts"], false);
        assert_eq!(
            rows[0]["recorded_diagnostic"]["reported_code"],
            "page_loading"
        );
        assert_eq!(
            array(&value["item_attempts"]["item-a"]["submission_events"]).len(),
            1
        );
        assert!(value["item_attempts"].get("not-authorized").is_none());
        archive::change(
            &store,
            "batch-a",
            "100001",
            "archive",
            None,
            &json!({"phase":"submitting"}),
            &clock,
        )?;
        assert!(
            store
                .read_snapshot(|r| Ok(archive::stopped(r, "batch-a", "100001").unwrap()))
                .map_err(err)?
        );
        assert!(
            archive::change(
                &store,
                "batch-a",
                "100001",
                "restore",
                None,
                &Value::Null,
                &clock
            )
            .is_err()
        );
        transaction(&store, |tx| {
            journal::finish(tx, "batch-a", "100001", &clock)
        })?;
        Ok(())
    })
    .unwrap();
    assert!(read().get("run_token").is_none());
    assert_eq!(read()["last_run"]["ended_by"], "merchant_pause");
    archive::change(
        &store,
        "batch-a",
        "100001",
        "restore",
        None,
        &Value::Null,
        &clock,
    )
    .unwrap();
    archive::change(
        &store,
        "batch-a",
        "100001",
        "rename",
        Some(&json!("合成任务")),
        &Value::Null,
        &clock,
    )
    .unwrap();
    assert_eq!(read()["title"], "合成任务");
    let before = read();
    assert!(
        archive::change(
            &store,
            "batch-a",
            "100003",
            "archive",
            None,
            &Value::Null,
            &clock
        )
        .is_err()
    );
    assert_eq!(read(), before);
}
#[test]
fn batch_policy_denies_all_publish_routes_without_initializing_store_or_session() {
    let root = tempfile::tempdir().unwrap();
    let state = super::super::tests::isolated_state(root.path());
    let ctx = Context {
        state: &state,
        window: None,
    };
    for action in [
        "publish",
        "resume",
        "retry_failed",
        "resolve_conflicts",
        "publish_remaining",
    ] {
        let e = authorize_action(&ctx, action).unwrap_err();
        assert_eq!(e.message, "当前版本未开启千川写入操作。");
        let reply = serde_json::to_value(super::super::dedicated_session::failure(
            &ctx,
            &e,
            "publish",
            &json!({}),
            false,
        ))
        .unwrap();
        assert_eq!(reply["diagnostic"]["write_state"], "none");
    }
    for action in [
        "names",
        "status",
        "preview",
        "archives",
        "regroup_preview",
        "regroup",
        "recheck",
        "reconcile",
        "save_draft",
        "restore_draft",
    ] {
        authorize_action(&ctx, action).unwrap();
    }
    assert!(!root.path().join("qianchuan").exists());
    assert!(!root.path().join("千川专用会话").exists());
    assert!(state.registry.notice.get().is_none());
}

#[cfg(not(feature = "test-doubles"))]
#[test]
fn batch_draft_lease_uses_default_host_native_guard() {
    let root = tempfile::tempdir().unwrap();
    let state = super::super::tests::isolated_state(root.path());
    let ctx = Context {
        state: &state,
        window: None,
    };
    let session = super::super::dedicated_session::provider(&ctx)();
    let e = session
        .with_batch_draft(
            &json!({"product_id":"100002","expected_account_id":"100001"}),
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            &|| Ok(()),
            &|_| Ok(()),
            |_, _| -> Result<()> { panic!("guard must run before claim") },
        )
        .unwrap_err();
    assert_eq!(e.message, "测试构建禁止启动原生专用会话。");
    assert!(!root.path().join("千川专用会话/webview").exists());
    assert!(state.registry.notice.get().is_none());
}

#[cfg(not(feature = "test-doubles"))]
#[test]
fn saved_batch_cold_start_logged_out_reader_stops_before_native_factory() {
    let root = tempfile::tempdir().unwrap();
    let state = super::super::tests::isolated_state(root.path());
    let ctx = Context {
        state: &state,
        window: None,
    };
    let _lease = super::super::dedicated_reads::access(&ctx).unwrap();
    let value = read_saved_rosters(
        &ctx,
        "100001",
        &json!(["100002"]),
        &["sample_a".into()],
        &json!(false),
    )
    .unwrap();
    assert_eq!(value["100002"]["diagnostic"]["code"], "login_required");
    assert_eq!(value["100002"]["message"], "请先在工具箱完成千川专用登录。");
    assert!(!root.path().join("千川专用会话/webview").exists());
    assert!(state.registry.notice.get().is_none());
}

#[cfg(feature = "test-doubles")]
#[test]
fn saved_batch_cold_start_installs_web_and_legacy_on_shared_jobs_and_keeps_outer_lease() {
    let root = tempfile::tempdir().unwrap();
    let state = super::super::tests::isolated_state(root.path());
    let profile = root.path().join("千川专用会话");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(
        profile.join("verified.json"),
        br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000}}"#,
    )
    .unwrap();
    let fixtures: Vec<Value> =
        serde_json::from_str(include_str!("../../../migration/r15b/reader-cases.json")).unwrap();
    let mut fixture = fixtures
        .iter()
        .find(|c| c["case"]["name"] == "accounts-one")
        .unwrap()["case"]["fixture"]
        .clone();
    let initial =
        json!({"hasMain":true,"empty":true,"products":false,"accounts":false,"onlyOne":false});
    let form =
        json!({"hasMain":true,"empty":true,"products":false,"accounts":false,"onlyOne":true});
    let picker =
        json!({"hasMain":true,"empty":true,"products":false,"accounts":true,"onlyOne":true});
    fixture["ops"]["accounts:state"] = json!([
        initial.clone(),
        form.clone(),
        picker.clone(),
        initial,
        form,
        picker
    ]);
    fixture["ops"]["accounts:openProducts"] = json!([true]);
    fixture["ops"]["accounts:openAccounts"] = json!([true]);
    fixture["ops"]["accounts:read"] = json!([{"page":1,"total":1,"selected":1,"records":[{"id":"sample_a","name":"synthetic","eligible":true,"mall":true,"selected":true}],"filtered":false,"empty":false,"next":false}]);
    let (factory, clock, host) = aixkom_dedicated_session::test_doubles::fixture(fixture);
    state
        .registry
        .dedicated
        .install_fixture(aixkom_dedicated_session::session::Session::new(
            profile, factory, clock,
        ));
    let ctx = Context {
        state: &state,
        window: None,
    };
    let _lease = super::super::dedicated_reads::access(&ctx).unwrap();
    let first = read_saved_rosters(
        &ctx,
        "100001",
        &json!(["100002"]),
        &["sample_a".into()],
        &json!(false),
    )
    .unwrap();
    assert_eq!(first["100002"]["selection_ready"], true, "{first}");
    let reads = || {
        host.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c[0] == "evaluate" && c[2]["op"] == "read")
            .count()
    };
    let before = reads();
    assert!(before > 0);
    let cached = read_saved_rosters(
        &ctx,
        "100001",
        &json!(["100002"]),
        &["sample_a".into()],
        &json!(1),
    )
    .unwrap();
    assert_eq!(cached["100002"]["selection_ready"], true);
    assert_eq!(reads(), before);
    let refreshed = read_saved_rosters(
        &ctx,
        "100001",
        &json!(["100002"]),
        &["sample_a".into()],
        &json!(true),
    )
    .unwrap();
    assert_eq!(refreshed["100002"]["selection_ready"], true);
    assert!(reads() > before);
    assert!(super::super::dedicated_reads::access(&ctx).is_err());
    let engine = state
        .registry
        .qianchuan
        .engine(&state.info.data_root)
        .unwrap();
    let after_refresh = reads();
    let again = engine
        .read_for_batch("100001", &json!(["100002"]), &["sample_a".into()], false)
        .unwrap();
    assert_eq!(again["100002"]["selection_ready"], true);
    assert_eq!(reads(), after_refresh);
    assert!(state.registry.notice.get().is_none());
}
