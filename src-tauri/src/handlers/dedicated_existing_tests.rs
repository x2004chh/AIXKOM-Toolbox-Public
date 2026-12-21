use super::*;
fn req() -> Value {
    json!({"advertiser_id":"100001","product_id":"100002","plan_id":"200001","source_account_id":"sample_a","target_account_id":"sample_b"})
}
fn row(ticket: &str, stage: &str, request: Value, proof: Value) -> ExistingEditRow {
    ExistingEditRow {
        ticket: SqlCell::Text(ticket.into()),
        advertiser: SqlCell::Text("100001".into()),
        product: SqlCell::Text("100002".into()),
        target: SqlCell::Text("sample_b".into()),
        request: SqlCell::Text(aixkom_qianchuan_library::dumps(&request)),
        proof: SqlCell::Text(aixkom_qianchuan_library::dumps(&proof)),
        stage: SqlCell::Text(stage.into()),
        message: SqlCell::Text(String::new()),
    }
}
fn insert(store: &Store, ticket: &str, stage: &str, request: Value, proof: Value) {
    store
        .batch_transaction(|tx| tx.insert_existing_edit(&row(ticket, stage, request, proof)))
        .unwrap();
}
fn blank_reader(_: &Value, _: &Value) -> Result<Value> {
    Err(err("reader must not be called"))
}
#[test]
fn positive_write_rolls_back_bad_or_missing_request_and_preserves_terminal_states() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let now = || 2e9;
    let service = Repairs {
        store: &store,
        now: &now,
        reader: &blank_reader,
    };
    insert(&store, "bad", "review", json!({}), json!({}));
    assert!(service.write("bad", "updated", "saved").is_err());
    assert_eq!(service.status(Some("bad")).unwrap()["status"], "review");
    assert!(
        store
            .read_snapshot(|r| r.relation_check(group(&req())))
            .unwrap()
            .is_none()
    );
    store
        .batch_transaction(|tx| {
            let mut row = row("json", "review", req(), json!({}));
            row.request = SqlCell::Text("{".into());
            tx.insert_existing_edit(&row)
        })
        .unwrap();
    assert!(service.write("json", "updated", "saved").is_err());
    assert_eq!(strcell(&service.get("json").unwrap().stage), "review");
    assert!(service.write("missing", "updated", "saved").is_err());
    insert(&store, "ok", "unknown", req(), json!({}));
    service.write("ok", "updated", "saved").unwrap();
    service.write("ok", "review", "late error").unwrap();
    assert_eq!(service.status(Some("ok")).unwrap()["status"], "updated");
    assert_eq!(
        strcell(
            &store
                .read_snapshot(|r| r.relation_check(group(&req())))
                .unwrap()
                .unwrap()
                .options
        ),
        "[]"
    );
}
#[test]
fn sending_survives_restart_as_unknown_and_one_group_has_one_inflight() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    insert(&store, "one", "prepared", req(), json!({}));
    insert(&store, "two", "prepared", req(), json!({}));
    store
        .batch_transaction(|tx| tx.claim_existing_edit("one", "sending"))
        .unwrap();
    assert!(
        store
            .batch_transaction(|tx| tx.claim_existing_edit("two", "sending"))
            .is_err()
    );
    let reopened = Store::open(root.path()).unwrap();
    let now = || 2e9;
    let service = Repairs {
        store: &reopened,
        now: &now,
        reader: &blank_reader,
    };
    assert_eq!(service.status(None).unwrap()["status"], "unknown");
    assert_eq!(
        service.write("one", "review", "late").unwrap()["status"],
        "unknown"
    );
}
#[test]
fn confirm_closed_policy_has_zero_tables_clicks_and_notices() {
    let root = tempfile::tempdir().unwrap();
    let state = super::super::tests::isolated_state(root.path());
    let ctx = Context {
        state: &state,
        window: None,
    };
    let reply = serde_json::to_value(handle(
        &ctx,
        &[json!("confirm"), json!({"ticket_id":"one"})],
    ))
    .unwrap();
    assert!(reply.to_string().contains("当前版本未开启千川写入操作。"));
    assert_eq!(reply["diagnostic"]["write_state"], "none");
    assert!(!state.info.data_root.join("qianchuan").exists());
    assert!(!state.info.data_root.join("千川专用会话").exists());
}
#[cfg(not(feature = "test-doubles"))]
#[test]
fn existing_editor_lease_hits_default_host_guard() {
    let root = tempfile::tempdir().unwrap();
    let state = super::super::tests::isolated_state(root.path());
    let ctx = Context {
        state: &state,
        window: None,
    };
    let reply = serde_json::to_value(handle(&ctx, &[json!("reconcile"), json!({})])).unwrap();
    assert!(reply.to_string().contains("测试构建禁止启动原生专用会话。"));
    assert!(!reply.to_string().contains("请在专用浏览器中完成千川登录"));
}
struct FixtureEditor<'a> {
    config: &'a Value,
    calls: std::cell::RefCell<Vec<Value>>,
    store: &'a Store,
}
impl FixtureEditor<'_> {
    fn response(&self, key: &str, default: Value) -> Result<Value> {
        self.calls.borrow_mut().push(json!(key));
        if let Some(message) = self.config[key]["error"].as_str() {
            Err(err(message))
        } else {
            Ok(self.config.get(key).cloned().unwrap_or(default))
        }
    }
}
impl Editor for FixtureEditor<'_> {
    fn has_open_editor(&self, _: &Value) -> bool {
        self.config["open"] == true
    }
    fn is_same_preview(&self, _: &Value, _: &Value) -> bool {
        self.config["same"] == true
    }
    fn needs_add(&self, _: &Value) -> Result<bool> {
        self.calls.borrow_mut().push(json!("needs_add"));
        Ok(self.config["needs_add"] != false)
    }
    fn prepare(&self, _: &Value) -> Result<Value> {
        self.response("prepare", json!({}))
    }
    fn confirm(
        &self,
        _: &Value,
        _: &Value,
        before: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Value> {
        if self.config["invoke"] != false {
            before()?;
            let sending = self
                .store
                .read_snapshot(|r| r.latest_existing_edit())
                .unwrap()
                .unwrap();
            assert_eq!(strcell(&sending.stage), "sending");
            if self.config["crash_after_claim"] == true {
                // The claim has committed and is visible from a new connection.
                // Deliberately leave without unwinding before any platform save.
                std::process::exit(23);
            }
            self.calls.borrow_mut().push(json!("save"));
        }
        self.response(
            "confirm",
            json!({"confirmed":true,"status":"saved","message":"saved"}),
        )
    }
    fn inspect_saved(&self, _: &Value, _: &Value) -> Result<Value> {
        self.response(
            "inspect",
            json!({"confirmed":true,"status":"saved","message":"read back"}),
        )
    }
}
fn result(value: Result<Value>) -> Value {
    match value {
        Ok(v) => json!({"ok":true,"data":v}),
        Err(e) => json!({"ok":false,"error":e.message}),
    }
}
#[test]
fn closed_prepare_preflight_precedes_authorize_and_readonly_no_change_still_works() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let actors = json!([{"id":"sample_a","name":"A"},{"id":"sample_b","name":"B"}]);
    store
        .batch_transaction(|tx| {
            tx.replace_preference(
                Some("lookup:100001"),
                Some("douyin_accounts"),
                &aixkom_qianchuan_library::dumps(&actors),
            )
        })
        .unwrap();
    let now = || 2e9;
    let reads = std::cell::Cell::new(0);
    let reader = |_: &Value, _: &Value| {
        reads.set(reads.get() + 1);
        Ok(
            json!({"source":"workbench_current_plans","advertiser_id":"100001","captured_at":2e9,"complete":true,"scope_verified":true,"lookup":"plan_index","total":1,"read_count":1,"plans":[{"plan_id":"200001","advertiser_id":"100001","status":"active","products":["100002"],"products_complete":true,"accounts":[{"handle":"sample_a"}],"accounts_complete":true,"relations":[{"product_id":"100002","account":{"handle":"sample_a"}}],"relations_complete":true}]}),
        )
    };
    let service = Repairs {
        store: &store,
        now: &now,
        reader: &reader,
    };
    let config = json!({"needs_add":true});
    let editor = FixtureEditor {
        config: &config,
        calls: Default::default(),
        store: &store,
    };
    let deny = || Err(err("当前版本未开启千川写入操作。"));
    assert_eq!(
        service.prepare(&req(), &editor, &deny).unwrap_err().message,
        "当前版本未开启千川写入操作。"
    );
    assert_eq!(reads.get(), 0);
    assert_eq!(
        *editor.calls.borrow(),
        json!(["needs_add"]).as_array().unwrap().clone()
    );
    assert!(service.status(None).unwrap().is_null());
    assert!(
        store
            .read_snapshot(|r| r.relation_check(group(&req())))
            .unwrap()
            .is_none()
    );
    let config = json!({"needs_add":false,"prepare":{"advertiser_id":"100001","product_id":"100002","plan_id":"200001","source_account_id":"sample_a","target_account_id":"sample_b","video_count":0,"added_video_ids":[],"no_changes":true,"already_present":true}});
    let editor = FixtureEditor {
        config: &config,
        calls: Default::default(),
        store: &store,
    };
    let ready = service.prepare(&req(), &editor, &deny).unwrap();
    assert_eq!(ready["status"], "unchanged");
    assert_eq!(reads.get(), 1);
    assert!(!editor.calls.borrow().contains(&json!("save")));
    assert_eq!(
        service
            .reconcile(text(&ready["ticket_id"]), &editor)
            .unwrap()["status"],
        "unchanged"
    );
}
#[test]
#[ignore = "explicit offline original repair service and pure rules differential"]
fn r17c_original_repair_probe() {
    let file = std::path::PathBuf::from(
        std::env::var_os("R17C_CASES").expect("synthetic fixture required"),
    );
    let cases: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    if let Some(root) = std::env::var_os("R17C_CRASH_ROOT") {
        let root = std::path::PathBuf::from(root);
        assert_eq!(root.parent().unwrap(), std::env::temp_dir());
        assert!(
            root.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("aixkom-r17c-crash-")
        );
        let phase = std::env::var("R17C_CRASH_PHASE").unwrap();
        let c = &cases[0];
        let store = Store::open(&root.join("rust")).unwrap();
        if phase == "crash" {
            insert(
                &store,
                "crash",
                "prepared",
                req(),
                c["editor"]["prepare"].clone(),
            );
            store
                .batch_transaction(|tx| {
                    tx.replace_preference(
                        Some("lookup:100001"),
                        Some("douyin_accounts"),
                        &aixkom_qianchuan_library::dumps(&c["universe"]),
                    )
                })
                .unwrap();
        }
        let now = || 2e9;
        let reader = |_: &Value, _: &Value| Ok(c["snapshot"].clone());
        let service = Repairs {
            store: &store,
            now: &now,
            reader: &reader,
        };
        let mut config = c["editor"].clone();
        config["crash_after_claim"] = json!(phase == "crash");
        let editor = FixtureEditor {
            config: &config,
            calls: Default::default(),
            store: &store,
        };
        let reply = match phase.as_str() {
            "crash" | "confirm" => service.confirm("crash", &editor),
            "status" => service.status(Some("crash")),
            "reconcile" => service.reconcile("crash", &editor),
            _ => panic!("invalid crash phase"),
        };
        let report =
            json!({"reply":result(reply),"calls":*editor.calls.borrow(),"notifications":[]});
        std::fs::write(
            root.join(format!("rust-{phase}.json")),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
        return;
    }
    let mut output = vec![];
    for (index, c) in array(&cases).iter().enumerate() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        for row in array(&c["rows"]) {
            insert(
                &store,
                text(&row["ticket"]),
                text(&row["stage"]),
                row["request"].clone(),
                row["proof"].clone(),
            );
        }
        store
            .batch_transaction(|tx| {
                tx.replace_preference(
                    Some("lookup:100001"),
                    Some("douyin_accounts"),
                    &aixkom_qianchuan_library::dumps(&c["universe"]),
                )?;
                for r in array(&c["evidence"]) {
                    tx.remember_relation(
                        &aixkom_store::RelationCheckRow {
                            advertiser: SqlCell::Text("100001".into()),
                            product: SqlCell::Text("100002".into()),
                            target: SqlCell::Text("sample_b".into()),
                            captured: SqlCell::Real(r["captured"].as_f64().unwrap()),
                            options: SqlCell::Text(aixkom_qianchuan_library::dumps(&r["options"])),
                            reason: SqlCell::Text(text(&r["reason"]).into()),
                        },
                        false,
                    )?;
                }
                Ok(())
            })
            .unwrap();
        let now = || c["now"].as_f64().unwrap_or(2e9);
        let events = std::cell::RefCell::new(vec![]);
        let reader = |_: &Value, _: &Value| {
            events.borrow_mut().push(json!("read"));
            if let Some(e) = c["snapshot"]["error"].as_str() {
                Err(err(e))
            } else {
                Ok(c["snapshot"].clone())
            }
        };
        let service = Repairs {
            store: &store,
            now: &now,
            reader: &reader,
        };
        let editor = FixtureEditor {
            config: &c["editor"],
            calls: std::cell::RefCell::new(vec![]),
            store: &store,
        };
        let write = || {
            if c["denied"] == true {
                Err(err("当前版本未开启千川写入操作。"))
            } else {
                Ok(())
            }
        };
        let mut ticket = String::new();
        let mut results = vec![];
        for action in array(&c["actions"]) {
            let t = action["ticket"].as_str().unwrap_or(&ticket);
            let r = match text(&action["kind"]) {
                "prepare" => service.prepare(&c["request"], &editor, &write),
                "status" => service.status(if t.is_empty() { None } else { Some(t) }),
                "confirm" => service.confirm(t, &editor),
                "reconcile" => service.reconcile(t, &editor),
                "write" => service.write(t, text(&action["stage"]), text(&action["message"])),
                "request" => request(&c["request"], &c["universe"]),
                "plan_action" => Ok(json!(plan_action(&c["value"], c["separate"] == true))),
                "revalidate" => revalidate_repair(
                    &c["snapshot"],
                    &c["product"],
                    &c["selected"],
                    &c["option"],
                    c["start"].as_f64(),
                    now(),
                    &c["universe"],
                ),
                _ => panic!("unknown synthetic action"),
            };
            if let Ok(v) = &r
                && v["ticket_id"].is_string()
            {
                ticket = text(&v["ticket_id"]).into();
            }
            results.push(result(r));
        }
        if let Some(folder) = std::env::var_os("R17C_LEDGER_EXPORT") {
            let destination = std::path::PathBuf::from(folder).join(index.to_string());
            std::fs::create_dir_all(&destination).unwrap();
            for entry in std::fs::read_dir(root.path()).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_file() {
                    std::fs::copy(entry.path(), destination.join(entry.file_name())).unwrap();
                }
            }
        }
        output.push(json!({"results":results,"editor_calls":*editor.calls.borrow(),"reader_calls":*events.borrow(),"notifications":[]}));
    }
    std::fs::write(
        file.with_extension("rust.json"),
        serde_json::to_vec_pretty(&output).unwrap(),
    )
    .unwrap();
}
#[cfg(feature = "test-doubles")]
#[test]
#[ignore = "explicit original desktop wrapper with composed relation reader and editor"]
fn r17c_desktop_existing_probe() {
    let file = std::path::PathBuf::from(
        std::env::var_os("R17C_DESKTOP_CASES").expect("synthetic fixture required"),
    );
    let cases: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let mut output = vec![];
    for (index, c) in array(&cases).iter().enumerate() {
        let root = tempfile::tempdir().unwrap();
        let mut state = super::super::tests::isolated_state(root.path());
        state.registry.qianchuan_write_policy =
            super::super::qianchuan_write_policy::WritePolicy::offline_allowed();
        let profile = state.info.data_root.join("千川专用会话");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(
            profile.join("verified.json"),
            br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000}}"#,
        )
        .unwrap();
        let (factory, clock, host) =
            aixkom_dedicated_session::test_doubles::fixture(c["fixture"].clone());
        state
            .registry
            .dedicated
            .install_fixture(aixkom_dedicated_session::session::Session::new(
                profile, factory, clock,
            ));
        let _ = state
            .registry
            .notice
            .set(crate::notice::sink(state.info.data_root.clone()));
        let store = Store::open(&state.info.data_root.join("qianchuan")).unwrap();
        store
            .batch_transaction(|tx| {
                tx.replace_preference(
                    Some("lookup:100001"),
                    Some("douyin_accounts"),
                    &aixkom_qianchuan_library::dumps(&c["universe"]),
                )
            })
            .unwrap();
        let ctx = Context {
            state: &state,
            window: None,
        };
        let mut ticket = String::new();
        let mut results = vec![];
        for action in array(&c["actions"]) {
            let mut payload = action[1].clone();
            if payload["ticket_id"] == "$last" {
                payload["ticket_id"] = json!(ticket);
            }
            let r = serde_json::to_value(handle(&ctx, &[action[0].clone(), payload])).unwrap();
            if r["ok"] == true && r["data"]["ticket_id"].is_string() {
                ticket = text(&r["data"]["ticket_id"]).into();
            }
            results.push(r);
        }
        if let Some(folder) = std::env::var_os("R17C_LEDGER_EXPORT") {
            let destination = std::path::PathBuf::from(folder).join(index.to_string());
            std::fs::create_dir_all(&destination).unwrap();
            for entry in std::fs::read_dir(state.info.data_root.join("qianchuan")).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_file() {
                    std::fs::copy(entry.path(), destination.join(entry.file_name())).unwrap();
                }
            }
        }
        let notices = std::fs::read_to_string(state.info.data_root.join("r15a-notices.jsonl"))
            .unwrap_or_default();
        assert!(notices.is_empty());
        output.push(
            json!({"results":results,"calls":*host.calls.lock().unwrap(),"notifications":[]}),
        );
    }
    std::fs::write(
        file.with_extension("rust.json"),
        serde_json::to_vec_pretty(&output).unwrap(),
    )
    .unwrap();
}
