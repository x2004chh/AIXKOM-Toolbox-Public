//! Non-production preflight exercising the shipping STA host, never a visible panel.
use crate::native;
use serde_json::{Value, json};
use std::{io::Write, path::Path, sync::Arc, time::Duration};

pub fn arguments(proxy: u16) -> String {
    format!(
        "--proxy-server=http://127.0.0.1:{proxy} --proxy-bypass-list=<-loopback> --host-resolver-rules=\"MAP * ~NOTFOUND , EXCLUDE 127.0.0.1\" --disable-background-networking --disable-component-update --disable-sync --no-pings --disable-domain-reliability --force-webrtc-ip-handling-policy=disable_non_proxied_udp --disable-features=DnsOverHttps"
    )
}

pub fn probe(root: &Path, proxy: u16, fixture: u16) -> Result<Value, Box<dyn std::error::Error>> {
    probe_with(root, proxy, fixture, |_| Ok(Value::Null))
}
pub fn probe_with(
    root: &Path,
    proxy: u16,
    fixture: u16,
    extra: impl FnOnce(&Arc<crate::session::Session>) -> Result<Value, Box<dyn std::error::Error>>,
) -> Result<Value, Box<dyn std::error::Error>> {
    if std::env::var("R15A_AUDIT_PROXY_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        != Some(proxy)
        || std::env::var("R15A_FIXTURE_PORT")
            .ok()
            .and_then(|v| v.parse().ok())
            != Some(fixture)
    {
        return Err("runner must supply matching port environment".into());
    }
    let host = native::create(root, Arc::new(|_| {}))?;
    struct Close(Arc<dyn crate::session::Host>);
    impl Drop for Close {
        fn drop(&mut self) {
            self.0.close();
        }
    }
    let _close = Close(host.clone());
    let info = host.call("audit", "verify-catalog", &Value::Null)?;
    if info["options_readback"] != arguments(proxy)
        || info["disabled_settings"] != json!([false, false, false, false])
        || info["visible"] != false
    {
        return Err("runtime settings readback mismatch".into());
    }
    println!(
        "{}",
        json!({"stage":"runtime","browser_pid":info["browser_pid"],"options_readback":info["options_readback"],"reputation_checking":false})
    );
    std::io::stdout().flush()?;
    let mut acknowledgement = String::new();
    std::io::stdin().read_line(&mut acknowledgement)?;
    if acknowledgement.trim() != "audit-ready" {
        return Err("runner did not confirm effective arguments".into());
    }
    host.call(
        "navigate",
        "verify-catalog",
        &json!(format!("http://127.0.0.1:{fixture}/attack")),
    )?;
    let function = "()=>({ran:document.title==='attack',tauri:typeof window.__TAURI_INTERNALS__,bridge:typeof window.__TAURI__,host:typeof window.chrome?.webview?.hostObjects,attempts:window.attempts})";
    let mut result = Value::Null;
    for _ in 0..100 {
        result = host.call(
            "evaluate",
            "verify-catalog",
            &json!({"function":function,"args":null}),
        )?;
        if result["attempts"].as_array().is_some_and(|a| a.len() == 4) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let host_rejected = result["attempts"]
        .as_array()
        .is_some_and(|a| a.iter().any(|v| v[0] == "host" && v[1] == "rejected"));
    if result["ran"] != true
        || result["tauri"] != "undefined"
        || result["bridge"] != "undefined"
        || !host_rejected
    {
        return Err(format!("IPC isolation probe failed: {result}").into());
    }
    std::thread::sleep(Duration::from_secs(12));
    let final_state = host.call("audit", "verify-catalog", &Value::Null)?;
    if final_state["visible"] != false {
        return Err("host created visible window".into());
    }
    let probes=host.call("evaluate","verify-catalog",&json!({"function":"()=>({permission:window.permissionProbe,frame:window.frameProbe})","args":null}))?;
    // Chromium may suspend geolocation requests on a hidden document before raising
    // PermissionRequested. Denial for that event is separately exercised by the sink test.
    if (probes["permission"] != "denied" && probes["permission"] != "pending")
        || probes["frame"] != "undefined:undefined"
        || final_state["events"]["navigation_denied"]
            .as_u64()
            .unwrap_or_default()
            == 0
        || final_state["events"]["popup_handled"]
            .as_u64()
            .unwrap_or_default()
            == 0
    {
        return Err(format!("hidden event probe failed: {probes}, {final_state}").into());
    }
    let shared = host.clone();
    let session = crate::session::Session::new(
        root.to_owned(),
        Arc::new(move |_, _| Ok(shared.clone())),
        Arc::new(crate::session::RealClock::default()),
    );
    session.finish("catalog")?;
    let catalog = session.catalog()?;
    if catalog
        != json!({"items":[{"id":"100001","name":"裤子","product_code":"8205"}],"total":1,"complete":true,"source":"工具箱专用抖店 · 售卖中"})
    {
        return Err(format!("native catalog failed: {catalog}").into());
    }
    let readers = extra(&session)?;
    let after = host.call("audit", "worker", &Value::Null)?;
    if after["visible"] != false {
        return Err("reader surface became visible".into());
    }
    session.close();
    Ok(
        json!({"options_readback":info["options_readback"],"browser_pid":info["browser_pid"],"ipc":result,"visible":false,"probes":probes,"events":final_state["events"],"catalog":catalog,"readers":readers}),
    )
}
