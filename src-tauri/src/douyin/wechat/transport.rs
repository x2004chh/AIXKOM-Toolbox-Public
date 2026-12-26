//! Blocking, owner-only iLink transport. See Tencent/openclaw-weixin docs/protocol.md.
//! Never include an HTTP error, URL, headers or response body in the error returned to the UI.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::{
    Method, StatusCode, Url,
    blocking::{Client, Request},
    header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue},
};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    io::{self, Read},
    sync::OnceLock,
    time::{Duration, Instant},
};
use uuid::Uuid;

const HOME: &str = "https://ilinkai.weixin.qq.com";
const MAX_BODY: usize = 4 * 1024 * 1024;
const LONG_POLL: u64 = 37;
const SHORT: u64 = 15;
const SEND_TIMEOUT: u64 = 9;

thread_local! {
    // Each listener has its own thread. Never share a server hint across bindings.
    static POLL_TIMEOUT: Cell<Duration> = const { Cell::new(Duration::from_secs(LONG_POLL)) };
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(super) enum Failure {
    /// The connection could not be established on either attempt. No POST was written.
    NotConnected,
    Timeout,
    Expired,
    Other,
}

/// Accept a bare redirect_host or baseurl. Validate before URL parsing so path
/// normalization, userinfo, escaped delimiters and Unicode cannot disguise a host.
pub(super) fn origin(raw: &str) -> Result<String, Failure> {
    if raw.is_empty() {
        return Ok(HOME.to_owned());
    }
    if raw.len() > 266 || !raw.is_ascii() {
        return Err(Failure::Other);
    }
    let raw = raw.to_ascii_lowercase();
    let host = raw.strip_prefix("https://").unwrap_or(&raw);
    let host = host.strip_suffix('/').unwrap_or(host);
    let host = host.strip_suffix(":443").unwrap_or(host);
    let allowed = ["weixin.qq.com", "wechat.com"].into_iter().any(|domain| {
        host == domain || host.strip_suffix(domain).is_some_and(|s| s.ends_with('.'))
    });
    if !allowed
        || host.len() > 253
        || host.split('.').any(|part| {
            part.is_empty()
                || part.len() > 63
                || part.starts_with('-')
                || part.ends_with('-')
                || !part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
    {
        return Err(Failure::Other);
    }
    Ok(format!("https://{host}"))
}

fn base_info() -> Value {
    json!({"channel_version":"3.0.0","bot_agent":"AIXKOM"})
}

fn request(
    host: &str,
    path: &'static str,
    method: Method,
    timeout: u64,
) -> Result<Request, Failure> {
    let mut url = Url::parse(&origin(host)?).map_err(|_| Failure::Other)?;
    url.set_path(path);
    let mut req = Request::new(method, url);
    *req.timeout_mut() = Some(Duration::from_secs(timeout));
    req.headers_mut()
        .insert("ilink-app-id", HeaderValue::from_static("bot"));
    // Version 3.0.0 encoded as decimal (major << 16 | minor << 8 | patch).
    req.headers_mut().insert(
        "ilink-app-clientversion",
        HeaderValue::from_static("196608"),
    );
    Ok(req)
}

fn post(
    host: &str,
    path: &'static str,
    timeout: u64,
    body: Value,
    token: Option<&str>,
) -> Result<Request, Failure> {
    let mut req = request(host, path, Method::POST, timeout)?;
    let bytes = serde_json::to_vec(&body).map_err(|_| Failure::Other)?;
    if bytes.len() > MAX_BODY {
        return Err(Failure::Other);
    }
    *req.body_mut() = Some(bytes.into());
    let headers = req.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(
        "authorizationtype",
        HeaderValue::from_static("ilink_bot_token"),
    );
    let uin = STANDARD.encode(Uuid::new_v4().as_fields().0.to_string());
    headers.insert(
        "x-wechat-uin",
        HeaderValue::from_str(&uin).map_err(|_| Failure::Other)?,
    );
    if let Some(token) = token {
        if token.is_empty() || token.len() > 8192 || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Failure::Other);
        }
        let mut header =
            HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| Failure::Other)?;
        header.set_sensitive(true);
        headers.insert(AUTHORIZATION, header);
    }
    Ok(req)
}

