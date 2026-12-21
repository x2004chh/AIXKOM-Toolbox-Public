use super::{Context, Handler};
use aixkom_contracts::{BridgeErrorCode, BridgeReply};
#[cfg(any(test, feature = "test-doubles"))]
use aixkom_qianchuan_http::Ctx;
use aixkom_qianchuan_http::LatestRead;
use serde_json::{Value, json};
#[cfg(any(test, feature = "test-doubles"))]
use std::sync::OnceLock;
use std::sync::{Arc, Mutex};

pub(crate) const METHODS: &[(&str, Handler)] = &[
    ("qianchuan", read),
    ("qianchuan_batch_accounts", batch),
    ("qianchuan_lookup_settings", settings),
    ("choose_qianchuan_product_file", product_file),
    ("compare_qianchuan_plan_file", plan_file),
    ("qianchuan_local_oauth", oauth),
];

pub(super) fn clock() -> aixkom_qianchuan_library::Clock {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    aixkom_qianchuan_library::Clock {
        seconds: now.as_secs() as i64,
        micros: now.as_micros() as i64,
    }
}
fn local_store(context: &Context<'_>) -> Result<aixkom_store::Store, String> {
    aixkom_store::Store::open(&context.state.info.data_root.join("qianchuan"))
        .map_err(|e| e.to_string())
}
fn settings(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    let [Value::String(action), data] = args else {
        return super::invalid("千川读取参数无效。");
    };
    let action = if action == "refresh_codes" {
        let reply = (super::doudian::METHODS[0].1)(context, &[json!(true)]);
        if serde_json::to_value(&reply)
            .ok()
            .is_none_or(|v| v["ok"] != true)
        {
            return reply;
        }
        "codes"
    } else {
        action.as_str()
    };
    let result = local_store(context).and_then(|store| {
        aixkom_qianchuan_library::dispatch(&store, action, data, clock())
            .map_err(|e| aixkom_qianchuan_library::error_message(&e))
    });
    match result {
        Ok(data) => BridgeReply::success(data),
        Err(e) => super::invalid(&e),
    }
}
pub(super) fn file_choice(context: &Context<'_>, plan: bool) -> Option<std::path::PathBuf> {
    #[cfg(feature = "test-doubles")]
    if context.window.is_none() {
        return tauri_plugin_aixkom_assets::test_doubles::qianchuan_choice(
            &context.state.info.data_root.join("desktop-test-doubles"),
            plan,
        );
    }
    context
        .window
        .and_then(|w| tauri_plugin_aixkom_assets::pick_qianchuan_file(w, plan))
}
fn import_error(message: &str, payload: &Value) -> BridgeReply {
    use aixkom_qianchuan_http::errors::{Evidence, WriteState, diagnostic};
    let message = message.strip_prefix("ValueError: ").unwrap_or(message);
    let detail = diagnostic(
        &Evidence {
            message,
            ..Default::default()
        },
        "import",
        payload,
        WriteState::None,
    );
    let reason = detail["reason"].as_str().unwrap_or(message).to_owned();
    BridgeReply::failure(BridgeErrorCode::InvalidArgs, &reason, Some(detail))
}
fn product_file(context: &Context<'_>, _: &[Value]) -> BridgeReply {
    let Some(path) = file_choice(context, false) else {
        return BridgeReply::success(Value::Null);
    };
    match aixkom_qianchuan_library::import::products(&path.to_string_lossy()) {
        Ok(data) => BridgeReply::success(data),
        Err(e) => import_error(&e, &Value::Null),
    }
}
fn plan_file(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    let payload = args.first().unwrap_or(&Value::Null);
    if !payload["shop_products"]
        .as_array()
        .is_some_and(|a| !a.is_empty())
    {
        return import_error("请先读取或导入本店的在售商品。", payload);
    }
    let Some(path) = file_choice(context, true) else {
        return BridgeReply::success(Value::Null);
    };
    let result = local_store(context).and_then(|store| {
        aixkom_qianchuan_library::import::review(
            &store,
            &path.to_string_lossy(),
            payload,
            clock(),
            false,
        )
    });
    match result {
        Ok(data) => BridgeReply::success(data),
        Err(e) => import_error(&e, payload),
    }
}
#[derive(Default)]
pub(crate) struct Qianchuan {
    // R16 installs a trusted, advertiser-bound context. Never accept credentials
    // or advertiser selection from bridge arguments to construct a context.
    #[cfg(any(test, feature = "test-doubles"))]
    pub session: OnceLock<Ctx>,
    latest: Arc<LatestRead>,
    engine: Arc<Mutex<Option<Arc<super::qianchuan_oauth::Engine>>>>,
}
impl Qianchuan {
    pub(super) fn engine(
        &self,
        root: &std::path::Path,
    ) -> Result<Arc<super::qianchuan_oauth::Engine>, String> {
        let mut slot = self.engine.lock().unwrap();
        if let Some(e) = slot.as_ref() {
            return Ok(e.clone());
        }
        let engine = Arc::new(super::qianchuan_oauth::Engine::new(
            root,
            self.latest_reads(),
        )?);
        *slot = Some(engine.clone());
        Ok(engine)
    }
    /// Snapshot of the committed API connection only. R15b will wire this as a resume hint.
    #[allow(dead_code)]
    pub(super) fn primary_advertiser(&self) -> String {
        self.engine
            .lock()
            .unwrap()
            .as_ref()
            .map(|e| e.primary())
            .unwrap_or_default()
    }
    pub(super) fn primary_provider(&self) -> Arc<dyn Fn() -> Option<String> + Send + Sync> {
        let slot = self.engine.clone();
        Arc::new(move || {
            slot.lock()
                .unwrap()
                .as_ref()
                .and_then(|engine| engine.primary_provider()())
        })
    }
    pub(super) fn lookup_plans_read(
        &self,
        root: &std::path::Path,
        p: &Value,
    ) -> Result<Value, aixkom_qianchuan_http::http::Error> {
        let engine = self
            .engine(root)
            .map_err(|message| aixkom_qianchuan_http::http::Error {
                category: "platform",
                message,
                status: None,
                business_code: None,
                retry_after: None,
                request_id: None,
            })?;
        engine.lookup_plans_read(p)
    }
    pub(super) fn set_web_reader(
        &self,
        root: &std::path::Path,
        reader: Option<Arc<dyn aixkom_qianchuan_http::jobs::WebRosterReader>>,
    ) -> Result<(), String> {
        self.engine(root)?.set_web_reader(reader);
        Ok(())
    }
    pub(super) fn latest_reads(&self) -> Arc<LatestRead> {
        self.latest.clone()
    }
    #[cfg(any(test, feature = "test-doubles"))]
    fn call(&self, method: &str, args: &[Value]) -> BridgeReply {
        let (action, payload) = match args {
            [Value::String(action)] | [Value::String(action), Value::Null] => {
                (action.as_str(), &Value::Null)
            }
            [Value::String(action), payload @ Value::Object(_)] => (action.as_str(), payload),
            _ => return super::invalid("千川读取参数无效。"),
        };
        if method == "qianchuan_batch_accounts" && payload["read_mode"] == "web" {
            return super::doudian::not_ready("accounts", payload, false);
        }
        let Some(ctx) = self.session.get() else {
            if method == "qianchuan" {
                if action == "status" {
                    return BridgeReply::success(
                        json!({"connected":false,"advertiser_id":"","shop_catalog_enabled":false,"palette":"orange","template":null,"compare_ids":[]}),
                    );
                }
                return BridgeReply::failure(
                    BridgeErrorCode::Busy,
                    "请先连接已授权的千川账户。",
                    None,
                );
            }
            if action == "status" && payload["job_id"].as_str().is_none_or(str::is_empty) {
                return BridgeReply::success(
                    json!({"job_id":"","state":"idle","processed":0,"total":0,"advertiser_id":"","cancel_requested":false,"rows":[],"accounts":[],"account_ids":[],"retry_product_ids":[],"attempt":0,"cached_count":0,"legacy_count":0,"attempt_count":0,"read_count":0,"remaining_count":0,"undispatched_count":0}),
                );
            }
            return super::doudian::not_ready("accounts", payload, false);
        };
        let pane = match (method, action) {
            ("qianchuan", "scan") => Some("scan"),
            ("qianchuan", "lookup" | "lookup_plans") => Some("lookup"),
            _ => None,
        };
        let sequence = pane.map(|pane| (pane, self.latest.begin(pane)));
        let reply = aixkom_qianchuan_http::handle(method, args, ctx);
        match sequence {
            Some((pane, seq)) => self.latest.finish(pane, seq, || reply.with_query_seq(seq)),
            None => reply,
        }
    }
    #[cfg(feature = "test-doubles")]
    fn fixture(&self, root: &std::path::Path) -> Result<(), String> {
        let Some(port) = std::env::var("R09W_LOOPBACK_PORT").ok() else {
            return Ok(());
        };
        if self.session.get().is_some() {
            return Ok(());
        }
        struct Token;
        impl aixkom_qianchuan_http::http::TokenProvider for Token {
            fn current(&self, _: &str) -> Result<String, String> {
                Ok("fixture-only".into())
            }
            fn invalidate(&self, _: &str, _: &str) {}
        }
        let reader = aixkom_qianchuan_http::http::Reader::loopback(
            "100001",
            Arc::new(Token),
            port.parse().map_err(|_| "回环端口无效。")?,
            std::time::Duration::from_secs(5),
        )
        .map_err(|e| e.message)?;
        let store = aixkom_store::Store::open(&root.join("r09-loopback"))
            .map_err(|_| "回环存储不可用。")?;
        let ctx = Ctx::new(
            reader,
            Arc::new(store),
            "a".repeat(64),
            self.latest.clone(),
            vec![json!({"id":"sample1","name":"样例","official_name":"","verified_name":true})],
        )
        .map_err(|e| e.message)?;
        let _ = self.session.set(ctx);
        Ok(())
    }
}
fn dispatch(context: &Context<'_>, method: &str, args: &[Value]) -> BridgeReply {
    #[cfg(feature = "test-doubles")]
    if let Err(message) = context
        .state
        .registry
        .qianchuan
        .fixture(&context.state.info.data_root)
    {
        return super::invalid(&message);
    }
    #[cfg(feature = "test-doubles")]
    if std::env::var_os("R09W_LOOPBACK_PORT").is_some() {
        return context.state.registry.qianchuan.call(method, args);
    }
    if method == "qianchuan_batch_accounts"
        && let [Value::String(_), payload] = args
        && !payload.is_null()
        && !payload.is_object()
    {
        return super::qianchuan_oauth::batch_error("批量读取参数无效。", payload);
    }
    let (action, payload) = match args {
        [Value::String(action)] | [Value::String(action), Value::Null] => {
            (action.as_str(), &Value::Null)
        }
        [Value::String(action), payload @ Value::Object(_)] => (action.as_str(), payload),
        _ => return super::invalid("千川读取参数无效。"),
    };
    if method == "qianchuan_batch_accounts" && payload["read_mode"] != "api" {
        let legacy = super::dedicated_legacy::LegacyReader {
            root: context.state.info.data_root.join("qianchuan"),
        };
        if let Err(error) = context.state.registry.set_qianchuan_legacy_roster_reader(
            &context.state.info.data_root,
            Some(Arc::new(legacy)),
        ) {
            return super::qianchuan_oauth::batch_error(&error, payload);
        }
        let reader = super::dedicated_roster::WebRoster {
            session: super::dedicated_session::provider(context),
            root: context.state.info.data_root.clone(),
        };
        if let Err(error) = context
            .state
            .registry
            .set_qianchuan_web_roster_reader(&context.state.info.data_root, Some(Arc::new(reader)))
        {
            return super::qianchuan_oauth::batch_error(&error, payload);
        }
    }
    let engine = match context
        .state
        .registry
        .qianchuan
        .engine(&context.state.info.data_root)
    {
        Ok(e) => e,
        Err(e) => return super::invalid(&e),
    };
    if method == "qianchuan_local_oauth" {
        engine.oauth(action, payload)
    } else {
        let notice = context.state.registry.notice.get().cloned();
        engine.dispatch(method, action, payload, &|title, message| {
            if let Some(sink) = &notice {
                sink.notify(title, message);
            }
        })
    }
}
fn oauth(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    dispatch(context, "qianchuan_local_oauth", args)
}
fn read(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    dispatch(context, "qianchuan", args)
}
fn batch(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    dispatch(context, "qianchuan_batch_accounts", args)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_methods_cancel_validate_and_refresh_without_session() {
        let root = tempfile::tempdir().unwrap();
        let state = super::super::tests::isolated_state(root.path());
        let context = Context {
            state: &state,
            window: None,
        };
        assert_eq!(
            serde_json::to_value(product_file(&context, &[])).unwrap(),
            json!({"ok":true,"data":null})
        );
        assert_eq!(
            serde_json::to_value(plan_file(
                &context,
                &[json!({"shop_products":[{"id":"100001"}]})]
            ))
            .unwrap(),
            json!({"ok":true,"data":null})
        );
        let invalid = serde_json::to_value(plan_file(&context, &[json!({})])).unwrap();
        assert_eq!(invalid["ok"], false);
        assert_eq!(invalid["diagnostic"]["stage"], "读取商品或计划表");
        let actual = serde_json::to_value(settings(
            &context,
            &[json!("refresh_codes"), json!({"owner":"100001"})],
        ))
        .unwrap();
        let expected: Value =
            serde_json::from_str(include_str!("../../../migration/r09w/unready.json")).unwrap();
        assert_eq!(actual, expected["read_doudian_workbench"]);
        assert_eq!(
            serde_json::to_value(settings(
                &context,
                &[json!("load"), json!({"owner":"100001"})]
            ))
            .unwrap()["ok"],
            true
        );
    }
    #[test]
    fn parameters_status_and_missing_api_session() {
        let ctx = Qianchuan::default();
        let call = |args: &[Value]| serde_json::to_value(ctx.call("qianchuan", args)).unwrap();
        assert_eq!(call(&[json!(1)])["code"], "invalid_args");
        assert_eq!(
            call(&[json!("scan"), json!({})]),
            json!({"ok":false,"code":"busy","error":"请先连接已授权的千川账户。"})
        );
        assert_eq!(
            call(&[json!("status")]),
            json!({"ok":true,"data":{"connected":false,"advertiser_id":"","shop_catalog_enabled":false,"palette":"orange","template":null,"compare_ids":[]}})
        );
    }
    #[test]
    fn missing_batch_session_is_not_an_internal_error() {
        let ctx = Qianchuan::default();
        let wire = serde_json::to_value(
            ctx.call("qianchuan_batch_accounts", &[json!("start"), json!({})]),
        )
        .unwrap();
        let expected: Value =
            serde_json::from_str(include_str!("../../../migration/r09w/unready.json")).unwrap();
        assert_eq!(wire, expected["qianchuan_batch_accounts"]);
        assert_eq!(wire["code"], "busy");
        assert_eq!(wire["diagnostic"]["code"], "login_required");
        assert_eq!(wire["error"], "请先在工具箱完成千川专用登录。");
    }
    #[test]
    fn host_sequence_rejects_old_results_and_attaches_fresh_sequence() {
        let latest = LatestRead::default();
        let old = latest.begin("scan");
        let fresh = latest.begin("scan");
        let stale = latest.finish("scan", old, || {
            BridgeReply::success(json!("old")).with_query_seq(old)
        });
        assert_eq!(
            serde_json::to_value(stale).unwrap(),
            json!({"ok":true,"data":null,"stale":true,"query_seq":1})
        );
        let reply = latest.finish("scan", fresh, || {
            BridgeReply::success(json!({})).with_query_seq(fresh)
        });
        assert_eq!(
            serde_json::to_value(reply).unwrap(),
            json!({"ok":true,"data":{},"query_seq":2})
        );
    }
}
#[cfg(test)]
mod self_test_contract {
    use super::*;
    #[test]
    fn validates_registration_without_entering_business_handlers() {
        let root = tempfile::tempdir().unwrap();
        let mut state = super::super::tests::isolated_state(root.path());
        assert!(crate::self_test(&state, true).unwrap());
        state
            .methods
            .iter_mut()
            .find(|m| m.name == "query_uid")
            .unwrap()
            .blocked_on = vec!["R16".into()];
        assert!(!crate::self_test(&state, true).unwrap());
        assert!(Qianchuan::default().session.get().is_none());
    }
}
