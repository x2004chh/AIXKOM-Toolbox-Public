use super::{OAuthError, Secret};
use regex::Regex;
use reqwest::{blocking::Client, header::HeaderValue, redirect::Policy};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fmt, io::Read, time::Duration};
use url::Url;

pub const CALLBACK_PATH: &str = "/oauth/qianchuan/callback";
pub const CALLBACK_PORT: u16 = 17645;
pub const REDIRECT_URI: &str = "http://127.0.0.1:17645/oauth/qianchuan/callback";
const DEFAULT_AUTH: &str = "https://qianchuan.jinritemai.com/openapi/qc/audit/oauth.html";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountEndpoint {
    Roots,
    StandardV3,
    Standard,
    Enterprise,
    Team,
    Tree,
    Shop,
    Agent,
}
impl AccountEndpoint {
    pub fn path(self) -> &'static str {
        match self {
            Self::Roots => "/open_api/oauth2/advertiser/get/",
            Self::StandardV3 => "/open_api/v3.0/customer_center/account/list/",
            Self::Standard => "/open_api/2/customer_center/advertiser/list/",
            Self::Enterprise => "/open_api/v3.0/ebp/advertiser_all/list/",
            Self::Team => "/open_api/2/ebp/advertiser/list/",
            Self::Tree => "/open_api/2/ebp/level/get/",
            Self::Shop => "/open_api/v1.0/qianchuan/shop/advertiser/list/",
            Self::Agent => "/open_api/2/agent/advertiser/select/",
        }
    }
}

pub struct Transport {
    client: Client,
    account_client: Client,
    #[cfg(any(test, feature = "test-doubles"))]
    port: Option<u16>,
    #[cfg(feature = "test-doubles")]
    fault: Option<TestFault>,
}
#[cfg(feature = "test-doubles")]
#[derive(Clone, Copy)]
pub enum TestFault {
    MissingCertificate,
    Configuration,
    Certificate,
    Network,
    RefreshCertificate,
}
impl fmt::Debug for Transport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OAuthTransport")
    }
}
pub struct TokenData(pub(super) Value);
impl fmt::Debug for TokenData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TokenData([REDACTED])")
    }
}

#[derive(Debug)]
pub struct AccountError {
    pub message: String,
    pub code: Option<i64>,
    pub limit: bool,
}
impl AccountError {
    pub(super) fn local(message: &str) -> Self {
        Self {
            message: message.into(),
            code: None,
            limit: false,
        }
    }
    pub fn token_invalid(&self) -> bool {
        matches!(self.code, Some(40102 | 40104))
    }
}

