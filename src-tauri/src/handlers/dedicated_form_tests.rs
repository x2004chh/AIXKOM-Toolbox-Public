use super::*;
#[cfg(feature = "test-doubles")]
fn fixture_state(
    root: &std::path::Path,
    config: Value,
) -> (
    crate::ShellState,
    std::sync::Arc<aixkom_dedicated_session::test_doubles::Fake>,
) {
    let mut state = super::super::tests::isolated_state(root);
    state.registry.qianchuan_write_policy =
        super::super::qianchuan_write_policy::WritePolicy::offline_allowed();
    let profile = state.info.data_root.join("千川专用会话");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(
        profile.join("verified.json"),
        br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000}}"#,
    )
    .unwrap();
    let (factory, clock, host) = aixkom_dedicated_session::test_doubles::fixture(config);
    state
        .registry
        .dedicated
        .install_fixture(aixkom_dedicated_session::session::Session::new(
            profile, factory, clock,
        ));
    (state, host)
}
#[cfg(feature = "test-doubles")]
fn snapshot(root: &std::path::Path) -> Value {
    if !root.join("qianchuan").exists() {
        return json!({"receipts":[],"tables":{}});
    }
    let store = aixkom_store::Store::open(&root.join("qianchuan")).unwrap();
    let receipts = super::super::dedicated_receipts::Receipts { store: &store }
        .status()
        .unwrap();
    let mut tables = json!({});
    store
        .read_snapshot(|r| {
            for t in aixkom_store::BatchTable::ALL {
                let rows = r
                    .batch_keys(*t)?
                    .into_iter()
                    .map(|k| r.batch_row(*t, &k))
                    .collect::<aixkom_store::Result<Vec<_>>>()?;
                tables[t.name()] = json!(rows);
            }
            Ok(())
        })
        .unwrap();
    json!({"receipts":receipts["rows"],"tables":tables})
}
#[cfg(feature = "test-doubles")]
#[test]
#[ignore = "explicit original desktop wrapper and synthetic ledger comparison"]
fn r17b_desktop_form_probe() {
    let file = std::path::PathBuf::from(std::env::var_os("R17B_DESKTOP_CASES").unwrap());
    let cases: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let mut out = vec![];
    for (index, c) in cases.as_array().unwrap().iter().enumerate() {
        let root = tempfile::tempdir().unwrap();
        let (mut state, host) = fixture_state(root.path(), c["fixture"].clone());
        if c["denied"] == true {
            state.registry.qianchuan_write_policy = Default::default();
        }
        if c["nonempty"] == true {
            use aixkom_store::{ReceiptInsert, SqlCell};
            let store = aixkom_store::Store::open(&state.info.data_root.join("qianchuan")).unwrap();
            store
                .batch_transaction(|tx| {
                    tx.insert_receipt(&ReceiptInsert {
                        account: SqlCell::Text("100001".into()),
                        product: SqlCell::Text("100002".into()),
                        name: SqlCell::Text("loose".into()),
                        authors: SqlCell::Text("[\"sample_a\"]".into()),
                        created: SqlCell::Real(2e9 - 100.0),
                        stage: SqlCell::Text("waiting".into()),
                        message: SqlCell::Text(
                            "已记录无视频草稿，等待官方发布后的新计划 ID".into(),
                        ),
                    })?;
                    tx.insert_plan_name_if_absent("loose", "合成名称")?;
                    Ok(())
                })
                .unwrap();
        }
        if c["api"] == true {
            use aixkom_store::{CreationRow, SqlCell};
            let store = aixkom_store::Store::open(&state.info.data_root.join("qianchuan")).unwrap();
            store
                .batch_transaction(|tx| {
                    tx.insert_api_creation(&CreationRow {
                        account: SqlCell::Text("100001".into()),
                        product: SqlCell::Text("100002".into()),
                        name: SqlCell::Text("synthetic-api".into()),
                        plan: SqlCell::Null,
                        stage: SqlCell::Text("unknown".into()),
                        pause: SqlCell::Integer(0),
                    })
                })
                .unwrap();
        }
        let ctx = Context {
            state: &state,
            window: None,
        };
        let result = serde_json::to_value(handle(&ctx, &[c["payload"].clone()])).unwrap();
        if let Some(export) = std::env::var_os("R17B_LEDGER_EXPORT") {
            let destination = std::path::PathBuf::from(export).join(index.to_string());
            std::fs::create_dir_all(&destination).unwrap();
            for name in [
                "toolbox-rust.sqlite3",
                "toolbox-rust.sqlite3-wal",
                "toolbox-rust.sqlite3-shm",
            ] {
                let source = state.info.data_root.join("qianchuan").join(name);
                if source.is_file() {
                    std::fs::copy(source, destination.join(name)).unwrap();
                }
            }
        }
        out.push(json!({"reply":result,"snapshot":snapshot(&state.info.data_root),"calls":host.calls.lock().unwrap().clone(),"notice_count":0}));
    }
    std::fs::write(
        file.with_extension("rust.json"),
        serde_json::to_vec_pretty(&out).unwrap(),
    )
    .unwrap();
}
#[cfg(not(feature = "test-doubles"))]
#[test]
fn default_test_draft_lease_blocks_at_provider_factory() {
    let temp = tempfile::tempdir().unwrap();
    let state = super::super::tests::isolated_state(temp.path());
    let ctx = Context {
        state: &state,
        window: None,
    };
    let reply = serde_json::to_value(handle(
        &ctx,
        &[json!({"product_id":"100002","phase":"accounts","expected_account_id":"100001"})],
    ))
    .unwrap();
    assert_eq!(reply["error"], "测试构建禁止启动原生专用会话。");
    assert_eq!(reply["diagnostic"]["stage"], "核对计划草稿");
    assert_eq!(reply["diagnostic"]["write_state"], "none");
    let profile = state.info.data_root.join("千川专用会话");
    assert!(!profile.join("session.lock").exists());
    assert!(!profile.join("webview").exists());
    assert!(!state.info.data_root.join("qianchuan").exists());
}
#[test]
fn naming_uses_existing_groups_and_removes_external_names() {
    let p = json!({"phase":"apply","product_id":"100002","author_ids":["sample_a"],"independent_account_ids":["sample_a"],"plan_name":"external","receipt_key":"external","naming":{"products":[{"id":"100002","product_code":"样品"}],"naming_date":"2026-12-12"}});
    let (r, t) = request(&p, 0.0).unwrap();
    assert!(!t);
    assert_eq!(r["plan_name"], "样品 26.12.12 @sample_a");
    assert!(r.get("receipt_key").is_none());
    let (_, t) = request(
        &json!({"phase":"apply","product_id":"100002","pause_when_empty":1}),
        0.0,
    )
    .unwrap();
    assert!(!t);
}
#[cfg(feature = "test-doubles")]
#[test]
fn denied_form_switch_has_no_ledger_write_or_platform_click() {
    let row = json!({"id":"sample_a","name":"合成号","eligible":true,"mall":true,"selected":true});
    let config = json!({"ops":{"accounts:state":[{"hasMain":true,"onlyOne":true,"accounts":true}],"accounts:read":[{"page":1,"total":1,"selected":1,"records":[row],"filtered":false,"empty":false,"next":false}],"draft:scope":[{"labels":[]}],"draft:accept":[{"ok":true}],"draft:main_ready":[{"ok":true}],"draft:switch_state":[{"value":true}]}});
    let root = tempfile::tempdir().unwrap();
    let (mut state, host) = fixture_state(root.path(), config);
    state.registry.qianchuan_write_policy = Default::default();
    let ctx = Context {
        state: &state,
        window: None,
    };
    let result=serde_json::to_value(handle(&ctx,&[json!({"phase":"apply","product_id":"100002","expected_account_id":"100001","account_ids":["sample_a"],"budget":"100","roi":"2","pause_when_empty":true})])).unwrap();
    assert_eq!(result["error"], "当前版本未开启千川写入操作。");
    assert_eq!(result["diagnostic"]["stage"], "核对计划草稿");
    assert_eq!(result["diagnostic"]["write_state"], "none");
    assert!(!state.info.data_root.join("qianchuan").exists());
    assert!(!host.calls.lock().unwrap().iter().any(|r| {
        [
            "switch",
            "confirm_auto_off",
            "confirm_coupon_off",
            "publish",
        ]
        .contains(&r[2]["op"].as_str().unwrap_or_default())
    }));
}