fn code(data: &Value, key: &str) -> Result<Option<i64>, Failure> {
    data.get(key)
        .map(|v| {
            v.as_i64()
                .or_else(|| v.as_str()?.parse().ok())
                .ok_or(Failure::Other)
        })
        .transpose()
}

fn decode(status: StatusCode, reader: impl Read) -> Result<Value, Failure> {
    if status == StatusCode::UNAUTHORIZED {
        return Err(Failure::Expired);
    }
    if !status.is_success() {
        return Err(Failure::Other);
    }
    let mut bytes = Vec::new();
    reader
        .take(MAX_BODY as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| {
            if e.kind() == io::ErrorKind::TimedOut
                || e.get_ref()
                    .and_then(|inner| inner.downcast_ref::<reqwest::Error>())
                    .is_some_and(reqwest::Error::is_timeout)
            {
                Failure::Timeout
            } else {
                Failure::Other
            }
        })?;
    if bytes.len() > MAX_BODY {
        return Err(Failure::Other);
    }
    let mut data: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::Other)?;
    if !data.is_object() {
        return Err(Failure::Other);
    }
    let codes = [code(&data, "ret")?, code(&data, "errcode")?];
    if codes.contains(&Some(-14)) {
        return Err(Failure::Expired);
    }
    if codes.into_iter().flatten().any(|n| n != 0) {
        return Err(Failure::Other);
    }
    // Preserve 64-bit IDs for downstream deduplication, including across a JS bridge.
    if let Some(messages) = data.get_mut("msgs").and_then(Value::as_array_mut) {
        for message in messages {
            for key in ["message_id", "seq"] {
                if let Some(id) = message.get_mut(key)
                    && (id.is_u64() || id.is_i64())
                {
                    *id = Value::String(id.to_string());
                }
            }
        }
    }
    Ok(data)
}

fn client() -> Result<&'static Client, Failure> {
    // Pool sockets and the blocking runtime only. Authorization and context
    // are set on each individual request. This client stores no cookies.
    static POOL: OnceLock<Client> = OnceLock::new();
    if let Some(client) = POOL.get() {
        return Ok(client);
    }
    let client = Client::builder()
        .https_only(true)
        .no_proxy()
        .referer(false)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .pool_max_idle_per_host(4)
        .pool_idle_timeout(Duration::from_secs(60))
        .tcp_keepalive(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(3))
        .build()
        .map_err(|_| Failure::Other)?;
    // A startup failure is transient. Let the next poll initialize the pool.
    Ok(POOL.get_or_init(|| client))
}

// The same client_id must survive a failed dial. A read timeout, lost
// response, server error, or invalid body may follow a *delivered* message.
// Never replay one of those, even when the response contained no receipt.
fn retry_connect(
    req: Request,
    mut execute: impl FnMut(Request) -> Result<Value, Failure>,
) -> Result<Value, Failure> {
    let mut retry = req.try_clone().ok_or(Failure::Other)?;
    let started = Instant::now();
    match execute(req) {
        Err(Failure::NotConnected) => {
            std::thread::sleep(Duration::from_millis(150));
            if let Some(limit) = retry.timeout().copied() {
                let remaining = limit.saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    return Err(Failure::Timeout);
                }
                *retry.timeout_mut() = Some(remaining);
            }
            execute(retry)
        }
        result => result,
    }
}

fn call(req: Request) -> Result<Value, Failure> {
    let client = client()?;
    retry_connect(req, |req| {
        let response = client.execute(req).map_err(|e| {
            if e.is_connect() {
                Failure::NotConnected
            } else if e.is_timeout() {
                Failure::Timeout
            } else {
                Failure::Other
            }
        })?;
        decode(response.status(), response)
    })
}

fn qr_request() -> Result<Request, Failure> {
    let mut req = post(
        HOME,
        "/ilink/bot/get_bot_qrcode",
        SHORT,
        json!({"local_token_list":[]}),
        None,
    )?;
    req.url_mut().set_query(Some("bot_type=3"));
    Ok(req)
}

pub(super) fn qr() -> Result<Value, Failure> {
    call(qr_request()?)
}

fn poll_request(handle: &str, host: &str, pin: &str) -> Result<Request, Failure> {
    if handle.is_empty()
        || handle.len() > 8192
        || pin.len() > 16
        || !pin.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(Failure::Other);
    }
    let mut req = request(host, "/ilink/bot/get_qrcode_status", Method::GET, LONG_POLL)?;
    req.url_mut()
        .query_pairs_mut()
        .append_pair("qrcode", handle);
    if !pin.is_empty() {
        req.url_mut()
            .query_pairs_mut()
            .append_pair("verify_code", pin);
    }
    Ok(req)
}