impl Transport {
    #[cfg(feature = "test-doubles")]
    pub fn with_fault(mut self, fault: TestFault) -> Self {
        self.fault = Some(fault);
        self
    }
    pub fn check_authorization_transport(&self) -> Result<(), OAuthError> {
        #[cfg(feature = "test-doubles")]
        match self.fault {
            Some(TestFault::MissingCertificate) => {
                return Err(OAuthError::local(
                    "工具箱缺少建立安全连接所需的证书文件。请修复工具箱安装包后再发起授权。",
                ));
            }
            Some(TestFault::Configuration) => {
                return Err(OAuthError::local(
                    "工具箱无法加载本机的 HTTPS 证书配置。请检查本机证书配置后再发起授权。",
                ));
            }
            _ => {}
        }
        // The already-built rustls clients are the exact configurations used for exchange/renew.
        Ok(())
    }
    pub fn production() -> Result<Self, OAuthError> {
        #[cfg(feature = "test-doubles")]
        {
            Err(OAuthError::local("测试构建必须配置回环服务。"))
        }
        #[cfg(not(feature = "test-doubles"))]
        {
            Self::build(None)
        }
    }
    #[cfg(any(test, feature = "test-doubles"))]
    pub fn loopback(port: u16) -> Result<Self, OAuthError> {
        if port == 0 || port == CALLBACK_PORT {
            return Err(OAuthError::local("回环端口无效。"));
        }
        Self::build(Some(port))
    }
    fn build(port: Option<u16>) -> Result<Self, OAuthError> {
        let client = |seconds| {
            let mut b = Client::builder()
                .redirect(Policy::none())
                .retry(reqwest::retry::never())
                .timeout(Duration::from_secs(seconds));
            if port.is_some() {
                b = b.no_proxy();
            }
            b.build().map_err(|_| {
                OAuthError::local(
                    "工具箱无法加载本机的 HTTPS 证书配置。请检查本机证书配置后再发起授权。",
                )
            })
        };
        Ok(Self {
            client: client(15)?,
            account_client: client(12)?,
            #[cfg(any(test, feature = "test-doubles"))]
            port,
            #[cfg(feature = "test-doubles")]
            fault: None,
        })
    }
    fn endpoint(&self, host: &str, path: &str) -> String {
        #[cfg(any(test, feature = "test-doubles"))]
        if let Some(p) = self.port {
            return format!("http://127.0.0.1:{p}{path}");
        }
        format!("https://{host}{path}")
    }
    pub fn exchange(
        &self,
        app: &str,
        secret: &Secret,
        code: &Secret,
    ) -> Result<TokenData, OAuthError> {
        self.token_request("exchange", app, secret, "auth_code", code)
    }
    pub fn renew(
        &self,
        app: &str,
        secret: &Secret,
        token: &Secret,
    ) -> Result<TokenData, OAuthError> {
        self.token_request("refresh", app, secret, "refresh_token", token)
    }
    fn token_request(
        &self,
        stage: &str,
        app: &str,
        secret: &Secret,
        key: &str,
        value: &Secret,
    ) -> Result<TokenData, OAuthError> {
        let hint = if stage == "refresh" {
            "工具箱会自动重试，请检查网络。"
        } else {
            "请重新发起授权。"
        };
        #[cfg(feature = "test-doubles")]
        match self.fault {
            Some(TestFault::Certificate) => {
                return Err(OAuthError::local(&format!(
                    "无法验证巨量开放平台的 HTTPS 证书，请核对本机时间和证书配置。{hint}"
                )));
            }
            Some(TestFault::RefreshCertificate) if stage == "refresh" => {
                return Err(OAuthError::local(&format!(
                    "无法验证巨量开放平台的 HTTPS 证书，请核对本机时间和证书配置。{hint}"
                )));
            }
            Some(TestFault::Network) => {
                return Err(OAuthError::local(&format!(
                    "无法取得巨量开放平台的令牌响应。{}",
                    if stage == "refresh" {
                        hint
                    } else {
                        "请检查网络后重新发起授权。"
                    }
                )));
            }
            _ => {}
        }
        let path = if stage == "refresh" {
            "/open_api/oauth2/refresh_token/"
        } else {
            "/open_api/oauth2/access_token/"
        };
        let mut fields = json!({"app_id":app.parse::<i64>().map_err(|_|OAuthError::local("请填写完整的数字App ID。"))?,"secret":secret.expose()});
        fields[key] = json!(value.expose());
        let body =
            serde_json::to_vec(&fields).map_err(|_| OAuthError::local("令牌请求参数无效。"))?;
        let response = self
            .client
            .post(self.endpoint("api.oceanengine.com", path))
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .body(body)
            .send();
        let response = response.map_err(|e| {
            let message = if e.is_connect() && e.source_chain_text_is_certificate() {
                format!("无法验证巨量开放平台的 HTTPS 证书，请核对本机时间和证书配置。{hint}")
            } else if stage == "refresh" {
                format!("无法取得巨量开放平台的令牌响应。{hint}")
            } else {
                "无法取得巨量开放平台的令牌响应。请检查网络后重新发起授权。".into()
            };
            OAuthError::local(&message)
        })?;
        let status = response.status().as_u16();
        let mut bytes = Vec::new();
        response
            .take(1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| {
                OAuthError::local(&format!(
                    "无法取得巨量开放平台的令牌响应。{}",
                    if stage == "refresh" {
                        hint
                    } else {
                        "请检查网络后重新发起授权。"
                    }
                ))
            })?;
        if bytes.len() > 1024 * 1024 {
            return Err(OAuthError::local(&format!(
                "巨量开放平台的令牌响应超过读取上限。{hint}"
            )));
        }
        let payload = serde_json::from_slice::<Value>(&bytes);
        if status != 200 {
            return Err(token_failure(
                stage,
                payload.as_ref().unwrap_or(&Value::Null),
                status,
                &[secret.expose(), value.expose()],
            ));
        }
        let malformed = || OAuthError::local(&format!("无法识别巨量开放平台的令牌响应。{hint}"));
        let p = payload.map_err(|_| malformed())?;
        let code = p["code"].as_i64().ok_or_else(malformed)?;
        if code != 0 {
            return Err(token_failure(
                stage,
                &p,
                status,
                &[secret.expose(), value.expose()],
            ));
        }
        let data = p["data"].as_object().ok_or_else(malformed)?;
        let mut result = serde_json::Map::new();
        for k in [
            "access_token",
            "advertiser_ids",
            "expires_in",
            "refresh_token",
            "refresh_token_expires_in",
        ] {
            if let Some(v) = data.get(k) {
                result.insert(k.into(), v.clone());
            }
        }
        Ok(TokenData(Value::Object(result)))
    }
    pub fn account(
        &self,
        ep: AccountEndpoint,
        params: &Value,
        token: &Secret,
    ) -> Result<Value, AccountError> {
        let host = if matches!(ep, AccountEndpoint::Standard | AccountEndpoint::Agent) {
            "ad.oceanengine.com"
        } else {
            "api.oceanengine.com"
        };
        let mut url = Url::parse(&self.endpoint(host, ep.path()))
            .map_err(|_| AccountError::local("账户接口连接失败，请检查网络"))?;
        for (k, v) in params
            .as_object()
            .ok_or_else(|| AccountError::local("无法读取官方账户数据"))?
        {
            url.query_pairs_mut().append_pair(
                k,
                &v.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string()),
            );
        }
        let mut header = HeaderValue::from_str(token.expose())
            .map_err(|_| AccountError::local("无法读取官方账户数据"))?;
        header.set_sensitive(true);
        let response = self
            .account_client
            .get(url)
            .header("Access-Token", header)
            .header("Accept", "application/json")
            .send()
            .map_err(|_| AccountError::local("账户接口连接失败，请检查网络"))?;
        let status = response.status().as_u16();
        let mut raw = Vec::new();
        response
            .take(8 * 1024 * 1024 + 1)
            .read_to_end(&mut raw)
            .map_err(|_| AccountError::local("账户接口连接失败，请检查网络"))?;
        if raw.len() > 8 * 1024 * 1024 {
            return Err(AccountError::local("账户列表超过单次响应上限"));
        }
        let p = serde_json::from_slice::<Value>(&raw).unwrap_or(Value::Null);
        let code = p["code"].as_i64();
        if matches!(code, Some(40102 | 40104)) {
            return Err(AccountError {
                message: "千川访问令牌已失效，请重新授权".into(),
                code,
                limit: false,
            });
        }
        if status != 200 {
            return Err(AccountError {
                message: format!("官方接口返回 HTTP {status}"),
                code: Some(status as i64),
                limit: false,
            });
        }
        let code = code.ok_or_else(|| AccountError::local("官方账户响应结构不完整"))?;
        if code != 0 {
            return Err(AccountError {
                message: format!("官方账户接口返回错误码 {code}"),
                code: Some(code),
                limit: false,
            });
        }
        if !p["data"].is_object() {
            return Err(AccountError::local("官方响应缺少账户数据"));
        }
        Ok(p["data"].clone())
    }
}

