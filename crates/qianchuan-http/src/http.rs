use crate::classify::classify;
use reqwest::{
    blocking::{Client, Request},
    header::HeaderValue,
    redirect::Policy,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Condvar, LazyLock, Mutex, Weak},
    thread,
    time::{Duration, Instant, SystemTime},
};
use url::Url;

pub trait TokenProvider: Send + Sync {
    fn current(&self, advertiser: &str) -> Result<String, String>;
    /// Invalidate only if the provider still holds this exact token for the advertiser.
    fn invalidate(&self, advertiser: &str, observed: &str);
}
#[derive(Clone, Copy, Hash, Eq, PartialEq, Debug)]
pub enum Endpoint {
    Validate,
    Authors,
    Products,
    Accounts,
    Videos,
    Plans,
    Detail,
    Logs,
}
impl Endpoint {
    pub fn path(self) -> &'static str {
        match self {
            Self::Validate => "advertiser/type/get",
            Self::Authors => "aweme/authorized/get",
            Self::Products => "uni_promotion/product/get",
            Self::Accounts => "overall_aweme/list",
            Self::Videos => "file/video/aweme/get",
            Self::Plans => "uni_promotion/list",
            Self::Detail => "uni_promotion/ad/detail",
            Self::Logs => "tools/log_search",
        }
    }
}
#[derive(Clone, Debug)]
pub struct Error {
    pub category: &'static str,
    pub message: String,
    pub status: Option<u16>,
    pub business_code: Option<i64>,
    pub retry_after: Option<u64>,
    pub request_id: Option<String>,
}
impl Error {
    pub(crate) fn local(message: &str) -> Self {
        Self {
            category: "platform",
            message: aixkom_contracts::public_reason(message),
            status: None,
            business_code: None,
            retry_after: None,
            request_id: None,
        }
    }
    pub fn diagnostic(&self) -> Value {
        json!({
            "code":self.category,
            "http_status":self.status,
            "business_code":self.business_code,
            "retry_after":self.retry_after,
            "request_id":self.request_id,
            "retryable":matches!(self.category,"rate_limit"|"service"),
            "write_state":"none",
            "next_action":if matches!(self.category,"rate_limit"|"service"){"retry_read"}else{"check_workbench"},
        })
    }
}
fn retry_after(s: &str) -> Option<u64> {
    let s = s.trim();
    if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
        return Some(s.trim_start_matches('0').parse().unwrap_or(
            if s.trim_start_matches('0').is_empty() {
                0
            } else {
                3601
            },
        ));
    }
    let remaining = httpdate::parse_http_date(s)
        .ok()?
        .duration_since(SystemTime::now())
        .unwrap_or_default();
    Some(remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0))
}
#[derive(Default)]
struct Gate {
    last: Option<Instant>,
    holds: HashMap<Option<Endpoint>, (Instant, Error)>,
}
type GateRegistry = HashMap<(String, Option<u16>), Weak<Mutex<Gate>>>;
static GATES: LazyLock<Mutex<GateRegistry>> = LazyLock::new(Mutex::default);
static SLOTS: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());
struct Slot;
impl Slot {
    fn acquire() -> Self {
        let mut n = SLOTS
            .1
            .wait_while(SLOTS.0.lock().unwrap(), |v| *v >= 4)
            .unwrap();
        *n += 1;
        Self
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        *SLOTS.0.lock().unwrap() -= 1;
        SLOTS.1.notify_one()
    }
}
pub struct Reader {
    pub(crate) details: Mutex<crate::plans::Details>,
    client: Client,
    base: Url,
    pub(crate) advertiser: String,
    provider: Arc<dyn TokenProvider>,
    gate: Arc<Mutex<Gate>>,
}
impl Reader {
    pub(crate) fn write_once(
        &self,
        ep: crate::writer::WriteEndpoint,
        mut body: Value,
    ) -> Result<Value, crate::writer::WriteError> {
        use crate::writer::{WriteError, numeric_id};
        let path = ep.path();
        body["advertiser_id"] = json!(numeric_id(&json!(self.advertiser), "投放账户")?);
        let token = self
            .provider
            .current(&self.advertiser)
            .map_err(|_| WriteError::unknown("未取得平台写入回执，请先刷新计划核对结果。"))?;
        let mut header = HeaderValue::from_str(&token)
            .map_err(|_| WriteError::unknown("未取得平台写入回执，请先刷新计划核对结果。"))?;
        header.set_sensitive(true);
        // A loopback Reader is a read fixture in production, never a configurable write target.
        if !cfg!(any(test, feature = "test-doubles"))
            && self.base.host_str() != Some("api.oceanengine.com")
        {
            return Err(WriteError::unknown("写入连接不可用。"));
        }
        let url = self.base.join(&format!("{path}/")).unwrap();
        let bytes =
            serde_json::to_vec(&body).map_err(|_| WriteError::rejected("千川写入参数无效。"))?;
        let response = self
            .client
            .post(url)
            .header("Access-Token", header)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .header("Accept-Encoding", "identity")
            .header("Connection", "close")
            .body(bytes)
            .send()
            .map_err(|_| WriteError::unknown("未取得平台写入回执，请先刷新计划核对结果。"))?;
        let http = response.status().as_u16();
        let bytes = response
            .bytes()
            .map_err(|_| WriteError::unknown("未取得平台写入回执，请先刷新计划核对结果。"))?;
        let mut envelope: Value = serde_json::from_slice(&bytes)
            .map_err(|_| WriteError::unknown("未取得平台写入回执，请先刷新计划核对结果。"))?;
        let code = envelope["code"].as_i64();
        if !(200..300).contains(&http) || code != Some(0) {
            let code = code.filter(|c| *c != 0).filter(|_| http < 500);
            let status = (!(200..300).contains(&http)).then_some(http);
            let category = classify(code, status, false);
            let label = if let Some(status) = status {
                format!(
                    "千川 HTTP {status}（{path}）{}",
                    code.map(|c| format!("，平台错误码 {c}"))
                        .unwrap_or_default()
                )
            } else {
                format!(
                    "千川 {}（{path}） {}",
                    code.unwrap_or(0),
                    crate::errors::api_text(category).0
                )
            };
            return Err(WriteError::platform(Error {
                category,
                message: format!(
                    "{}。{}",
                    label.trim_end_matches('。'),
                    crate::errors::api_text(category).1
                ),
                status,
                business_code: code,
                retry_after: None,
                request_id: None,
            }));
        }
        if !envelope["data"].is_object() {
            return Err(WriteError::unknown(
                "平台返回的写入结果不完整，请先刷新计划核对结果。",
            ));
        }
        fn scrub(v: &mut Value, token: &str) {
            match v {
                Value::String(s) => {
                    *s = crate::oauth::scrub(s, &[token]);
                }
                Value::Array(a) => a.iter_mut().for_each(|v| scrub(v, token)),
                Value::Object(o) => o.values_mut().for_each(|v| scrub(v, token)),
                _ => (),
            }
        }
        scrub(&mut envelope["data"], &token);
        Ok(envelope["data"].take())
    }
    pub(crate) fn has_current_token(&self) -> bool {
        self.provider.current(&self.advertiser).is_ok()
    }
    pub fn new(advertiser: &str, provider: Arc<dyn TokenProvider>) -> Result<Self, Error> {
        Self::build(advertiser, provider, None, Duration::from_secs(20))
    }
    pub fn loopback(
        advertiser: &str,
        provider: Arc<dyn TokenProvider>,
        port: u16,
        timeout: Duration,
    ) -> Result<Self, Error> {
        Self::build(advertiser, provider, Some(port), timeout)
    }
    fn build(
        a: &str,
        provider: Arc<dyn TokenProvider>,
        port: Option<u16>,
        timeout: Duration,
    ) -> Result<Self, Error> {
        if !crate::valid_id(a) {
            return Err(Error::local("接口未返回有效 ID"));
        }
        let mut builder = Client::builder()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .timeout(timeout);
        let origin = if let Some(p) = port {
            builder = builder.no_proxy();
            format!("http://127.0.0.1:{p}")
        } else {
            "https://api.oceanengine.com".into()
        };
        let mut gates = GATES.lock().unwrap();
        gates.retain(|_, v| v.strong_count() > 0);
        let entry = gates.entry((a.into(), port)).or_default();
        let gate = entry.upgrade().unwrap_or_default();
        *entry = Arc::downgrade(&gate);
        Ok(Self {
            details: Mutex::default(),
            client: builder
                .build()
                .map_err(|_| Error::local("千川连接初始化失败。"))?,
            base: Url::parse(&format!("{origin}/open_api/v1.0/qianchuan/")).unwrap(),
            advertiser: a.into(),
            provider,
            gate,
        })
    }
    fn request(&self, ep: Endpoint, params: &Value, token: &str) -> Result<Request, Error> {
        let mut url = self.base.join(&format!("{}/", ep.path())).unwrap();
        let mut pairs = url.query_pairs_mut();
        for (k, v) in params
            .as_object()
            .ok_or_else(|| Error::local("千川读取参数无效。"))?
        {
            if !v.is_null() {
                pairs.append_pair(
                    k,
                    &v.as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| v.to_string()),
                );
            }
        }
        drop(pairs);
        let mut header =
            HeaderValue::from_str(token).map_err(|_| Error::local("请填写有效的 Access-Token"))?;
        header.set_sensitive(true);
        self.client
            .get(url)
            .header("User-Agent", "Python-urllib/3.12")
            .header("Accept-Encoding", "identity")
            .header("Connection", "close")
            .header("Accept", "application/json")
            .header("Access-Token", header)
            .build()
            .map_err(|_| Error::local("千川读取参数无效。"))
    }
    fn response(&self, ep: Endpoint, params: &Value, token: &str) -> Result<Value, Error> {
        let path = ep.path();
        let network = || Error {
            category: "service",
            ..Error::local(&format!(
                "千川接口暂时无法连接（{path}）。{}",
                crate::errors::api_text("service").1
            ))
        };
        let response = self
            .client
            .execute(self.request(ep, params, token)?)
            .map_err(|_| network())?;
        let http = response.status().as_u16();
        let after = response
            .headers()
            .get("Retry-After")
            .and_then(|v| v.to_str().ok())
            .and_then(retry_after);
        let request_id = response
            .headers()
            .get("X-Request-Id")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let bytes = response.bytes().map_err(|_| network())?;
        let parsed = serde_json::from_slice::<Value>(&bytes);
        let code = parsed.as_ref().ok().and_then(|v| v["code"].as_i64());
        let request_id = request_id
            .or_else(|| {
                parsed
                    .as_ref()
                    .ok()?
                    .get("request_id")?
                    .as_str()
                    .map(str::to_owned)
            })
            .filter(|s| {
                s.len() <= 128
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            });
        let status = (!(200..300).contains(&http)).then_some(http);
        if status.is_some() || code.is_some_and(|c| c != 0) {
            let code = code.filter(|v| *v != 0);
            let category = classify(code, status, false);
            let msg = match status {
                Some(s) => format!(
                    "千川 HTTP {s}（{path}）{}",
                    code.map(|c| format!("，平台错误码 {c}"))
                        .unwrap_or_default()
                ),
                None => format!(
                    "千川 {}（{path}） {}",
                    code.unwrap(),
                    crate::errors::api_text(category).0
                ),
            };
            return Err(Error {
                category,
                message: format!(
                    "{}。{}",
                    msg.trim_end_matches('。'),
                    crate::errors::api_text(category).1
                ),
                business_code: code,
                status,
                retry_after: after,
                request_id,
            });
        }
        let result = parsed.map_err(|_| Error::local(&format!("千川连接或响应无效（{path}）")))?;
        if code.is_none() {
            return Err(Error::local(&format!("千川响应缺少状态码（{path}）")));
        }
        if !result["data"].is_object() {
            return Err(Error::local(&format!("千川响应缺少数据（{path}）")));
        }
        if result["data"]
            .get("advertiser_id")
            .is_some_and(|v| crate::id(v).as_deref().ok() != Some(self.advertiser.as_str()))
        {
            return Err(Error::local("接口返回的广告账户与当前投放户不符。"));
        }
        Ok(result["data"].clone())
    }
    pub(crate) fn read(&self, ep: Endpoint, params: &Value) -> Result<Value, Error> {
        let mut gate = self.gate.lock().unwrap();
        for key in [None, Some(ep)] {
            if let Some((until, e)) = gate.holds.get(&key)
                && *until > Instant::now()
            {
                let mut e = e.clone();
                let seconds = until
                    .saturating_duration_since(Instant::now())
                    .as_secs_f64()
                    .ceil() as u64;
                e.retry_after = Some(seconds);
                let capped = e.message.contains("Retry-After 超过 3600 秒");
                e.message = format!(
                    "已暂停读取，{seconds} 秒后可重试。{}{}",
                    if capped {
                        "Retry-After 超过 3600 秒，已按上限暂停。"
                    } else {
                        ""
                    },
                    crate::errors::api_text(e.category).1
                );
                return Err(e);
            }
        }
        let token = self
            .provider
            .current(&self.advertiser)
            .map_err(|s| Error::local(&s))?;
        let token = token.trim();
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Error::local("请填写有效的 Access-Token"));
        }
        for attempt in 0..3 {
            if let Some(last) = gate.last {
                thread::sleep(Duration::from_millis(200).saturating_sub(last.elapsed()))
            }
            let slot = Slot::acquire();
            gate.last = Some(Instant::now());
            let result = self.response(ep, params, token);
            drop(slot);
            let mut err = match result {
                Ok(data) => return Ok(data),
                Err(e) => e,
            };
            if err.category == "auth" {
                self.provider.invalidate(&self.advertiser, token)
            }
            let retry = err.category == "rate_limit"
                || err.category == "service"
                    && matches!(err.status, None | Some(408 | 500 | 502 | 503 | 504));
            let after = err.retry_after.unwrap_or(0);
            if retry && attempt < 2 && after <= 2 {
                thread::sleep(
                    Duration::from_secs(after).max(Duration::from_millis(500 << attempt)),
                );
                continue;
            }
            if matches!(
                err.category,
                "rate_limit" | "service" | "auth" | "permission" | "forbidden"
            ) {
                if after > 3600 {
                    err.retry_after = Some(3600);
                    err.message
                        .push_str("Retry-After 超过 3600 秒，已按上限暂停。")
                }
                gate.holds.insert(
                    (err.category != "rate_limit").then_some(ep),
                    (
                        Instant::now() + Duration::from_secs(after.clamp(30, 3600)),
                        err.clone(),
                    ),
                );
            }
            return Err(err);
        }
        unreachable!()
    }
    pub fn validate_account_access(&self) -> Result<(), Error> {
        let data = self.read(
            Endpoint::Authors,
            &json!({
                "advertiser_id":crate::pages::integer(&self.advertiser)?,
                "page":1,
                "page_size":10,
                "filtering":{"marketing_goal":"VIDEO_PROM_GOODS"},
            }),
        )?;
        crate::pages::list(&data["aweme_id_list"])?;
        Ok(())
    }
    pub fn validate(&self) -> Result<Value, Error> {
        let a: Value = serde_json::from_str(&self.advertiser).unwrap();
        let data = self.read(Endpoint::Validate, &json!({"advertiser_ids":[a]}))?;
        let row = data["list"]
            .as_array()
            .and_then(|rows| {
                rows.iter().find(|r| {
                    crate::id(&r["advertiser_id"]).as_deref().ok() == Some(&self.advertiser)
                })
            })
            .ok_or_else(|| Error::local("接口未返回所填千川账户，请检查账户授权"))?;
        Ok(
            json!({"id":self.advertiser,"ecp_type":row["ecp_type"],"shop_business_type":row["shop_business_type"]}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct NoCredentials;
    impl TokenProvider for NoCredentials {
        fn current(&self, _: &str) -> Result<String, String> {
            panic!("request inspection must not obtain a live token")
        }
        fn invalidate(&self, _: &str, _: &str) {}
    }
    #[test]
    fn inspect_every_prepared_read() {
        use Endpoint::*;
        let reader =
            Reader::loopback("100001", Arc::new(NoCredentials), 1, Duration::from_secs(1)).unwrap();
        for endpoint in [Validate, Authors, Products, Accounts, Videos, Plans, Detail] {
            let r = reader
                .request(endpoint, &json!({}), "inspection-only")
                .unwrap();
            assert_eq!(r.method(), reqwest::Method::GET);
            assert_eq!(r.url().host_str(), Some("127.0.0.1"));
            assert_eq!(
                r.url().path(),
                format!("/open_api/v1.0/qianchuan/{}/", endpoint.path())
            );
            assert!(r.body().is_none());
        }
    }
    #[test]
    fn retry_headers_are_bounded_without_overflow() {
        assert_eq!(retry_after("000002"), Some(2));
        assert_eq!(retry_after("000"), Some(0));
        assert_eq!(retry_after(&"9".repeat(2000)), Some(3601));
        assert_eq!(retry_after("-2"), None);
        assert_eq!(retry_after("Sun, 06 Nov 1994 08:49:37 GMT"), Some(0));
    }
}