pub(super) fn poll_qr(handle: &str, origin: &str, pin: &str) -> Result<Value, Failure> {
    call(poll_request(handle, origin, pin)?)
}

fn updates_request(origin: &str, token: &str, cursor: &str) -> Result<Request, Failure> {
    let mut req = post(
        origin,
        "/ilink/bot/getupdates",
        LONG_POLL,
        json!({"get_updates_buf":cursor,"base_info":base_info()}),
        Some(token),
    )?;
    *req.timeout_mut() = Some(POLL_TIMEOUT.get());
    Ok(req)
}

fn poll_timeout(reply: &Value) -> Duration {
    // iLink supplies milliseconds, normally 35 s. Leave room for transit,
    // but bound the wait on a dead socket and reject zero/malformed hints.
    match reply["longpolling_timeout_ms"].as_u64() {
        Some(ms) if ms > 0 => Duration::from_millis(ms.clamp(10_000, 60_000) + 2_000),
        _ => Duration::from_secs(LONG_POLL),
    }
}

pub(super) fn updates(origin: &str, token: &str, cursor: &str) -> Result<Value, Failure> {
    let result = call(updates_request(origin, token, cursor)?);
    POLL_TIMEOUT.set(match &result {
        Ok(reply) => poll_timeout(reply),
        Err(_) => Duration::from_secs(LONG_POLL),
    });
    result
}

fn acknowledged(data: &Value) -> bool {
    if !matches!(code(data, "errcode"), Ok(None | Some(0))) {
        return false;
    }
    match code(data, "ret") {
        Ok(Some(0)) => true,
        Ok(None) => data["message_id"]
            .as_u64()
            .or_else(|| data["message_id"].as_str()?.parse::<u64>().ok())
            .is_some_and(|id| id > 0),
        _ => false,
    }
}

fn send_request(
    origin: &str,
    token: &str,
    owner: &str,
    context: &str,
    text: &str,
    client_id: &str,
) -> Result<Request, Failure> {
    if [owner, context, text, client_id]
        .iter()
        .any(|s| s.trim().is_empty())
    {
        return Err(Failure::Other);
    }
    let body = json!({
        "msg": {"from_user_id":"","to_user_id":owner,"client_id":client_id,
            "message_type":2,"message_state":2,"context_token":context,
            "item_list":[{"type":1,"text_item":{"text":text}}]},
        "base_info":base_info()
    });
    post(
        origin,
        "/ilink/bot/sendmessage",
        SEND_TIMEOUT,
        body,
        Some(token),
    )
}