// Inspect TLS source messages in memory only. They are never formatted into a public error.
trait CertificateError {
    fn source_chain_text_is_certificate(&self) -> bool;
}
impl CertificateError for reqwest::Error {
    fn source_chain_text_is_certificate(&self) -> bool {
        use std::error::Error;
        let mut e = self.source();
        while let Some(v) = e {
            if v.to_string().to_ascii_lowercase().contains("certificate") {
                return true;
            }
            e = v.source();
        }
        false
    }
}

pub(super) fn token_failure(stage: &str, p: &Value, status: u16, private: &[&str]) -> OAuthError {
    let code = p["code"].as_i64();
    let reason = p["message"]
        .as_str()
        .unwrap_or("")
        .chars()
        .take(1200)
        .collect::<String>()
        .to_lowercase();
    let api = crate::classify::classify(code, Some(status), false);
    let rejected = |subject: &str| {
        let bad = r"(?:invalid|incorrect|expired|revoked|used|mismatch|does not match|not match|not exist|无效|失效|过期|已使用|被使用|使用过|不正确|错误|非法|不合法|不一致|不匹配|不存在|撤销)";
        let join = r"[\s:：=_-]*(?:(?:is|has been|already|已被|已经|已|被|校验)[\s:：=_-]*){0,2}";
        Regex::new(&format!(
            "(?:{subject}){join}{bad}|{bad}{join}(?:{subject})"
        ))
        .unwrap()
        .is_match(&reason)
    };
    let (category,message,mut action)=if api=="rate_limit" { (api,"巨量开放平台暂时限制了令牌请求频率。","待平台限流结束后再重试。") }
    else if api=="service" { (api,"巨量开放平台暂未完成令牌请求。","稍后重试。") }
    else if stage=="refresh" && code.is_some_and(|c|c!=0) && rejected(r"refresh[_ -]?token|刷新令牌|续期凭证") { ("refresh_expired","平台明确提示续期凭证失效。","在工具箱重新发起官方授权。") }
    else if rejected(r"(?:app[_ -]?)?secret|应用密钥|密钥") { ("app_credentials","平台未通过应用密钥校验。","在巨量开放平台打开此应用详情，将同一应用的 App ID 和最新 App Secret 填入工具箱后重新授权。") }
    else if rejected(r"redirect[_ -]?uri|回调地址") { ("redirect_uri","平台未通过回调地址校验。","将工具箱显示的完整回调地址与开放平台此应用登记的地址逐字核对，再重新授权。") }
    else if rejected(r"auth[_ -]?code|授权码") { ("authorization_code","平台未接受本次授权码。","从工具箱重新打开官方授权页，在新打开的页面完成授权。") }
    else if rejected(r"app[_ -]?id|应用编号") { ("app_id","平台未通过 App ID 校验。","核对工具箱的 App ID 与生成官方授权链接的应用是否一致。") }
    else if Regex::new(r"ip.{0,15}(?:不在|未加入|未配置).{0,10}白名单|ip.{0,18}not (?:in|on).{0,12}(?:white|allow)list").unwrap().is_match(&reason) { ("ip_allowlist","平台提示请求 IP 未获准访问。","在开放平台核对此应用的 IP 白名单。") }
    else if api=="permission" { (api,"巨量开放平台拒绝了本次令牌请求。","在开放平台的应用详情核对应用状态及千川授权权限。具体限制可凭平台请求编号查询。") }
    else if matches!(api,"auth"|"forbidden"|"quota"|"invalid_input") { let (m,a)=crate::errors::api_text(api); (api,m,a) }
    else { ("platform","巨量开放平台未完成本次令牌请求。","在开放平台核对此应用的授权记录。") };
    let mut secrets = private.to_vec();
    for k in [
        "access_token",
        "refresh_token",
        "auth_code",
        "secret",
        "state",
    ] {
        if let Some(s) = p["data"][k].as_str().filter(|s| !s.is_empty()) {
            secrets.push(s);
        }
    }
    let rid = p["request_id"]
        .as_str()
        .filter(|r| {
            (16..=64).contains(&r.len())
                && r.bytes().all(|c| c.is_ascii_hexdigit())
                && !secrets
                    .iter()
                    .filter(|s| !s.is_empty())
                    .any(|s| r.to_lowercase().contains(&s.to_lowercase()))
        })
        .unwrap_or("");
    if category == "permission" && rid.is_empty() {
        action = "在开放平台的应用详情核对应用状态及千川授权权限，再查看该应用的授权记录。";
    }
    let detail = json!({"stage":stage,"category":category,"platform_code":code,"http_status":status,"request_id":rid,"message":message,"action":action});
    let mut text = message.to_owned();
    if let Some(c) = code {
        text.push_str(&format!("平台错误码 {c}。"));
    }
    if status != 200 {
        text.push_str(&format!("HTTP {status}。"));
    }
    text.push_str(action);
    OAuthError {
        message: text,
        detail: Some(detail),
        expired: category == "refresh_expired",
    }
}

