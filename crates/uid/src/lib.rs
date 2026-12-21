use aixkom_contracts::{BridgeErrorCode as Code, BridgeReply};
use regex::Regex;
use reqwest::{blocking::Client, redirect::Policy};
use serde_json::{Value, json};
use std::{io::Read, sync::LazyLock, time::Duration};
use url::Url;

type Issue = (&'static str, &'static str);
const INVALID: Issue = (
    "invalid_input",
    "请填写抖音号（不是昵称），或粘贴完整的主页分享链接。",
);
const URL_ERROR: Issue = ("invalid_url", "请使用抖音官方的 HTTPS 主页或分享链接。");
const NETWORK: Issue = ("network_error", "连接抖音失败，请检查网络后重试。");
const CHANGED: Issue = (
    "response_changed",
    "抖音返回的账号信息格式发生变化，请稍后再试。",
);
const MISMATCH: Issue = (
    "identity_mismatch",
    "返回的账号与输入不一致，已停止输出 UID。",
);
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
static LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"https?://[^\s<>"'，。；]+"#).unwrap());
static SEC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^MS4w[A-Za-z0-9_.-]{12,200}$").unwrap());
static ACCOUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.-]{1,64}$").unwrap());
static PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:抖音号\s*[:：]?\s*|@)").unwrap());

