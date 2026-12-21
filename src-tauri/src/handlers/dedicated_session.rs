use super::{Context, Handler};
use aixkom_contracts::{BridgeErrorCode, BridgeReply};
use aixkom_dedicated_session::session::{Error, RealClock, Session};
use aixkom_qianchuan_http::errors::{Evidence, WriteState, diagnostic};
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};

pub(crate) const METHODS: &[(&str, Handler)] = &[
    ("qianchuan_background_session", session),
    ("qianchuan_background_window", legacy),
];
#[derive(Default)]
pub(super) struct Dedicated {
    instance: Arc<OnceLock<Arc<Session>>>,
}
impl Drop for Dedicated {
    fn drop(&mut self) {
        if let Some(session) = self.instance.get() {
            session.close();
        }
    }
}
#[cfg(all(test, feature = "test-doubles"))]
impl Dedicated {
    pub(super) fn install_fixture(&self, session: Arc<Session>) {
        assert!(self.instance.set(session).is_ok());
    }
}
pub(super) fn get(context: &Context<'_>) -> Arc<Session> {
    provider(context)()
}
fn native_host(
    root: &std::path::Path,
    close: Arc<dyn Fn(String) + Send + Sync>,
) -> Result<Arc<dyn aixkom_dedicated_session::session::Host>, Error> {
    #[cfg(all(test, not(feature = "test-doubles")))]
    {
        let _ = (root, close);
        Err(Error::new("测试构建禁止启动原生专用会话。", "", ""))
    }
    #[cfg(not(all(test, not(feature = "test-doubles"))))]
    {
        aixkom_dedicated_session::native::create(root, close)
    }
}
pub(super) fn provider(context: &Context<'_>) -> Arc<dyn Fn() -> Arc<Session> + Send + Sync> {
    let instance = context.state.registry.dedicated.instance.clone();
    let data_root = context.state.info.data_root.clone();
    Arc::new(move || {
        instance
            .get_or_init(|| {
                #[cfg(feature = "test-doubles")]
                if let Ok(bytes) = std::fs::read(data_root.join("r15a-session-fixture.json"))
                    && let Ok(config) = serde_json::from_slice::<Value>(&bytes)
                {
                    let (factory, clock, _) =
                        aixkom_dedicated_session::test_doubles::fixture(config);
                    return Session::new(data_root.join("千川专用会话"), factory, clock);
                }
                Session::new(
                    data_root.join("千川专用会话"),
                    Arc::new(native_host),
                    Arc::new(RealClock::default()),
                )
            })
            .clone()
    })
}
pub(super) fn failure(
    context: &Context<'_>,
    error: &Error,
    stage: &str,
    payload: &Value,
    notice: bool,
) -> BridgeReply {
    let detail = diagnostic(
        &Evidence {
            message: &error.message,
            reported: &error.code,
            kind: &error.kind,
            ..Default::default()
        },
        stage,
        payload,
        WriteState::None,
    );
    let reason = detail["reason"].as_str().unwrap_or_default().to_owned();
    if notice {
        let message = format!(
            "{}{}{}",
            reason,
            if detail["recovery"].as_str().unwrap_or_default().is_empty() {
                ""
            } else {
                " "
            },
            detail["recovery"].as_str().unwrap_or_default()
        );
        sink(context).notify("在售商品读取未完成", &message);
    }
    BridgeReply::failure(
        if ["login_required", "login_verification", "session_busy"]
            .contains(&detail["code"].as_str().unwrap_or_default())
        {
            BridgeErrorCode::Busy
        } else {
            BridgeErrorCode::InvalidArgs
        },
        &reason,
        Some(detail),
    )
}
pub(super) fn sink(context: &Context<'_>) -> Arc<dyn crate::notice::NoticeSink> {
    context
        .state
        .registry
        .notice
        .get_or_init(|| crate::notice::sink(context.state.info.data_root.clone()))
        .clone()
}
fn session(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    let action = args.first().and_then(Value::as_str).unwrap_or_default();
    let mut data = args
        .get(1)
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or(json!({}));
    let mut kind = data.get("kind").cloned().unwrap_or(json!("qianchuan"));
    if kind == "shop" {
        kind = json!("catalog");
    }
    let name = kind.as_str().unwrap_or_default();
    let dedicated = get(context);
    let result = match action {
        "status" => dedicated.status(name),
        "resume" => {
            let mut hint = (context.state.registry.qianchuan_primary())().unwrap_or_default();
            if hint.is_empty()
                && dedicated
                    .status("qianchuan")
                    .is_ok_and(|v| v["account_id"] == "")
            {
                let review =
                    aixkom_store::Store::open(&context.state.info.data_root.join("qianchuan"))
                        .ok()
                        .and_then(|store| store.read_snapshot(|db| db.latest_review()).ok())
                        .flatten();
                if let Some(raw) = review
                    && let Ok(value) = serde_json::from_str::<Value>(&raw)
                {
                    hint = value["owner"].as_str().unwrap_or_default().into();
                }
            }
            dedicated.resume(&hint)
        }
        "login" | "view" => dedicated.view(name),
        "finish" => {
            let latest = context.state.registry.qianchuan.latest_reads();
            if name == "qianchuan" {
                latest.begin("lookup");
                latest.begin("product_view");
            } else if name == "catalog" {
                latest.begin("catalog");
            }
            dedicated.finish(name)
        }
        _ => Err(Error::new("请选择打开登录页或完成登录。", "", "")),
    };
    match result {
        Ok(data) => BridgeReply::success(data),
        Err(error) => {
            data["kind"] = kind;
            data["action"] = json!(action);
            failure(context, &error, "background", &data, false)
        }
    }
}
fn legacy(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    if args.first().and_then(Value::as_str) == Some("status") {
        session(context, &[json!("status")])
    } else {
        failure(
            context,
            &Error::new("请使用工具箱中的专用会话登录入口。", "", ""),
            "background",
            &Value::Null,
            false,
        )
    }
}

