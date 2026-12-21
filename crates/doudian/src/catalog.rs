use hmac::{Hmac, Mac};
use reqwest::{
    Method,
    blocking::{Client, Request},
    redirect::Policy,
};
use serde_json::{Value, json};
use sha2::Sha256;
use std::{
    collections::HashSet,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use url::Url;

const METHOD: &str = "product.listV2";
const PATH: &str = "/product/listV2";
pub const READ_ONLY_POST_ALLOWLIST: &[(&str, &str, &str)] = &[("doudian", "POST", PATH)];

fn allowed_request(method: &Method, url: &Url) -> bool {
    if !READ_ONLY_POST_ALLOWLIST.contains(&("doudian", method.as_str(), url.path())) {
        return false;
    }
    let mut names = url
        .query_pairs()
        .filter(|(k, _)| k == "method")
        .map(|(_, v)| v);
    names.next().as_deref() == Some("product.listV2") && names.next().is_none()
}
pub struct Catalog {
    client: Client,
    endpoint: Url,
    app_key: String,
    secret: String,
    token: String,
    expected_shop: Option<String>,
}
impl Catalog {
    pub fn new(app_key: &str, secret: &str, token: &str) -> Result<Self, String> {
        Self::build(app_key, secret, token, None)
    }
    pub fn loopback(app_key: &str, secret: &str, token: &str, port: u16) -> Result<Self, String> {
        Self::build(app_key, secret, token, Some(port))
    }
    fn build(app_key: &str, secret: &str, token: &str, port: Option<u16>) -> Result<Self, String> {
        if [app_key, secret, token].iter().any(|v| v.trim().is_empty()) {
            return Err("请完整填写抖店应用 Key、Secret 和店铺授权令牌。".into());
        }
        let mut builder = Client::builder()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(25));
        let origin = if let Some(p) = port {
            builder = builder.no_proxy();
            format!("http://127.0.0.1:{p}")
        } else {
            "https://openapi-fxg.jinritemai.com".into()
        };
        Ok(Self {
            client: builder.build().map_err(|_| "抖店目录连接初始化失败。")?,
            endpoint: Url::parse(&format!("{origin}{PATH}")).unwrap(),
            app_key: app_key.trim().into(),
            secret: secret.trim().into(),
            token: token.trim().into(),
            expected_shop: None,
        })
    }
    pub fn for_shop(mut self, shop_id: &str) -> Result<Self, String> {
        if shop_id.is_empty() || !shop_id.bytes().all(|b| b.is_ascii_digit()) {
            return Err("店铺 ID 无效。".into());
        }
        self.expected_shop = Some(shop_id.into());
        Ok(self)
    }
    fn request(&self, cursor: &str, timestamp: &str) -> Result<Request, String> {
        let mut params = json!({"status":0,"check_status":3,"use_cursor":true,"size":100,"page":1});
        if !cursor.is_empty() {
            params["cursor_id"] = json!(cursor)
        }
        params.sort_all_objects();
        let body = params.to_string();
        let content = format!(
            "{s}app_key{k}method{METHOD}param_json{body}timestamp{timestamp}v2{s}",
            s = self.secret,
            k = self.app_key
        );
        let mut mac = Hmac::<Sha256>::new_from_slice(self.secret.as_bytes())
            .map_err(|_| "抖店签名初始化失败。")?;
        mac.update(content.as_bytes());
        let sign = format!("{:x}", mac.finalize().into_bytes());
        let mut url = self.endpoint.clone();
        url.query_pairs_mut().extend_pairs([
            ("method", METHOD),
            ("app_key", &self.app_key),
            ("access_token", &self.token),
            ("timestamp", timestamp),
            ("v", "2"),
            ("sign", &sign),
            ("sign_method", "hmac-sha256"),
        ]);
        let method = Method::POST;
        if !allowed_request(&method, &url) {
            return Err("抖店接口未获只读授权。".into());
        }
        self.client
            .request(method, url)
            .header("Accept-Encoding", "identity")
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .body(body)
            .build()
            .map_err(|_| "抖店目录请求无效。".into())
    }
    fn page(&self, cursor: &str) -> Result<Value, String> {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "系统时间无效。")?
            .as_secs();
        let response = self
            .client
            .execute(self.request(cursor, &timestamp.to_string())?)
            .map_err(|_| "抖店商品目录网络请求失败，请检查连接后重试。")?;
        if response.status().as_u16() != 200 {
            return Err(format!(
                "抖店商品目录请求失败，HTTP {}。",
                response.status().as_u16()
            ));
        }
        let result: Value =
            serde_json::from_reader(response).map_err(|_| "抖店商品目录未返回有效 JSON。")?;
        if !result.is_object() {
            return Err("抖店商品目录响应格式异常。".into());
        }
        let code = scalar(&result["code"]);
        if code != "10000" {
            return Err(format!(
                "抖店商品目录读取失败（{}），请核对店铺授权、商品查询权限及调用频次。",
                if !code.is_empty() && code.bytes().all(|b| b.is_ascii_digit()) {
                    &code
                } else {
                    "未知"
                }
            ));
        }
        Ok(result["data"].clone())
    }
    pub fn catalog(&self) -> Result<Vec<Value>, String> {
        let mut shop = self.expected_shop.clone();
        let mut cursor = String::new();
        let mut cursors = HashSet::new();
        let mut ids = HashSet::new();
        let mut items = Vec::new();
        let mut total = None;
        loop {
            let page = self.page(&cursor)?;
            let check_shop = |observed: &Value, shop: &mut Option<String>| -> Result<(), String> {
                if observed.is_null() {
                    return Ok(());
                }
                let id = scalar(observed);
                if id.is_empty()
                    || !id.bytes().all(|b| b.is_ascii_digit())
                    || shop.as_ref().is_some_and(|s| s != &id)
                {
                    return Err("抖店目录返回的店铺与授权范围不符。".into());
                }
                *shop = Some(id);
                Ok(())
            };
            check_shop(&page["shop_id"], &mut shop)?;
            let rows = page["data"]
                .as_array()
                .ok_or("抖店目录缺少商品列表，未能完整扫描。")?;
            let raw = scalar(&page["total"]);
            let count = raw
                .parse::<usize>()
                .ok()
                .filter(|_| raw.bytes().all(|b| b.is_ascii_digit()))
                .ok_or("抖店目录未返回有效的商品总数。")?;
            if total.replace(count).is_some_and(|v| v != count) {
                return Err("扫描期间店铺商品总数已变动，请重新扫描。".into());
            }
            if rows.is_empty() {
                if count != items.len() && !(count == 10000 && items.len() > 10000) {
                    return Err("抖店目录返回的商品数量不完整，请重新扫描。".into());
                }
                return Ok(items);
            }
            for row in rows {
                if !row.is_object() {
                    return Err("抖店目录包含格式异常的商品。".into());
                }
                check_shop(&row["shop_id"], &mut shop)?;
                let id = scalar(&row["product_id"]);
                if id.is_empty() || id.starts_with('0') || !id.bytes().all(|b| b.is_ascii_digit()) {
                    return Err("抖店目录包含无效商品 ID。".into());
                }
                if scalar(&row["status"]) != "0" || scalar(&row["check_status"]) != "3" {
                    return Err("抓取期间商品上下架或审核状态已变更，请刷新目录。".into());
                }
                if !ids.insert(id.clone()) {
                    return Err("抖店目录翻页出现重复商品，请重新扫描。".into());
                }
                items.push(json!({"id":id,"name":row["name"].as_str().filter(|s|!s.is_empty()).unwrap_or(&id)}))
            }
            cursor = page["cursor_id"].as_str().unwrap_or_default().into();
            if cursor.is_empty() || !cursors.insert(cursor.clone()) {
                return Err("抖店目录游标缺失或重复，未能完整扫描。".into());
            }
        }
    }
}
fn scalar(v: &Value) -> String {
    match v {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => String::new(),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inspect_prepared_request() {
        use std::hash::{BuildHasher, RandomState};
        let one_time = || format!("fixture-{:016x}", RandomState::new().hash_one(1_u8));
        let catalog = Catalog::loopback("fixture-key", &one_time(), &one_time(), 1).unwrap();
        let request = catalog.request("", "123").unwrap();
        assert!(READ_ONLY_POST_ALLOWLIST.contains(&(
            "doudian",
            request.method().as_str(),
            request.url().path()
        )));
        assert_eq!(
            request
                .url()
                .query_pairs()
                .find(|(k, _)| k == "method")
                .unwrap()
                .1,
            "product.listV2"
        );
        assert!(allowed_request(request.method(), request.url()));
        for (verb, path) in [
            (Method::PUT, "/product/listV2?method=product.listV2"),
            (Method::POST, "/product/listV2/extra?method=product.listV2"),
            (Method::POST, "/product/listV2?method=other"),
            (
                Method::POST,
                "/product/listV2?method=product.listV2&method=other",
            ),
        ] {
            let url = Url::parse(&format!("http://127.0.0.1{path}")).unwrap();
            assert!(!allowed_request(&verb, &url));
        }
        assert_eq!(
            READ_ONLY_POST_ALLOWLIST,
            &[("doudian", "POST", "/product/listV2")]
        );
        for (_, _, path) in READ_ONLY_POST_ALLOWLIST {
            assert!(!path.split('/').any(|s| {
                [
                    "create", "update", "pause", "status", "budget", "roi", "delete",
                ]
                .iter()
                .any(|p| s.starts_with(p))
            }))
        }
    }
}