pub(super) fn fields(query: &str) -> Result<BTreeMap<String, String>, ()> {
    if query.is_empty() {
        return Ok(BTreeMap::new());
    }
    let raw = query.split('&').collect::<Vec<_>>();
    if raw.len() > 32 {
        return Err(());
    }
    let mut result = BTreeMap::new();
    for part in raw {
        if !part.contains('=') {
            return Err(());
        }
        let pairs = url::form_urlencoded::parse(part.as_bytes()).collect::<Vec<_>>();
        if pairs.len() != 1
            || result
                .insert(pairs[0].0.to_string(), pairs[0].1.to_string())
                .is_some()
        {
            return Err(());
        }
    }
    Ok(result)
}
pub(super) fn authorize_url(
    raw: Option<&Value>,
    app: &str,
    nonce: &str,
    redirect: &str,
) -> Result<String, OAuthError> {
    let malformed = || {
        OAuthError::local(
            "无法识别这个授权链接。可以留空，也可以从巨量开放平台的应用详情复制完整的官方授权 URL。",
        )
    };
    let raw = match raw {
        None | Some(Value::Null) => "",
        Some(Value::String(s)) => s.trim(),
        _ => return Err(malformed()),
    };
    let raw = if raw.is_empty() { DEFAULT_AUTH } else { raw };
    if raw == redirect {
        return Err(OAuthError::local(
            "这里填的是本机回调地址。请将它登记在巨量开放平台的应用回调设置中，工具箱里的授权链接可以留空。",
        ));
    }
    if raw.len() > 8192 || raw.chars().any(|c| c < ' ' || c == '\u{7f}') {
        return Err(malformed());
    }
    let u = Url::parse(raw).map_err(|_| malformed())?;
    let host = u.host_str().unwrap_or("");
    // Url normalizes dot segments and backslashes; Python urlsplit does not.
    let after_scheme = raw
        .split_once("://")
        .map(|(_, tail)| tail)
        .ok_or_else(malformed)?;
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let raw_path = after_scheme
        .get(authority.len()..)
        .unwrap_or("")
        .split(['?', '#'])
        .next()
        .unwrap_or("");
    if (authority != host && authority != format!("{host}:443"))
        || raw_path != u.path()
        || raw.contains('\\')
    {
        return Err(malformed());
    }
    if u.scheme() != "https"
        || !u.username().is_empty()
        || u.password().is_some()
        || u.port().is_some_and(|p| p != 443)
        || u.fragment().is_some()
    {
        return Err(malformed());
    }
    let allowed = matches!(
        (host, u.path()),
        ("qianchuan.jinritemai.com", "/openapi/qc/audit/oauth.html")
            | (
                "open.oceanengine.com",
                "/qc/audit/oauth.html" | "/audit/oauth.html"
            )
            | (
                "ad.oceanengine.com",
                "/openapi/qc/audit/oauth.html" | "/openapi/audit/oauth.html"
            )
    );
    if !allowed {
        if host == "qianchuan.jinritemai.com" && !u.path().starts_with("/openapi/") {
            return Err(OAuthError::local(
                "这里填的是千川投放后台地址。请清空可选的授权链接，保留 App ID 和 App Secret 后重新发起授权。",
            ));
        }
        return Err(malformed());
    }
    let p = fields(u.query().unwrap_or("")).map_err(|_| malformed())?;
    if p.get("app_id").is_some_and(|v| v != app) {
        return Err(OAuthError::local(
            "官方授权链接中的 App ID 与填写的 App ID 不同。",
        ));
    }
    if p.get("redirect_uri").is_some_and(|v| v != redirect) {
        return Err(OAuthError::local(
            "官方授权链接中的 redirect_uri 与本机回调地址不同，请在应用详情核对。",
        ));
    }
    let mut url = Url::parse(&format!("https://{host}{}", u.path())).unwrap();
    for k in ["scope", "material_auth", "account_role"] {
        if let Some(v) = p.get(k) {
            url.query_pairs_mut().append_pair(k, v);
        }
    }
    url.query_pairs_mut()
        .append_pair("app_id", app)
        .append_pair("redirect_uri", redirect)
        .append_pair("state", nonce);
    Ok(url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn authorization_hosts_queries_and_callback_are_closed() {
        for raw in [
            DEFAULT_AUTH,
            "https://open.oceanengine.com/qc/audit/oauth.html",
            "https://open.oceanengine.com/audit/oauth.html",
            "https://ad.oceanengine.com/openapi/qc/audit/oauth.html",
            "https://ad.oceanengine.com/openapi/audit/oauth.html",
        ] {
            assert!(authorize_url(Some(&json!(raw)), "12", "synthetic", REDIRECT_URI).is_ok());
        }
        for raw in [
            "https://open.oceanengine.com.evil/audit/oauth.html",
            "http://open.oceanengine.com/audit/oauth.html",
            "https://open.oceanengine.com/audit/oauth.html?x=1&x=2",
            "https://open.oceanengine.com/audit/oauth.html?app_id=13",
        ] {
            assert!(authorize_url(Some(&json!(raw)), "12", "synthetic", REDIRECT_URI).is_err());
        }
    }
    #[test]
    fn token_failures_never_copy_provider_credentials() {
        for code in [40001, 40002, 40100, 40102, 40104, 50000] {
            let p = json!({"code":code,"message":"test-secret invalid secret","data":{"access_token":"test-secret"},"request_id":"not-safe"});
            let e = token_failure("exchange", &p, 200, &["test-secret"]);
            assert!(!format!("{e:?}").contains("test-secret"));
        }
        assert!(
            token_failure(
                "refresh",
                &json!({"code":40001,"message":"refresh_token expired"}),
                200,
                &[]
            )
            .expired
        );
    }
}