#[cfg(all(test, feature = "test-doubles"))]
mod tests {
    use super::*;
    #[test]
    fn resume_uses_latest_review_through_store_when_primary_and_verified_account_are_empty() {
        let temp = tempfile::tempdir().unwrap();
        let state = super::super::tests::isolated_state(temp.path());
        let root = &state.info.data_root;
        std::fs::write(root.join("r15a-session-fixture.json"),serde_json::to_vec(&json!({"evidence":{"catalog":{"business":true},"qianchuan":{"business":true,"accounts":[]}}})).unwrap()).unwrap();
        std::fs::create_dir_all(root.join("千川专用会话/webview")).unwrap();
        let store = aixkom_store::Store::open(&root.join("qianchuan")).unwrap();
        store
            .batch_transaction(|tx| {
                tx.replace_preference(
                    Some("lookup:100002"),
                    Some("last_review"),
                    r#"{"owner":"100002","at":1}"#,
                )?;
                tx.replace_preference(
                    Some("lookup:100001"),
                    Some("last_review"),
                    r#"{"owner":"100001","at":2}"#,
                )?;
                Ok(())
            })
            .unwrap();
        let context = Context {
            state: &state,
            window: None,
        };
        assert_eq!(
            serde_json::to_value(session(
                &context,
                &[json!("resume"), json!({"kind":"catalog"})]
            ))
            .unwrap()["ok"],
            true
        );
        let dedicated = get(&context);
        dedicated.wait_checks();
        assert_eq!(
            dedicated.status("qianchuan").unwrap()["account_id"],
            "100001"
        );
        assert_eq!(
            dedicated.status("qianchuan").unwrap()["ready"]["qianchuan"],
            true
        );
    }
    #[test]
    fn catalog_persists_styles_and_refresh_reads_them_without_success_notice() {
        let temp = tempfile::tempdir().unwrap();
        let state = super::super::tests::isolated_state(temp.path());
        let root = &state.info.data_root;
        std::fs::write(root.join("r15a-session-fixture.json"),serde_json::to_vec(&json!({"evidence":{"catalog":{"business":true}},"pages":[[{"rows":["裤子 ID:100001 货号:8205"],"codes":[[]],"total":1,"next":false,"prev":false,"bottom":true,"scroll":0}]]})).unwrap()).unwrap();
        let context = Context {
            state: &state,
            window: None,
        };
        assert_eq!(
            serde_json::to_value(session(
                &context,
                &[json!("finish"), json!({"kind":"catalog"})]
            ))
            .unwrap()["ok"],
            true
        );
        let store = aixkom_store::Store::open(&root.join("qianchuan")).unwrap();
        store
            .batch_transaction(|tx| {
                tx.correct_style(Some("100001"), "corrected")?;
                Ok(())
            })
            .unwrap();
        for quiet in [
            json!(true),
            json!(false),
            Value::Null,
            json!(1),
            json!("true"),
        ] {
            let reply = (super::super::doudian::METHODS[0].1)(&context, &[quiet]);
            assert_eq!(
                serde_json::to_value(reply).unwrap()["data"]["source"],
                "工具箱专用抖店 · 售卖中"
            );
        }
        let style = store
            .read_snapshot(|db| db.product_styles("[\"100001\"]"))
            .unwrap();
        assert_eq!(style[0].code, "8205");
        assert_eq!(style[0].correction, "corrected");
        let notices = std::fs::read_to_string(root.join("r15a-notices.jsonl")).unwrap();
        assert_eq!(notices.lines().count(), 4);
        let refresh = (super::super::qianchuan::METHODS[2].1)(
            &context,
            &[
                json!("refresh_codes"),
                json!({"owner":"100001","product_ids":["100001"]}),
            ],
        );
        assert_eq!(serde_json::to_value(refresh).unwrap()["ok"], true);
        assert_eq!(
            std::fs::read_to_string(root.join("r15a-notices.jsonl")).unwrap(),
            notices
        );
    }
    #[test]
    fn finish_invalidates_only_the_original_panes_before_failure() {
        let temp = tempfile::tempdir().unwrap();
        let state = super::super::tests::isolated_state(temp.path());
        let context = Context {
            state: &state,
            window: None,
        };
        let latest = state.registry.qianchuan.latest_reads();
        let lookup = latest.begin("lookup");
        let product = latest.begin("product_view");
        let catalog = latest.begin("catalog");
        // Fake host fails verification without ever constructing a visible native window.
        std::fs::write(
            state.info.data_root.join("r15a-session-fixture.json"),
            serde_json::to_vec(&json!({"evidence":{"qianchuan":{"login":true}}})).unwrap(),
        )
        .unwrap();
        let _ = session(&context, &[json!("finish")]);
        for (pane, seq) in [("lookup", lookup), ("product_view", product)] {
            let reply = latest.finish(pane, seq, || panic!("invalidated accept ran"));
            assert_eq!(serde_json::to_value(reply).unwrap()["stale"], true);
        }
        assert_eq!(
            serde_json::to_value(
                latest.finish("catalog", catalog, || BridgeReply::success(json!("fresh")))
            )
            .unwrap()["data"],
            "fresh"
        );
    }
}
