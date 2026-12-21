use super::*;
fn session(
    config: Value,
) -> (
    tempfile::TempDir,
    Arc<Session>,
    Arc<crate::test_doubles::Fake>,
) {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("verified.json"),
        br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000}}"#,
    )
    .unwrap();
    let (factory, clock, host) = crate::test_doubles::fixture(config);
    let session = Session::new(root.path().into(), factory, clock);
    (root, session, host)
}
fn reply(result: Result<Value>) -> Value {
    match result {
        Ok(v) => json!({"ok":true,"data":v}),
        Err(e) => json!({"ok":false,"error":e.message,"code":e.code,"kind":e.kind}),
    }
}
#[test]
#[ignore = "explicit synthetic original-function comparison driver"]
fn r17b_original_form_probe() {
    let file = std::path::PathBuf::from(
        std::env::var_os("R17B_CASES").expect("synthetic fixture required"),
    );
    let cases: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let mut results = vec![];
    for c in array(&cases) {
        let (_root, s, host) = session(c["fixture"].clone());
        let allow = || Ok(());
        let r = match text(&c["kind"]) {
            "setting" => setting(&c["value"], "投放日预算").map(|v| json!(v)),
            "wanted" => wanted(&c["value"]).map(|v| json!(v)),
            "validate" => wanted(&c["ids"])
                .and_then(|ids| validate_accounts(&c["rows"], &ids))
                .map(|v| json!(v)),
            "options" => options(&c["value"])
                .map(|v| Value::Object(v.into_iter().map(|(k, v)| (k.into(), json!(v))).collect())),
            "assets" => super::super::materials::assets_from(&c["value"]),
            "row" => super::super::video::row_info(
                text(&c["text"]),
                &c["links"],
                "100002",
                "sample_a",
                c["bound_product"] == true,
                c["bound_author"] == true,
            )
            .map(|(id, m)| json!([id, m])),
            "ready" => s.verify_form(&c["payload"], &c["proof"], &allow),
            "off" => s.with_business(Purpose::Draft, "100002", Some("100001"), |page| {
                let mut d = Draft::new(page, "100002", &allow);
                d.set_switch(text(&c["key"]), false)
            }),
            _ => s.prepare_form(&c["payload"], &allow),
        };
        let result = reply(r);
        s.close();
        results.push(json!({"reply":result,"calls":host.calls.lock().unwrap().clone()}));
    }
    std::fs::write(
        file.with_extension("rust.json"),
        serde_json::to_vec_pretty(&results).unwrap(),
    )
    .unwrap();
}
#[test]
fn off_confirmation_denied_before_click_and_local_reads_remain_available() {
    for (key, op) in [
        ("auto_accounts", "confirm_auto_off"),
        ("smart_coupon", "confirm_coupon_off"),
    ] {
        let (_root, s, host) = session(
            json!({"ops":{"draft:switch_state":[{"value":true}],"draft:switch":[{"ok":true,"changed":true,"previous":true}],"draft:main_ready":[{"prompt_key":key,"overlay":"confirmation"}]}}),
        );
        let deny = || Err(err("当前版本未开启千川写入操作。"));
        let e = s
            .with_business(Purpose::Draft, "100002", None, |page| {
                Draft::new(page, "100002", &deny).set_switch(key, false)
            })
            .unwrap_err();
        assert_eq!(e.message, "当前版本未开启千川写入操作。");
        assert_eq!(e.evidence["write_denied"], true);
        assert!(!host.calls.lock().unwrap().iter().any(|r| r[2]["op"] == op));
        assert!(
            !host
                .calls
                .lock()
                .unwrap()
                .iter()
                .any(|r| r[2]["op"] == "switch")
        );
        s.with_business(Purpose::Draft, "100002", None, |page| {
            let mut d = Draft::new(page, "100002", &deny);
            d.pending_off = Some(key.into());
            assert_eq!(
                d.op(op, json!({"key":key,"previous":true,"val":false}))
                    .unwrap_err()
                    .message,
                "当前版本未开启千川写入操作。"
            );
            Ok(())
        })
        .unwrap();
    }
}
#[test]
fn leases_use_one_factory_keep_purposes_separate_and_revoke_old_proof() {
    let (_root, s, host) = session(json!({"ops":{}}));
    s.with_business(Purpose::Draft, "100002", None, |draft| {
        s.with_business(Purpose::Editor, "100003", None, |editor| {
            assert_ne!(draft.slot, editor.slot);
            assert!(draft.url()?.contains(PRODUCT));
            assert!(editor.url()?.contains(PRODUCT));
            Ok(())
        })?;
        s.state
            .lock()
            .unwrap()
            .kinds
            .get_mut("qianchuan")
            .unwrap()
            .needs = true;
        assert!(draft.check_cancelled().is_err());
        s.state
            .lock()
            .unwrap()
            .kinds
            .get_mut("qianchuan")
            .unwrap()
            .needs = false;
        assert!(draft.check_cancelled().is_err());
        Ok(())
    })
    .unwrap_err();
    assert_eq!(
        host.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r[0] == "navigate" && r[1] == "business-draft")
            .count(),
        1
    );
    s.close();
    assert!(
        s.with_business(Purpose::Draft, "100002", None, |_| Ok(()))
            .is_err()
    );
}
#[test]
fn validates_numbers_names_and_accounts_without_rounding() {
    assert_eq!(
        number(&json!("9999999999.99")),
        number(&json!("9999999999.990"))
    );
    assert_ne!(
        number(&json!("9999999999.99")),
        number(&json!("9999999999.98"))
    );
    assert_eq!(
        setting(&json!(true), "预算").unwrap_err().message,
        "预算须是正数，最多两位小数。"
    );
    assert!(wanted(&json!(["a", "a"])).is_err());
}
#[test]
#[ignore = "native private-profile probe; forced R15a offline ports required before any runtime"]
fn r17b_native_form_probe() {
    let root = std::path::PathBuf::from(
        std::env::var_os("R17B_NATIVE_ROOT").expect("private root required"),
    );
    let proxy = std::env::var("R15A_AUDIT_PROXY_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let port = std::env::var("R15A_FIXTURE_PORT").unwrap().parse().unwrap();
    let result=crate::offline::probe_with(&root,proxy,port,|s|{
        s.finish("qianchuan")?;
        let allow=||Ok(());let deny=||Err(err("当前版本未开启千川写入操作。"));
        let actual=s.with_business(Purpose::Draft,"100002",Some("100001"),|page|{
            let mut d=Draft::new(page,"100002",&allow);
            let ipc=arm_notice_counter_and_check_bridge(page)?;
            d.set_switch("auto_accounts",false)?;
            {let mut denied=Draft::new(page,"100002",&deny);assert_eq!(denied.set_switch("smart_coupon",false).unwrap_err().message,"当前版本未开启千川写入操作。");}
            let before=page.evaluate("()=>window.events",Value::Null)?;assert_eq!(before,json!(["auto-toggle","auto-confirm"]));
            d.set_switch("smart_coupon",false)?;
            assert_eq!(d.op("field",json!({"key":"budget","val":"120"}))?["ok"],true);
            let settings=d.op("settings",json!({}))?;assert_eq!(settings["budget"],"120");assert_eq!(settings["auto_accounts"],false);assert_eq!(settings["smart_coupon"],false);
            let authors=json!([{"id":"sample_a","name":"合成号","mall":true,"selected":true}]);
            let video=super::super::materials::Materials::new(&mut d,&authors[0],array(&authors))?.videos(false,None)?;
            assert_eq!(video["count"],0);assert_eq!(video["added"],0);
            let events=page.evaluate("()=>window.events",Value::Null)?;
            let editor_negative=s.with_business(Purpose::Editor,"100003",Some("100001"),|editor|{
                assert_ne!(page.slot,editor.slot);
                assert_eq!(page.evaluate("()=>window.events",Value::Null)?,events);
                let initial=arm_notice_counter_and_check_bridge(editor)?;
                let navigation=assert_denied_navigation_keeps_bridge_absent(editor)?;
                let final_state=check_bridge_and_notices(editor)?;
                Ok(json!({"initial":initial,"navigation":navigation,"final":final_state}))
            })?;
            let draft_navigation=assert_denied_navigation_keeps_bridge_absent(page)?;
            let final_ipc=check_bridge_and_notices(page)?;
            Ok(json!({"settings":settings,"videos":video,"events":events,"ipc":ipc,"final_ipc":final_ipc,"draft_navigation":draft_navigation,"editor_negative":editor_negative}))
        })?;
        // This crate has no application NoticeSink. Check its private journal as
        // well as the renderer notification API counters above; never show a toast.
        let journal=root.join("r15a-notices.jsonl");
        let recorded_notices=match std::fs::read_to_string(&journal){Ok(v)=>v.lines().filter(|s|!s.trim().is_empty()).count(),Err(e) if e.kind()==std::io::ErrorKind::NotFound=>0,Err(e)=>return Err(e.into())};
        assert_eq!(recorded_notices,0);
        Ok(json!({"form":actual,"recorded_notice_count":recorded_notices}))
    }).unwrap();
    println!("{result}");
}

fn arm_notice_counter_and_check_bridge(page: &ReaderPage<'_>) -> Result<Value> {
    page.evaluate(
        "()=>{window.__r17bNoticeRequests=0;const N=window.Notification;if(typeof N==='function'){window.Notification=new Proxy(N,{construct(){window.__r17bNoticeRequests++;throw new Error('offline notification blocked')},get(target,key){if(key==='requestPermission')return()=>{window.__r17bNoticeRequests++;return Promise.resolve('denied')};return Reflect.get(target,key)}})}return true}",
        Value::Null,
    )?;
    check_bridge_and_notices(page)
}

fn check_bridge_and_notices(page: &ReaderPage<'_>) -> Result<Value> {
    let state=page.evaluate("()=>({tauri:typeof window.__TAURI_INTERNALS__,bridge:typeof window.__TAURI__,bridge_call:typeof window.bridge_call,pywebview:typeof window.pywebview,notification_requests:window.__r17bNoticeRequests,notification_permission:typeof Notification==='function'?Notification.permission:'unavailable'})",Value::Null)?;
    for key in ["tauri", "bridge", "bridge_call", "pywebview"] {
        assert_eq!(state[key], "undefined", "{} {key}", page.slot);
    }
    assert_eq!(state["notification_requests"], 0, "{}", page.slot);
    assert_ne!(state["notification_permission"], "granted", "{}", page.slot);
    Ok(state)
}

fn assert_denied_navigation_keeps_bridge_absent(page: &ReaderPage<'_>) -> Result<Value> {
    let rejected = "about:blank#r17b-external-denied";
    assert!(!crate::native::allowed(rejected));
    let address = page.url()?;
    let host = page.session.browser()?;
    let before = host.call("audit", page.slot, &Value::Null)?;
    let before_count = before["events"]["navigation_denied"]
        .as_u64()
        .unwrap_or_default();
    // Match R15a's rejected about:blank-fragment probe. It is outside the
    // business origin and cannot initiate HTTP/DNS, even before cancellation.
    page.evaluate(
        "url=>{setTimeout(()=>location.assign(url),0);return true}",
        json!(rejected),
    )?;
    let end = page.session.clock.mono() + 3.0;
    let after = loop {
        let value = host.call("audit", page.slot, &Value::Null)?;
        if value["events"]["navigation_denied"]
            .as_u64()
            .unwrap_or_default()
            > before_count
        {
            break value;
        }
        assert!(
            page.session.clock.mono() < end,
            "{}: NavigationStarting did not reject external navigation",
            page.slot
        );
        page.session.clock.sleep(0.02);
    };
    assert_eq!(
        page.url()?,
        address,
        "{}: rejected navigation changed the document",
        page.slot
    );
    let state = check_bridge_and_notices(page)?;
    assert_eq!(after["visible"], false);
    Ok(
        json!({"slot":page.slot,"target":rejected,"address_unchanged":true,"denied_before":before_count,"denied_after":after["events"]["navigation_denied"],"ipc_after":state,"visible":after["visible"]}),
    )
}
