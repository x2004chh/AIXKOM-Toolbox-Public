pub mod actions;
pub mod classify;
pub mod errors;
pub mod http;
pub mod jobs;
pub mod oauth;
pub mod pages;
mod plans;
mod roster;
mod service;
pub mod writer;
use aixkom_contracts::{BridgeErrorCode as Code, BridgeReply};
use aixkom_store::Store;
use http::{Error, Reader};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
fn valid_id(s: &str) -> bool {
    !s.is_empty() && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit())
}
fn id(v: &Value) -> Result<String, Error> {
    let s = match v {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => String::new(),
    };
    if valid_id(&s) {
        Ok(s)
    } else {
        Err(Error::local("接口未返回有效 ID"))
    }
}
fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}
fn products(v: &Value) -> Result<Vec<(String, String)>, Error> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for row in v
        .as_array()
        .ok_or_else(|| Error::local("请选择明细后再继续。"))?
    {
        let id = row
            .get("id")
            .unwrap_or(row)
            .as_str()
            .filter(|s| s.len() <= 20 && valid_id(s))
            .ok_or_else(|| Error::local("商品 ID 须为完整数字文本。"))?;
        if seen.insert(id) {
            out.push((id.into(), row["name"].as_str().unwrap_or_default().into()))
        }
    }
    Ok(out)
}
fn handles(v: &Value, empty: bool) -> Result<Vec<String>, Error> {
    if v.is_null() && empty {
        return Ok(vec![]);
    }
    let raw = v
        .as_array()
        .filter(|a| a.len() <= 30 && (empty || !a.is_empty()))
        .ok_or_else(|| Error::local("请选择最多 30 个完整的公开抖音号。"))?;
    let mut seen = HashSet::new();
    raw.iter()
        .map(|v| {
            v.as_str()
                .filter(|s| roster::handle_id(s) && seen.insert(s.to_ascii_lowercase()))
                .map(str::to_owned)
                .ok_or_else(|| Error::local("所选抖音号无效或包含重复身份。"))
        })
        .collect()
}
#[derive(Default)]
pub struct LatestRead(Mutex<HashMap<String, u64>>);
impl LatestRead {
    pub fn begin(&self, pane: &str) -> u64 {
        let mut m = self.0.lock().unwrap();
        let s = m.entry(pane.into()).or_default();
        *s += 1;
        *s
    }
    pub fn finish(
        &self,
        pane: &str,
        seq: u64,
        accept: impl FnOnce() -> BridgeReply,
    ) -> BridgeReply {
        let m = self.0.lock().unwrap();
        if m.get(pane) != Some(&seq) {
            BridgeReply::stale_read(seq)
        } else {
            accept()
        }
    }
    pub fn invalidate_account(&self) {
        let mut m = self.0.lock().unwrap();
        for pane in ["lookup", "scan"] {
            *m.entry(pane.into()).or_default() += 1
        }
    }
}
/// Read-only projection of local state; the host scopes records to this advertiser.
#[derive(Default, Clone)]
pub struct LocalState {
    pub creations: Vec<LocalReceipt>,
    pub groups: Vec<LocalReceipt>,
    pub roi_changed: HashMap<String, f64>,
    pub palette: Option<String>,
    pub template: Value,
}
#[derive(Clone)]
pub struct LocalReceipt {
    pub product: String,
    pub plan: Option<String>,
    pub name: String,
    pub stage: String,
}
pub trait LocalReads: Send + Sync {
    fn snapshot(&self, advertiser: &str) -> Result<LocalState, String>;
}
type Inventory = Vec<(String, String)>;
#[derive(Clone)]
pub struct Ctx {
    jobs: Arc<Mutex<Value>>,
    local: Option<Arc<dyn LocalReads>>,
    reader: Arc<Reader>,
    compare: Vec<Arc<Reader>>,
    shop: Option<Arc<aixkom_doudian::catalog::Catalog>>,
    sheet: Arc<Mutex<Inventory>>,
    store: Arc<Store>,
    principal: String,
    latest: Arc<LatestRead>,
    registered: Vec<Value>,
    actions: Arc<Mutex<actions::State>>,
    action_clock: Arc<dyn actions::Clock>,
    #[cfg(test)]
    write_race: Option<Arc<actions::Race>>,
}
impl Ctx {
    pub fn advertiser(&self) -> &str {
        &self.reader.advertiser
    }
    pub fn with_jobs(mut self, jobs: Arc<Mutex<Value>>) -> Self {
        self.jobs = jobs;
        self
    }
    pub fn with_registered(mut self, registered: Vec<Value>) -> Self {
        self.registered = registered;
        self
    }
    pub fn with_local_reads(mut self, local: Arc<dyn LocalReads>) -> Self {
        self.local = Some(local);
        self
    }
    fn local_state(&self) -> Result<LocalState, Error> {
        self.local
            .as_ref()
            .map(|s| s.snapshot(&self.reader.advertiser))
            .transpose()
            .map(|s| s.unwrap_or_default())
            .map_err(|e| Error::local(&e))
    }
    /// Additional configured accounts are trusted host inputs and cannot be selected by a bridge payload.
    pub fn with_sources(
        mut self,
        shop: Option<Arc<aixkom_doudian::catalog::Catalog>>,
        compare: Vec<Arc<Reader>>,
    ) -> Result<Self, Error> {
        let mut seen = HashSet::from([self.reader.advertiser.clone()]);
        if compare.iter().any(|r| !seen.insert(r.advertiser.clone())) {
            return Err(Error::local("所选投放户出现重复账户。"));
        }
        self.shop = shop;
        self.compare = compare;
        Ok(self)
    }
    /// principal is the trusted host's SHA-256 of the Windows user SID as in R8.
    pub fn new(
        reader: Reader,
        store: Arc<Store>,
        principal: String,
        latest: Arc<LatestRead>,
        registered: Vec<Value>,
    ) -> Result<Self, Error> {
        if principal.len() != 64 || !principal.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(Error::local("无法核实本机用户身份。"));
        }
        let mut seen = HashSet::new();
        let mut registered = registered;
        for a in &mut registered {
            let h = a["id"]
                .as_str()
                .filter(|h| roster::handle_id(h) && seen.insert(h.to_ascii_lowercase()))
                .ok_or_else(|| Error::local("登记抖音号无效或重复。"))?
                .to_string();
            if a["name"].as_str().is_none_or(str::is_empty) {
                a["name"] = json!(h)
            }
        }
        Ok(Self {
            local: None,
            jobs: Arc::new(Mutex::new(jobs::idle())),
            reader: Arc::new(reader),
            compare: Vec::new(),
            shop: None,
            sheet: Arc::default(),
            store,
            principal,
            latest,
            registered,
            actions: Arc::default(),
            action_clock: Arc::new(actions::SystemClock),
            #[cfg(test)]
            write_race: None,
        })
    }
}
pub fn handle(method: &str, args: &[Value], ctx: &Ctx) -> BridgeReply {
    let invalid = || BridgeReply::failure(Code::InvalidArgs, "千川读取参数无效。", None);
    if !matches!(method, "qianchuan" | "qianchuan_batch_accounts") {
        return invalid();
    }
    let (action, p) = match args {
        [Value::String(action)] | [Value::String(action), Value::Null] => {
            (action.as_str(), &Value::Null)
        }
        [Value::String(action), p @ Value::Object(_)] => (action.as_str(), p),
        _ => return invalid(),
    };
    for key in ["advertiser_id", "expected_advertiser_id"] {
        if p.get(key)
            .is_some_and(|v| !v.is_null() && v != &ctx.reader.advertiser)
        {
            return BridgeReply::failure(
                Code::InvalidArgs,
                "当前投放账户已经切换，请在新账户重新核对后再操作。",
                Some(json!({"code":"account_mismatch"})),
            );
        }
    }
    if method == "qianchuan_batch_accounts" && p["read_mode"] == "web" {
        return BridgeReply::failure(Code::NotMigrated, "网页登录读取由专用窗口处理。", None);
    }
    if method == "qianchuan_batch_accounts"
        && p["read_mode"]
            .as_str()
            .is_some_and(|s| !matches!(s, "auto" | "api"))
    {
        return BridgeReply::failure(Code::InvalidArgs, "请选择千川 API 或网页登录方式。", None);
    }
    let pane = match (method, action) {
        ("qianchuan", "scan") => Some("scan"),
        ("qianchuan", "lookup" | "lookup_plans") => Some("lookup"),
        _ => None,
    };
    let seq = pane.map(|s| (s, ctx.latest.begin(s)));
    if (method == "qianchuan"
        && !matches!(
            action,
            "scan" | "lookup" | "lookup_plans" | "accounts" | "product_roster" | "status"
        ))
        || (method == "qianchuan_batch_accounts"
            && !matches!(action, "cached" | "start" | "retry" | "status" | "cancel"))
    {
        return BridgeReply::failure(Code::ForbiddenWrite, "仅允许已登记的只读操作。", None);
    }
    let result = read_action(method, action, p, ctx);
    let accept = || match result {
        Ok(v) => {
            accept_read(action, p, ctx);
            BridgeReply::success(v)
        }
        Err(e) => BridgeReply::failure(Code::Internal, &e.message, Some(e.diagnostic())),
    };
    if let Some((pane, seq)) = seq {
        ctx.latest.finish(pane, seq, accept)
    } else {
        accept()
    }
}
/// Host owns the single sequence/accept boundary when coordinating saved reviews and notices.
pub fn read_action(method: &str, action: &str, p: &Value, ctx: &Ctx) -> Result<Value, Error> {
    for key in ["advertiser_id", "expected_advertiser_id"] {
        if p.get(key)
            .is_some_and(|v| !v.is_null() && v != &ctx.reader.advertiser)
        {
            return Err(Error::local(
                "当前投放账户已经切换，请在新账户重新核对后再操作。",
            ));
        }
    }
    match (method, action) {
        ("qianchuan", "scan") => service::scan(ctx, p),
        ("qianchuan", "lookup_plans" | "lookup") => service::lookup(ctx, p),
        ("qianchuan", "accounts") => service::accounts(ctx, p),
        ("qianchuan", "product_roster") => {
            if p["expected_advertiser_id"] != ctx.reader.advertiser {
                return Err(Error::local(
                    "API 候选号查询须绑定当前投放户及完整商品 ID。",
                ));
            }
            ctx.reader.roster(p["product_id"].as_str().unwrap_or(""))
        }
        ("qianchuan_batch_accounts", "cached") => roster::cached(ctx, p),
        ("qianchuan_batch_accounts", "start" | "retry" | "status" | "cancel") => {
            jobs::action(ctx, action, p)
        }
        ("qianchuan", "status") => ctx.local_state().map(|local| {
            json!({
                "connected":true,
                "advertiser_id":ctx.reader.advertiser,
                "shop_catalog_enabled":ctx.shop.is_some(),
                "palette":local.palette.as_deref().unwrap_or("orange"),
                "template":local.template,
                "compare_ids":ctx.compare.iter().map(|r|&r.advertiser).collect::<Vec<_>>(),
            })
        }),
        _ => Err(Error::local("未知的千川操作。")),
    }
}
pub fn accept_read(action: &str, p: &Value, ctx: &Ctx) {
    if action == "scan"
        && let Some(sheet) = p.get("shop_products").and_then(|v| products(v).ok())
    {
        *ctx.sheet.lock().unwrap() = sheet;
    }
}
pub fn idle_batch_state() -> Value {
    jobs::idle()
}
