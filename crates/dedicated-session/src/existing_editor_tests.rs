use super::*;
fn req() -> Value {
    json!({"advertiser_id":"100001","product_id":"100002","plan_id":"200001","source_account_id":"sample_a","target_account_id":"sample_b"})
}
fn before() -> Value {
    json!({"state":"active","settings":{"roi":"2","budget":"100"},"products":{"100002":{"sample_a":{"videos":[],"images":[],"posts":[],"titles":[]}}}})
}
#[test]
fn exact_edit_identity_rejects_duplicates_copy_and_wrong_owner() {
    let r = req();
    let good = format!("{QC}{PRODUCT}?aavid=100001&adId=200001&type=edit");
    assert!(edit_url(&good, &r));
    for tail in [
        "&adId=200001",
        "&aavid=100001",
        "&mode=copy",
        "&draftId=1",
        "#plan_id=200001",
    ] {
        assert!(!edit_url(&(good.clone() + tail), &r));
    }
    assert!(!edit_url(&good.replace("100001", "100003"), &r));
}
#[test]
fn additive_proof_preserves_every_other_product_and_material_and_enforces_caps() {
    let mut b = before();
    b["products"]["100003"] = b["products"]["100002"].clone();
    let (a, ids) = changes(&b, &req(), &json!(["300002", "300001"])).unwrap();
    assert_eq!(ids, json!(["300001", "300002"]));
    assert_eq!(a["settings"], b["settings"]);
    assert_eq!(a["products"]["100003"], b["products"]["100003"]);
    let mut p = req();
    p.as_object_mut().unwrap().extend(json!({"before":b,"after":a,"available_video_ids":["300001","300002"],"added_video_ids":ids,"video_count":2,"already_present":false,"no_changes":false}).as_object().unwrap().clone());
    assert!(proof(&req(), &p).is_ok());
    p["after"]["settings"]["roi"] = json!("9");
    assert!(proof(&req(), &p).is_err());
    let many: Vec<_> = (0..501).map(|n| format!("{}", 300000 + n)).collect();
    assert_eq!(
        changes(&before(), &req(), &json!(many))
            .unwrap_err()
            .message,
        "追加后的单商品账号素材超过 500 条。"
    );
}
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
    let s = Session::new(root.path().into(), factory, clock);
    (root, s, host)
}
#[test]
fn editor_lease_retains_document_and_revoked_proof_never_regains_send_permission() {
    let (_root, s, host) = session(json!({}));
    let allow = || Ok(());
    s.with_existing_page(None, |p| {
        p.navigate(&format!("{QC}{PRODUCT}?aavid=100001&adId=200001&type=edit"))?;
        Ok(())
    })
    .unwrap();
    let navigations = host
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c[0] == "navigate" && c[1] == "business-editor")
        .count();
    s.with_existing_page(None, |p| {
        assert!(p.url()?.contains("adId=200001"));
        s.state
            .lock()
            .unwrap()
            .kinds
            .get_mut("qianchuan")
            .unwrap()
            .needs = true;
        assert!(p.url().is_err());
        s.state
            .lock()
            .unwrap()
            .kinds
            .get_mut("qianchuan")
            .unwrap()
            .needs = false;
        assert!(p.url().is_err());
        Ok(())
    })
    .unwrap_err();
    assert_eq!(
        host.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c[0] == "navigate" && c[1] == "business-editor")
            .count(),
        navigations
    );
    s.close();
    assert!(s.with_existing_editor(None, &allow, |_| Ok(())).is_err());
}
fn check(page: &ReaderPage<'_>) -> Result<Value> {
    let v=page.evaluate("()=>({tauri:typeof window.__TAURI_INTERNALS__,bridge:typeof window.__TAURI__,bridge_call:typeof window.bridge_call,pywebview:typeof window.pywebview,notices:window.__r17cNotices||0})",Value::Null)?;
    for key in ["tauri", "bridge", "bridge_call", "pywebview"] {
        assert_eq!(v[key], "undefined");
    }
    assert_eq!(v["notices"], 0);
    Ok(v)
}
#[test]
fn idle_editor_is_revoked_before_reverification_so_old_proof_cannot_send() {
    let (_root, s, _host) =
        session(json!({"evidence":{"qianchuan":{"business":true,"accounts":["100001"]}}}));
    s.with_existing_page(None, |page| {
        page.navigate(&format!("{QC}{PRODUCT}?aavid=100001&adId=200001&type=edit"))
    })
    .unwrap();
    // Invalidate while no lease command is running. Merely clearing needs after
    // verification must not resurrect the DOM/proof that existed before it.
    s.state
        .lock()
        .unwrap()
        .kinds
        .get_mut("qianchuan")
        .unwrap()
        .needs = true;
    assert_eq!(s.finish("qianchuan").unwrap()["ready"]["qianchuan"], true);
    let b = before();
    let (after, added) = changes(&b, &req(), &json!([])).unwrap();
    let mut p = req();
    p.as_object_mut().unwrap().extend(json!({"ready":true,"before":b,"after":after,"available_video_ids":[],"added_video_ids":added,"video_count":0,"already_present":false,"no_changes":false,"editor":[17003,"100001","200001","old-document"]}).as_object().unwrap().clone());
    let mut sends = 0;
    let allow = || Ok(());
    let reply = s
        .with_existing_editor(None, &allow, |e| {
            e.confirm(&req(), &p, &mut || {
                sends += 1;
                Ok(())
            })
        })
        .unwrap();
    assert_eq!(reply["status"], "changed");
    assert_eq!(sends, 0);
}
#[test]
#[ignore = "explicit offline original DOM editor and material transcript differential"]
fn r17c_original_editor_probe() {
    let file = std::path::PathBuf::from(
        std::env::var_os("R17C_EDITOR_CASES").expect("synthetic fixture required"),
    );
    let cases: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let mut output = vec![];
    for c in array(&cases) {
        let (_root, s, host) = session(c["fixture"].clone());
        let allow = || Ok(());
        let mut proof = Value::Null;
        let mut results = vec![];
        let mut saves = 0;
        for action in array(&c["actions"]) {
            let r = s.with_existing_editor(Some("100001"), &allow, |editor| match text(action) {
                "prepare" => {
                    proof = editor.prepare(&c["request"])?;
                    Ok(proof.clone())
                }
                "confirm" => editor.confirm(&c["request"], &proof, &mut || {
                    saves += 1;
                    Ok(())
                }),
                "inspect" => editor.inspect_saved(&c["request"], &proof),
                _ => panic!("unknown synthetic action"),
            });
            results.push(match r {
                Ok(v) => json!({"ok":true,"data":v}),
                Err(e) => json!({"ok":false,"error":e.message,"code":e.code,"kind":e.kind}),
            });
        }
        output.push(json!({"results":results,"calls":*host.calls.lock().unwrap(),"save_calls":saves,"notifications":[]}));
        s.close();
    }
    std::fs::write(
        file.with_extension("rust.json"),
        serde_json::to_vec_pretty(&output).unwrap(),
    )
    .unwrap();
}
#[test]
#[ignore = "explicit native editor probe; forced offline proxy and private root required"]
fn r17c_native_editor_probe() {
    let root = std::path::PathBuf::from(
        std::env::var_os("R17C_NATIVE_ROOT").expect("private root required"),
    );
    let proxy = std::env::var("R15A_AUDIT_PROXY_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let fixture = std::env::var("R15A_FIXTURE_PORT").unwrap().parse().unwrap();
    let evidence=crate::offline::probe_with(&root,proxy,fixture,|s|{
        s.finish("qianchuan")?;
        let allow=||Ok(());let request=req();
        let deny=||{let mut e=err("当前版本未开启千川写入操作。");e.evidence=Box::new(json!({"write_denied":true}));Err(e)};
        assert!(s.with_existing_editor(Some("100001"),&deny,|e|e.needs_add(&request))?);
        let (p,negative)=s.with_existing_page(None,|page|{
            let d=Dom::new(page,&request,"enter",&allow)?;
            page.evaluate("()=>{window.__r17cNotices=0;const N=window.Notification;if(typeof N==='function')window.Notification=new Proxy(N,{construct(){window.__r17cNotices++;throw new Error('blocked')},get(t,k){if(k==='requestPermission')return()=>{window.__r17cNotices++;return Promise.resolve('denied')};return Reflect.get(t,k)}});return true}",Value::Null)?;
            let initial=check(page)?;drop(d);
            let adapter=Existing {page,write:&allow};let p=adapter.prepare(&request)?;assert_eq!(p["ready"],true,"{p}");let prepared=check(page)?;
            // A relation/read worker must not navigate the editor surface.
            let address=page.url()?;s.with_page(PLANS,Some("100001"),|worker|{assert_ne!(worker.slot,page.slot);Ok(())})?;assert_eq!(page.url()?,address);
            Ok((p,json!({"initial":initial,"prepared":prepared})))
        })?;
        let mut saves=0;
        let denied=s.with_existing_editor(Some("100001"),&deny,|editor|editor.confirm(&request,&p,&mut ||{saves+=1;Ok(())}));
        assert_eq!(denied.unwrap_err().message,"当前版本未开启千川写入操作。");assert_eq!(saves,0);
        let confirmed=s.with_existing_editor(Some("100001"),&allow,|editor|editor.confirm(&request,&p,&mut ||{saves+=1;Ok(())}))?;
        assert_eq!(confirmed["confirmed"],true,"{confirmed}");assert_eq!(saves,1);
        let final_state=s.with_existing_page(None,|page|{
            let confirmed=check(page)?;let host=s.browser()?;let before=host.call("audit",page.slot,&Value::Null)?;
            let target="about:blank#r17c-external-denied";assert!(!crate::native::allowed(target));let address=page.url()?;
            page.evaluate("url=>{setTimeout(()=>location.assign(url),0);return true}",json!(target))?;
            let end=s.clock.mono()+3.0;let after=loop{let a=host.call("audit",page.slot,&Value::Null)?;if a["events"]["navigation_denied"].as_u64().unwrap_or(0)>before["events"]["navigation_denied"].as_u64().unwrap_or(0){break a;}assert!(s.clock.mono()<end);s.clock.sleep(0.02);};
            assert_eq!(page.url()?,address);assert_eq!(after["visible"],false);
            Ok(json!({"confirmed":confirmed,"after_denied":check(page)?,"denied_before":before["events"]["navigation_denied"],"denied_after":after["events"]["navigation_denied"],"address_unchanged":true}))
        })?;
        let recorded=match std::fs::read_to_string(root.join("r15a-notices.jsonl")) {Ok(v)=>v.lines().filter(|s|!s.trim().is_empty()).count(),Err(e) if e.kind()==std::io::ErrorKind::NotFound=>0,Err(e)=>return Err(e.into())};
        assert_eq!(recorded,0);
        Ok(json!({"editor":{"proof":p,"negative":negative,"final":final_state,"confirmed":confirmed,"save_calls":saves},"notifications":recorded}))
    }).unwrap();
    println!("{evidence}");
}
