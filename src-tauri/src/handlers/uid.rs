use super::{Context, Handler};
use aixkom_contracts::{BridgeErrorCode, BridgeReply};
use serde_json::{Value, json};
use std::sync::OnceLock;

pub(crate) const METHODS: &[(&str, Handler)] = &[("query_uid", query), ("copy_uid", copy)];
#[derive(Default)]
pub(crate) struct Uid {
    client: OnceLock<Result<aixkom_uid::Ctx, String>>,
}
impl Uid {
    fn query(&self, args: &[Value]) -> BridgeReply {
        let client = self.client.get_or_init(|| {
            #[cfg(feature = "test-doubles")]
            let result = aixkom_uid::Ctx::loopback(
                std::env::var("R09W_LOOPBACK_PORT")
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(1),
            );
            #[cfg(not(feature = "test-doubles"))]
            let result = aixkom_uid::Ctx::new();
            result.map_err(|e| e.to_string())
        });
        match client {
            Ok(client) => aixkom_uid::handle("query_uid", args, client),
            Err(_) => BridgeReply::failure(
                BridgeErrorCode::Internal,
                "连接抖音失败，请检查网络后重试。",
                Some(json!({"code":"network_error"})),
            ),
        }
    }
}
fn query(context: &Context<'_>, args: &[Value]) -> BridgeReply {
    context.state.registry.uid.query(args)
}
fn copy(_: &Context<'_>, args: &[Value]) -> BridgeReply {
    let [Value::String(text)] = args else {
        return super::invalid("请先查询有效的数字 UID。");
    };
    if !aixkom_uid::valid_uid(text) {
        return super::invalid("请先查询有效的数字 UID。");
    }
    // The desktop backend is file-backed with test-doubles, including this text-only path.
    match tauri_plugin_aixkom_assets::copy_path(std::path::Path::new(text)) {
        Ok(()) => BridgeReply::success(Value::Null),
        Err(_) => BridgeReply::failure(
            BridgeErrorCode::Internal,
            "剪贴板暂不可用，可选中数字 UID 后按 Ctrl+C 复制。",
            None,
        ),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_query_preserves_business_code() {
        let uid = Uid::default();
        let wire = serde_json::to_value(uid.query(&[json!(42)])).unwrap();
        assert_eq!(
            wire,
            json!({"ok":false,"code":"invalid_args","error":"请输入抖音号或主页分享链接。","diagnostic":{"code":"invalid_input"}})
        );
    }
}
#[cfg(test)]
mod loopback_tests {
    use super::*;
    use std::io::{Read, Write};
    #[test]
    fn long_uid_success_is_wrapped_and_http_stays_on_loopback() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().unwrap();
                let mut buf = [0; 4096];
                let size = socket.read(&mut buf).unwrap();
                assert!(String::from_utf8_lossy(&buf[..size]).contains("/web/api/v2/user/info/"));
                let body = r#"{"status_code":0,"user_info":{"uid":9999999999999999999999991,"sec_uid":"MS4wFixturePublic123456","unique_id":"fixture.handle","nickname":"合成账号"}}"#;
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .unwrap();
            }
        });
        let ctx = Uid {
            client: OnceLock::from(Ok(aixkom_uid::Ctx::loopback(port).unwrap())),
        };
        let wire = serde_json::to_value(ctx.query(&[json!("@fixture.handle")])).unwrap();
        server.join().unwrap();
        assert_eq!(wire["ok"], true);
        assert_eq!(wire["data"]["uid"], "9999999999999999999999991");
        assert!(wire["data"]["queried_at"].as_str().unwrap().contains('T'));
        assert!(wire.get("query_seq").is_none());
    }
    #[cfg(feature = "test-doubles")]
    #[test]
    fn copy_uses_the_file_backed_double_and_rejects_numbers() {
        let root = tempfile::tempdir().unwrap();
        tauri_plugin_aixkom_assets::test_doubles::initialize(root.path()).unwrap();
        let state = super::super::tests::isolated_state(root.path());
        let context = Context {
            state: &state,
            window: None,
        };
        let wire =
            serde_json::to_value(copy(&context, &[json!("9876543210987654321098765")])).unwrap();
        assert_eq!(wire, json!({"ok":true,"data":null}));
        let log = root.path().join("desktop-test-doubles/clipboard.jsonl");
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "\"9876543210987654321098765\"\n"
        );
        assert_eq!(
            serde_json::to_value(copy(&context, &[json!(42)])).unwrap()["code"],
            "invalid_args"
        );
        assert_eq!(std::fs::read_to_string(log).unwrap().lines().count(), 1);
    }
}