pub(super) fn send(
    origin: &str,
    token: &str,
    owner: &str,
    context: &str,
    text: &str,
    client_id: &str,
) -> Result<(), Failure> {
    let data = call(send_request(
        origin, token, owner, context, text, client_id,
    )?)?;
    acknowledged(&data).then_some(()).ok_or(Failure::Other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "anonymous handshake only, no binding or outbound messages"]
    fn live_qr_handshake() {
        let challenge = qr().expect("WeChat QR endpoint unavailable");
        let image = challenge["qrcode_img_content"].as_str().unwrap_or("");
        let handle = challenge["qrcode"].as_str().unwrap_or("");
        assert!(!image.is_empty() && image.len() <= 2000);
        assert!(!handle.is_empty() && handle.len() <= 4096);
        assert!(challenge["bot_token"].is_null());
    }

    fn body(r: &Request) -> Value {
        serde_json::from_slice(r.body().unwrap().as_bytes().unwrap()).unwrap()
    }

    #[test]
    fn shared_client_keeps_polling_and_reply_credentials_request_local() {
        // No requests leave this test.
        assert!(std::ptr::eq(client().unwrap(), client().unwrap()));
        let poll = updates_request(HOME, "first", "first-cursor").unwrap();
        let reply = send_request(HOME, "second", "owner", "context", "text", "cid").unwrap();
        assert_eq!(poll.headers()[AUTHORIZATION], "Bearer first");
        assert_eq!(reply.headers()[AUTHORIZATION], "Bearer second");
        assert!(qr_request().unwrap().headers().get(AUTHORIZATION).is_none());
        assert_eq!(reply.timeout(), Some(&Duration::from_secs(SEND_TIMEOUT)));
    }

    #[test]
    fn retries_only_a_failed_dial_preserving_payload_and_remaining_budget() {
        for next_result in [
            Ok(json!({"ret":0})),
            Err(Failure::NotConnected),
            Err(Failure::Timeout),
        ] {
            let req = send_request(HOME, "demo", "owner", "ctx", "text", "stable").unwrap();
            let expected = body(&req);
            let mut attempts = 0;
            let result = retry_connect(req, |attempt| {
                attempts += 1;
                assert_eq!(body(&attempt), expected);
                assert_eq!(attempt.headers()[AUTHORIZATION], "Bearer demo");
                if attempts == 1 {
                    return Err(Failure::NotConnected);
                }
                assert!(attempt.timeout().copied().unwrap() < Duration::from_secs(SEND_TIMEOUT));
                next_result.clone()
            });
            assert_eq!(attempts, 2);
            assert_eq!(result, next_result);
        }
    }

    #[test]
    fn unknown_delivery_and_expired_or_failed_requests_are_never_replayed() {
        for reply in [
            Err(Failure::Timeout),
            Err(Failure::Expired),
            Err(Failure::Other),
            Ok(json!({})),
            Ok(json!({"ret":0})),
        ] {
            let req = send_request(HOME, "demo", "owner", "ctx", "text", "id").unwrap();
            let mut attempts = 0;
            let result = retry_connect(req, |_| {
                attempts += 1;
                reply.clone()
            });
            assert_eq!(attempts, 1);
            assert_eq!(result, reply);
        }
    }

    #[test]
    fn bounded_server_timeout_affects_only_the_current_listener() {
        let normal = Duration::from_secs(LONG_POLL);
        for hint in [
            json!({}),
            json!({"longpolling_timeout_ms": -1}),
            json!({"longpolling_timeout_ms": 0}),
        ] {
            assert_eq!(poll_timeout(&hint), normal);
        }
        assert_eq!(
            poll_timeout(&json!({"longpolling_timeout_ms": u64::MAX})),
            Duration::from_secs(62)
        );
        let fast = poll_timeout(&json!({"longpolling_timeout_ms": 10000}));
        assert_eq!(fast, Duration::from_secs(12));
        POLL_TIMEOUT.set(fast);
        let req = updates_request(HOME, "demo", "cached-cursor").unwrap();
        POLL_TIMEOUT.set(normal);
        assert_eq!(req.timeout().copied(), Some(fast));
        assert_eq!(body(&req)["get_updates_buf"], "cached-cursor");
        assert_eq!(
            poll_request("handle", HOME, "").unwrap().timeout().copied(),
            Some(normal)
        );
    }

    #[test]
    fn explicit_failures_override_receipts_and_ambiguous_responses_do_not_count() {
        for bad in [
            json!({"errcode":0}),
            json!({"ret":"unknown","message_id":"123"}),
            json!({"ret":0,"errcode":"-14"}),
            json!({"ret":-2,"message_id":123}),
            json!({"message_id":"0"}),
            json!({"message_id":" "}),
            json!({"message_id":false}),
        ] {
            assert!(!acknowledged(&bad));
        }
        assert!(acknowledged(&json!({"message_id":u64::MAX})));
        assert!(acknowledged(&json!({"ret":"0","errcode":0})));
    }

    #[test]
    fn accepts_only_plain_official_https_origins() {
        assert_eq!(origin("").unwrap(), HOME);
        assert_eq!(origin("ILINKAI.weixin.qq.com").unwrap(), HOME);
        assert_eq!(
            origin("https://ilink.wechat.com:443/").unwrap(),
            "https://ilink.wechat.com"
        );
        for bad in [
            "http://ilinkai.weixin.qq.com",
            "https://weixin.qq.com:80",
            "wechat.com:8080",
            "evilwechat.com",
            "weixin.qq.com.invalid",
            "127.0.0.1",
            "test@wechat.com",
            "a.wechat.com/path/..",
            "wechat.com/?token",
            "wechat.com#x",
            "wx..wechat.com",
            "\\x.wechat.com",
            "a%40.wechat.com",
            "-a.wechat.com",
            "a\n.wechat.com",
            "ǁ.wechat.com",
        ] {
            assert_eq!(origin(bad), Err(Failure::Other));
        }
    }

    #[test]
    fn qr_self_bind_has_no_auth_and_poll_only_encodes_the_pin_in_its_query() {
        let qr = qr_request().unwrap();
        assert_eq!(qr.method(), Method::POST);
        assert_eq!(
            qr.url().as_str(),
            "https://ilinkai.weixin.qq.com/ilink/bot/get_bot_qrcode?bot_type=3"
        );
        assert_eq!(body(&qr), json!({"local_token_list":[]}));
        assert!(!qr.headers().contains_key(AUTHORIZATION));
        assert_eq!(qr.headers()["authorizationtype"], "ilink_bot_token");
        let uin = STANDARD
            .decode(qr.headers()["x-wechat-uin"].as_bytes())
            .unwrap();
        assert!(std::str::from_utf8(&uin).unwrap().parse::<u32>().is_ok());
        let poll = poll_request("a&b=1 +", HOME, "0012").unwrap();
        assert_eq!(poll.method(), Method::GET);
        assert_eq!(
            poll.url().query(),
            Some("qrcode=a%26b%3D1+%2B&verify_code=0012")
        );
        assert!(poll.body().is_none());
        assert_eq!(poll.headers().len(), 2);
        assert_eq!(poll.headers()["ilink-app-id"], "bot");
        assert_eq!(poll.headers()["ilink-app-clientversion"], "196608");
        assert_eq!(
            poll_request("x", HOME, "").unwrap().url().query(),
            Some("qrcode=x")
        );
        assert!(poll_request("x", HOME, "01&2").is_err());
        assert!(poll_request("x", "https://wechat.com.invalid", "0022").is_err());
    }

    #[test]
    fn bot_headers_cursor_and_reply_context_stay_separate() {
        let updates = updates_request(HOME, "demo", "opaque cursor").unwrap();
        assert_eq!(body(&updates)["get_updates_buf"], "opaque cursor");
        assert!(updates.headers()[AUTHORIZATION].is_sensitive());
        assert!(updates.url().query().is_none());
        assert!(updates_request(HOME, "", "").is_err());
        assert!(updates_request(HOME, "a\nb", "").is_err());
        assert!(send_request(HOME, "demo", "user", "", "text", "id").is_err());
        let reply = send_request(HOME, "demo", "user", "context", "你好", "stable").unwrap();
        assert_eq!(reply.url().path(), "/ilink/bot/sendmessage");
        let data = body(&reply);
        assert_eq!(data["base_info"], body(&updates)["base_info"]);
        assert_eq!(data["msg"]["client_id"], "stable");
        assert_eq!(data["msg"]["context_token"], "context");
        assert_eq!(data["msg"]["to_user_id"], "user");
        assert_eq!(data["msg"]["item_list"][0]["text_item"]["text"], "你好");
    }

    #[test]
    fn response_limits_status_errors_and_delivery_receipts() {
        let parse = |s: &str| decode(StatusCode::OK, s.as_bytes());
        for status in [
            StatusCode::FOUND,
            StatusCode::FORBIDDEN,
            StatusCode::BAD_GATEWAY,
        ] {
            assert_eq!(decode(status, io::empty()), Err(Failure::Other));
        }
        assert_eq!(
            decode(StatusCode::UNAUTHORIZED, io::empty()),
            Err(Failure::Expired)
        );
        assert_eq!(
            decode(StatusCode::OK, io::repeat(b' ')),
            Err(Failure::Other)
        );
        for bad in [
            r#"[]"#,
            r#"null"#,
            r#"{"ret":"bad"}"#,
            r#"{"ret":0,"errcode":-2}"#,
        ] {
            assert_eq!(parse(bad), Err(Failure::Other));
        }
        for lost in [r#"{"ret":-14}"#, r#"{"ret":-2,"errcode":"-14"}"#] {
            assert_eq!(parse(lost), Err(Failure::Expired));
        }
        let value =
            parse(r#"{"ret":0,"msgs":[{"message_id":18446744073709551614,"seq":42}]}"#).unwrap();
        assert_eq!(value["msgs"][0]["message_id"], "18446744073709551614");
        assert_eq!(value["msgs"][0]["seq"], "42");
        assert!(!acknowledged(&json!({})));
        assert!(acknowledged(&json!({"ret":0})));
        assert!(acknowledged(&json!({"message_id":"123"})));
    }
}