fn allowed(url: &Url) -> Result<(), Issue> {
    if url.scheme() == "https"
        && matches!(
            url.host_str(),
            Some(
                "douyin.com"
                    | "www.douyin.com"
                    | "v.douyin.com"
                    | "m.douyin.com"
                    | "iesdouyin.com"
                    | "www.iesdouyin.com"
            )
        )
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
    {
        Ok(())
    } else {
        Err(URL_ERROR)
    }
}
type CopyText = Box<dyn Fn(&str) -> Result<(), arboard::Error> + Send + Sync>;
pub struct Ctx {
    copy: CopyText,
    client: Client,
    loopback: Option<u16>,
}
impl Ctx {
    pub fn new() -> Result<Self, reqwest::Error> {
        Self::build(None)
    }
    /// Routes every hop to the literal IPv4 loopback after checking its logical destination.
    pub fn loopback(port: u16) -> Result<Self, reqwest::Error> {
        Self::build(Some(port))
    }
    fn build(loopback: Option<u16>) -> Result<Self, reqwest::Error> {
        let mut builder = Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(Policy::none())
            .retry(reqwest::retry::never());
        if loopback.is_some() {
            builder = builder.no_proxy();
        }
        Ok(Self {
            copy: Box::new(|text| arboard::Clipboard::new()?.set_text(text)),
            client: builder.build()?,
            loopback,
        })
    }
    fn fetch(&self, mut url: Url) -> Result<(Vec<u8>, Url), Issue> {
        for _ in 0..=10 {
            allowed(&url)?;
            let mut target = url.clone();
            if let Some(port) = self.loopback {
                target.set_scheme("http").map_err(|_| URL_ERROR)?;
                target.set_host(Some("127.0.0.1")).map_err(|_| URL_ERROR)?;
                target.set_port(Some(port)).map_err(|_| URL_ERROR)?;
            }
            let response = self
                .client
                .get(target)
                .header("Accept-Encoding", "identity")
                .header("Connection", "close")
                .header("User-Agent", UA)
                .header("Accept", "application/json,text/html;q=0.9")
                .header("Referer", "https://www.iesdouyin.com/")
                .send()
                .map_err(|_| NETWORK)?;
            let status = response.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                url = url
                    .join(
                        response
                            .headers()
                            .get("location")
                            .and_then(|v| v.to_str().ok())
                            .ok_or(URL_ERROR)?,
                    )
                    .map_err(|_| URL_ERROR)?;
                continue;
            }
            if matches!(status, 403 | 429) {
                return Err(("platform_limited", "抖音暂时限制了查询，请稍后再试。"));
            }
            if !(200..300).contains(&status) {
                return Err(("http_error", "抖音请求失败，请确认链接有效后重试。"));
            }
            let mut bytes = Vec::new();
            response
                .take(2097153)
                .read_to_end(&mut bytes)
                .map_err(|_| NETWORK)?;
            if bytes.len() > 2097152 {
                return Err((
                    "large_response",
                    "平台返回内容过大，请使用该账号的主页分享链接。",
                ));
            }
            return Ok((bytes, url));
        }
        Err(("http_error", "抖音链接重定向次数过多。"))
    }
    fn parse(&self, input: &str) -> Result<(&'static str, String), Issue> {
        let input = input.trim();
        if input.is_empty() || input.chars().count() > 4096 {
            return Err(("invalid_input", "请输入抖音号或主页分享链接。"));
        }
        if let Some(m) = LINK.find(input) {
            let mut url = Url::parse(
                m.as_str()
                    .trim_end_matches([')', '）', ']', '】', ',', ';', '!']),
            )
            .map_err(|_| URL_ERROR)?;
            allowed(&url)?;
            if url.host_str() == Some("v.douyin.com") {
                url = self.fetch(url)?.1
            }
            let path = url.path().strip_suffix('/').unwrap_or(url.path());
            let id = path
                .strip_prefix("/user/")
                .or_else(|| path.strip_prefix("/share/user/"))
                .filter(|s| SEC.is_match(s))
                .ok_or((
                    "profile_required",
                    "这不是可识别的达人主页链接。请在达人主页点「分享」并复制链接。",
                ))?;
            return Ok(("sec_uid", id.to_owned()));
        }
        if SEC.is_match(input) {
            return Ok(("sec_uid", input.to_string()));
        }
        let handle = PREFIX.replace(input, "");
        if ACCOUNT.is_match(handle.trim()) {
            Ok(("unique_id", handle.trim().to_string()))
        } else {
            Err(INVALID)
        }
    }
    fn user(&self, key: &str, id: &str) -> Result<Value, Issue> {
        let mut url = Url::parse("https://www.iesdouyin.com/web/api/v2/user/info/").unwrap();
        url.query_pairs_mut().append_pair(key, id);
        let data: Value = serde_json::from_slice(&self.fetch(url)?.0).map_err(|_| {
            (
                "platform_limited",
                "抖音返回了验证页面，暂时无法查询。请稍后再试或更换主页分享链接。",
            )
        })?;
        if !data.is_object() {
            return Err(CHANGED);
        }
        if data["status_code"] != 0
            || data["user_info"]["sec_uid"]
                .as_str()
                .unwrap_or_default()
                .is_empty()
        {
            return Err((
                "not_found",
                "未找到这个抖音号，或平台暂不支持查询。请核对抖音号，也可使用主页分享链接。",
            ));
        }
        Ok(data["user_info"].clone())
    }
    fn lookup(&self, input: &str) -> Result<Value, Issue> {
        let (key, id) = self.parse(input)?;
        let mut user = self.user(key, &id)?;
        let sec = scalar(&user["sec_uid"]);
        let handle = scalar(&user["unique_id"]);
        let mut short = scalar(&user["short_id"]);
        if short == "0" {
            short.clear()
        }
        if key == "sec_uid" {
            if id != sec {
                return Err(MISMATCH);
            }
        } else {
            if !handle.eq_ignore_ascii_case(&id) && !short.eq_ignore_ascii_case(&id) {
                return Err(MISMATCH);
            }
            user = self.user("sec_uid", &sec)?;
            if user["sec_uid"] != sec
                || scalar(&user["unique_id"]) != handle
                || (!handle.eq_ignore_ascii_case(&id)
                    && !scalar(&user["short_id"]).eq_ignore_ascii_case(&id))
            {
                return Err(MISMATCH);
            }
        }
        let (uid, source) = numeric_uid(&user)?;
        let avatar = user["avatar_thumb"]["url_list"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .find(|s| {
                Url::parse(s).is_ok_and(|u| {
                    u.scheme() == "https"
                        && u.host_str().is_some_and(|h| h.ends_with(".douyinpic.com"))
                })
            })
            .unwrap_or_default();
        Ok(json!({
            "uid":uid,
            "nickname":scalar(&user["nickname"]),
            "douyin_id":if handle.is_empty(){short}else{handle},
            "sec_uid":sec,
            "profile_url":format!("https://www.douyin.com/user/{sec}"),
            "avatar":avatar,
            "source":source,
            "queried_at":chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs,false),
            "status":if uid.is_empty(){"uid_unavailable"}else{"success"},
            "message":if uid.is_empty(){"已找到账号，但公开信息未返回数字 UID。可能未展示橱窗；请到精选联盟核验。"}else{"已取得数字 UID；在精选联盟识别后核对昵称与账号。"},
        }))
    }
}
fn scalar(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}
pub fn valid_uid(s: &str) -> bool {
    !s.is_empty() && s.len() <= 25 && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit())
}
pub fn numeric_uid(user: &Value) -> Result<(String, String), Issue> {
    let mut uid = scalar(&user["uid"]);
    let mut sources = Vec::new();
    if valid_uid(&uid) {
        sources.push("抖音公开账号信息的 UID 字段")
    } else {
        uid.clear()
    }
    for card in user["card_entries"].as_array().into_iter().flatten() {
        let Some(url) = card["goto_url"].as_str().and_then(|s| Url::parse(s).ok()) else {
            continue;
        };
        if url.scheme() != "sslocal" || url.authority() != "goods" || url.path() != "/shop" {
            continue;
        }
        let params = |key: &str| {
            url.query_pairs()
                .filter(|(k, v)| k == key && !v.is_empty())
                .map(|(_, v)| v.into_owned())
                .collect::<Vec<_>>()
        };
        if params("sec_uid") != [scalar(&user["sec_uid"])] {
            continue;
        }
        let ids = params("uid");
        if ids.len() != 1 || !valid_uid(&ids[0]) {
            continue;
        }
        if !uid.is_empty() && uid != ids[0] {
            return Err((
                "identity_conflict",
                "平台返回了不一致的账号标识，已停止输出 UID。请在精选联盟核对账号。",
            ));
        }
        uid = ids[0].clone();
        if sources.last() != Some(&"该账号公开橱窗链接的 UID 参数") {
            sources.push("该账号公开橱窗链接的 UID 参数")
        }
    }
    if sources.is_empty() {
        sources.push("平台公开信息未返回数字 UID")
    }
    Ok((uid, sources.join("、")))
}
pub fn handle(method: &str, args: &[Value], ctx: &Ctx) -> BridgeReply {
    let res = match (method, args) {
        ("query_uid", [Value::String(s)]) => ctx.lookup(s),
        ("copy_uid", [Value::String(s)]) if valid_uid(s) => {
            (ctx.copy)(s).map(|_| Value::Null).map_err(|_| {
                (
                    "clipboard_unavailable",
                    "剪贴板暂不可用，可选中数字 UID 后按 Ctrl+C 复制。",
                )
            })
        }
        ("copy_uid", _) => Err(("invalid_input", "请先查询有效的数字 UID。")),
        _ => Err(("invalid_input", "请输入抖音号或主页分享链接。")),
    };
    match res {
        Ok(v) => BridgeReply::success(v),
        Err((code, msg)) => BridgeReply::failure(
            if code == "invalid_input" {
                Code::InvalidArgs
            } else {
                Code::Internal
            },
            msg,
            Some(json!({"code":code})),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copy_preserves_long_text_and_rejects_json_numbers() {
        let mut ctx = Ctx::loopback(1).unwrap();
        let text = "9876543210987654321098765";
        ctx.copy = Box::new(move |v| {
            assert_eq!(v, text);
            Ok(())
        });
        assert_eq!(
            serde_json::to_value(handle("copy_uid", &[json!(text)], &ctx)).unwrap()["ok"],
            true
        );
        let number: Value = serde_json::from_str(text).unwrap();
        assert_eq!(
            serde_json::to_value(handle("copy_uid", &[number], &ctx)).unwrap()["ok"],
            false
        );
    }
}
