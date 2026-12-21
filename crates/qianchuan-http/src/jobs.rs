// Keep the original SessionError attributes together at the adapter boundary.
#![allow(clippy::result_large_err, clippy::large_enum_variant)]
use crate::{
    Ctx, Error,
    errors::{Evidence, WriteState, diagnostic},
    handles, now, products, roster,
};
#[path = "jobs_casefold.rs"]
mod casefold;
use aixkom_store::{BatchChange, BatchTable};
pub use casefold::casefold;
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

/// Host-only adapter. The advertiser comes from a verified dedicated session,
/// never from bridge arguments. read() must keep that session bound to advertiser.
/// Returns a credential-free normalized roster observation. The adapter owns
/// dedicated-session operations; this queue never opens a window or browser.
#[derive(Clone, Default)]
pub struct WebReadError {
    pub message: String,
    pub code: String,
    pub kind: String,
    pub product_id: String,
    pub account_id: String,
    pub category: String,
    pub write_state: String,
}
impl std::fmt::Debug for WebReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WebReadError([REDACTED])")
    }
}
impl From<Error> for WebReadError {
    fn from(e: Error) -> Self {
        Self {
            message: e.message,
            category: e.category.into(),
            ..Default::default()
        }
    }
}
#[derive(Clone)]
pub enum WebReadFailure {
    Session(WebReadError),
    WindowInterrupted(String),
}
impl std::fmt::Debug for WebReadFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WebReadFailure([REDACTED])")
    }
}
impl From<WebReadError> for WebReadFailure {
    fn from(e: WebReadError) -> Self {
        Self::Session(e)
    }
}
pub trait WebBatchLease: Send {}
pub trait WebRosterReader: Send + Sync {
    /// Try to acquire the workbench lease once. An occupied lease must fail immediately.
    fn access(&self, advertiser: &str) -> Result<Box<dyn WebBatchLease>, WebReadError>;
    fn read(
        &self,
        advertiser: Option<&str>,
        product_id: &str,
        handles: &[String],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value, WebReadFailure>;
}
type Notify = Arc<dyn Fn(&str, &str) + Send + Sync>;
/// Original legacy_roster proof object, including raw origin/batch/group/text.
#[derive(Clone)]
pub struct LegacyRosterProof(pub Value);
pub use crate::roster::legacy_row;
pub trait LegacyRosterReader: Send + Sync {
    fn read(
        &self,
        owner: &str,
        product_ids: &[String],
        handles: &[String],
        now: f64,
    ) -> Result<std::collections::HashMap<String, LegacyRosterProof>, WebReadError>;
}
pub const WEB_NOT_READY: &str = "请先在工具箱完成千川专用登录。";

fn web_not_ready() -> WebReadError {
    WebReadError {
        message: WEB_NOT_READY.into(),
        code: "login_required".into(),
        kind: "qianchuan".into(),
        ..Default::default()
    }
}

#[derive(Clone)]
struct JobContext {
    jobs: Arc<Mutex<Value>>,
    store: Arc<aixkom_store::Store>,
    principal: String,
    advertiser: String,
    owner: Option<String>,
    initial_owner: Option<String>,
    read_mode: &'static str,
    api: Option<Ctx>,
    web: Option<Arc<dyn WebRosterReader>>,
    notify: Option<Notify>,
    legacy: Option<Arc<dyn LegacyRosterReader>>,
    read_lock: Option<Arc<Mutex<()>>>,
}
impl JobContext {
    fn identity(&self) -> (&aixkom_store::Store, &str, &str) {
        (&self.store, &self.principal, &self.advertiser)
    }
    fn api(ctx: &Ctx) -> Self {
        Self {
            jobs: ctx.jobs.clone(),
            store: ctx.store.clone(),
            principal: ctx.principal.clone(),
            advertiser: ctx.reader.advertiser.clone(),
            owner: Some(ctx.reader.advertiser.clone()),
            initial_owner: Some(ctx.reader.advertiser.clone()),
            read_mode: "api",
            api: Some(ctx.clone()),
            web: None,
            notify: None,
            legacy: None,
            read_lock: None,
        }
    }
    fn mode(&self) -> &'static str {
        self.read_mode
    }
    fn cached(&self, p: &Value) -> Result<Value, Error> {
        self.cached_impl(p, true)
    }
    fn cached_impl(&self, p: &Value, legacy: bool) -> Result<Value, Error> {
        let mut value = roster::cached_with_legacy(
            &self.store,
            &self.principal,
            &self.advertiser,
            if self.api.is_some() { "api" } else { "web" },
            p,
            if legacy && self.api.is_none() {
                self.legacy.as_deref()
            } else {
                None
            },
        )?;
        value["read_mode"] = json!(self.mode());
        Ok(value)
    }
}

/// One instance per host registry. API and web use this same current job,
/// worker exclusion, observation/attempt tables, and duplicate-start rules.
pub struct BatchAccountJobs {
    state: Arc<Mutex<Value>>,
    gate: Mutex<()>,
    read_lock: Arc<Mutex<()>>,
    retained: Mutex<Option<JobContext>>,
    web: Mutex<Option<Arc<dyn WebRosterReader>>>,
    store: Arc<aixkom_store::Store>,
    principal: String,
    notify: Mutex<Option<Notify>>,
    legacy: Mutex<Option<Arc<dyn LegacyRosterReader>>>,
}
impl BatchAccountJobs {
    pub fn new(store: Arc<aixkom_store::Store>, principal: String) -> Result<Self, Error> {
        if principal.len() != 64 || !principal.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::local("无法核实本机用户身份。"));
        }
        Ok(Self {
            state: Arc::new(Mutex::new(idle())),
            gate: Mutex::new(()),
            read_lock: Arc::default(),
            retained: Mutex::new(None),
            web: Mutex::new(None),
            store,
            principal,
            notify: Mutex::new(None),
            legacy: Mutex::new(None),
        })
    }
    pub fn state(&self) -> Arc<Mutex<Value>> {
        self.state.clone()
    }
    pub fn set_notify(&self, notify: Notify) {
        *self.notify.lock().unwrap() = Some(notify);
    }
    pub fn set_legacy_reader(&self, reader: Option<Arc<dyn LegacyRosterReader>>) {
        *self.legacy.lock().unwrap() = reader;
    }
    /// Replacing the adapter affects subsequent starts; an active worker retains its adapter.
    pub fn set_web_reader(&self, reader: Option<Arc<dyn WebRosterReader>>) {
        *self.web.lock().unwrap() = reader;
    }
    pub fn has_web_reader(&self) -> bool {
        self.web.lock().unwrap().is_some()
    }
    /// Read saved-batch roster rows in request order while the caller owns the workbench lease.
    /// This endpoint uses the web reader directly and does not start or modify a job.
    pub fn read_for_batch(
        &self,
        owner: &str,
        products: &Value,
        handles: &[String],
        force_refresh: bool,
    ) -> Result<Map<String, Value>, WebReadError> {
        self.read_for_batch_with_clock(owner, products, handles, force_refresh, &now)
    }

    fn read_for_batch_with_clock(
        &self,
        owner: &str,
        products: &Value,
        handles: &[String],
        force_refresh: bool,
        clock: &dyn Fn() -> f64,
    ) -> Result<Map<String, Value>, WebReadError> {
        let reader = self.web.lock().unwrap().clone().ok_or_else(web_not_ready)?;
        let products = saved_batch_inputs(owner, products, handles)?;
        let identity = (self.store.as_ref(), self.principal.as_str(), owner);
        let mut rows = HashMap::new();
        if !force_refresh {
            let legacy = self.legacy.lock().unwrap().clone();
            for row in roster::cached_rows(
                identity,
                &products,
                handles,
                None,
                legacy.as_deref(),
                clock(),
            )? {
                if !row["cache_source"].is_null() {
                    rows.insert(row["product_id"].as_str().unwrap().to_owned(), row);
                }
            }
        }

        let mut route_error = None;
        for (pid, _) in &products {
            if rows.contains_key(pid) {
                continue;
            }
            let _read = self
                .read_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !force_refresh {
                let mut cached = roster::cached_rows(
                    identity,
                    &[(pid.clone(), String::new())],
                    handles,
                    None,
                    None,
                    clock(),
                )?;
                if !cached[0]["cache_source"].is_null() {
                    rows.insert(pid.clone(), cached.remove(0));
                    continue;
                }
            }
            let product = WebProduct {
                owner,
                pid,
                name: "",
                scope: handles,
                saved_batch: true,
            };
            let stamp = clock();
            match route_web_row(&product, &mut route_error, None, || {
                observe_web(reader.as_ref(), &product, &|| false)
            }) {
                Ok(mut row) => {
                    let stopped = row["undispatched"] == true;
                    remember_web(identity, &mut row, handles, stopped, stamp, true)?;
                    rows.insert(pid.clone(), row);
                }
                Err(message) => {
                    let error = WebReadError {
                        message,
                        ..Default::default()
                    };
                    for (pending, _) in &products {
                        if !rows.contains_key(pending) {
                            let mut row = web_error_row(pending, "", "cancelled", &error, owner);
                            scope_web_result(&mut row, handles);
                            remember_web(identity, &mut row, handles, true, clock(), true)?;
                            rows.insert(pending.clone(), row);
                        }
                    }
                    break;
                }
            }
        }
        Ok(products
            .into_iter()
            .map(|(pid, _)| {
                let row = rows
                    .remove(&pid)
                    .expect("each requested product has a result");
                (pid, row)
            })
            .collect())
    }

    pub fn action(
        &self,
        action: &str,
        p: &Value,
        api: Option<&Ctx>,
    ) -> Result<Value, WebReadError> {
        let _gate = self.gate.lock().unwrap();
        if !matches!(action, "cached" | "start" | "status" | "cancel" | "retry") {
            return Err(Error::local("未知的整批候选号操作。").into());
        }
        if matches!(action, "status" | "cancel") {
            let mut state = self.state.lock().unwrap();
            if (action != "status" || p["job_id"].as_str().is_some_and(|s| !s.is_empty()))
                && (p["job_id"].as_str().is_none_or(str::is_empty)
                    || p["job_id"] != state["job_id"])
            {
                return Err(Error::local("未找到本机当前的整批读取任务。").into());
            }
            if action == "cancel" && state["state"] == "running" {
                state["cancel_requested"] = json!(true);
            }
            return Ok(state.clone());
        }
        let saved = self.state.lock().unwrap().clone();
        if action == "retry"
            && (p["job_id"].as_str().is_none_or(str::is_empty) || p["job_id"] != saved["job_id"])
        {
            return Err(Error::local("未找到本机当前的整批读取任务。").into());
        }
        let mode = p["read_mode"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if action == "retry" {
                    saved["read_mode"].as_str().unwrap_or("web")
                } else {
                    "web"
                }
            });
        if !matches!(mode, "api" | "web" | "auto") {
            return Err(Error::local("请选择千川 API 或网页登录方式。").into());
        }
        let mode = match mode {
            "api" => "api",
            "auto" => "auto",
            _ => "web",
        };
        let previous = self.retained.lock().unwrap().clone();
        let mut ctx = if mode == "api" {
            api.filter(|c| action != "retry" || c.advertiser() == saved["advertiser_id"])
                .map(JobContext::api)
                .or_else(|| previous.filter(|c| action == "retry" && c.mode() == "api"))
                .ok_or_else(|| Error::local("请先连接已授权的千川账户。"))?
        } else {
            let reader = self.web.lock().unwrap().clone().ok_or_else(web_not_ready)?;
            let advertiser = if action == "retry" {
                saved["advertiser_id"].as_str().unwrap_or("").to_owned()
            } else {
                web_owner(&p["advertiser_id"])?
            };
            if !advertiser.is_empty()
                && (!(6..=20).contains(&advertiser.len()) || !crate::valid_id(&advertiser))
            {
                return Err(WebReadError {
                    message: "商品和广告账户 ID 须为完整数字文本。".into(),
                    ..Default::default()
                });
            }
            let initial_owner = previous
                .as_ref()
                .filter(|_| action == "retry" || saved["state"] == "running")
                .map(|c| c.initial_owner.clone())
                .unwrap_or_else(|| Some(advertiser.clone()).filter(|s| !s.is_empty()));
            JobContext {
                jobs: self.state.clone(),
                store: self.store.clone(),
                principal: self.principal.clone(),
                owner: Some(advertiser.clone()).filter(|s| !s.is_empty()),
                advertiser,
                initial_owner,
                read_mode: mode,
                api: None,
                web: Some(reader),
                notify: None,
                legacy: None,
                read_lock: Some(self.read_lock.clone()),
            }
        };
        ctx.jobs = self.state.clone();
        ctx.notify = self.notify.lock().unwrap().clone();
        ctx.legacy = self.legacy.lock().unwrap().clone();
        if let Some(api) = ctx.api.as_mut() {
            api.jobs = self.state.clone();
        }
        for key in ["advertiser_id", "expected_advertiser_id"] {
            if ctx.api.is_some()
                && p.get(key)
                    .is_some_and(|v| !v.is_null() && v != &ctx.advertiser)
            {
                return Err(
                    Error::local("当前投放账户已经切换，请在新账户重新核对后再操作。").into(),
                );
            }
        }
        if action == "cached" {
            return ctx.cached(p).map_err(Into::into);
        }
        let result = action_inner(&ctx, action, p)?;
        if matches!(action, "start" | "retry") {
            *self.retained.lock().unwrap() = Some(ctx);
        }
        Ok(result)
    }
}

pub(crate) fn idle() -> Value {
    json!({
        "job_id":"",
        "state":"idle",
        "processed":0,
        "total":0,
        "advertiser_id":"",
        "cancel_requested":false,
        "rows":[],
        "accounts":[],
        "account_ids":[],
        "retry_product_ids":[],
        "attempt":0,
        "cached_count":0,
        "legacy_count":0,
        "attempt_count":0,
        "read_count":0,
        "remaining_count":0,
        "undispatched_count":0,
    })
}
fn web_owner(value: &Value) -> Result<String, Error> {
    let empty = match value {
        Value::Null => true,
        Value::Bool(b) => !*b,
        Value::Number(n) => n.as_f64() == Some(0.),
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
    };
    if empty {
        return Ok(String::new());
    }
    value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| Error::local("商品和广告账户 ID 须为完整数字文本。"))
}
fn saved_batch_inputs(
    owner: &str,
    products: &Value,
    handles: &[String],
) -> Result<Vec<(String, String)>, Error> {
    fn full_id(s: &str) -> bool {
        (6..=20).contains(&s.len()) && crate::valid_id(s)
    }
    let invalid_id = || Error::local("商品和广告账户 ID 须为完整数字文本。");
    if !full_id(owner) {
        return Err(invalid_id());
    }
    let products = products
        .as_array()
        .filter(|list| !list.is_empty())
        .ok_or_else(|| Error::local("请先选择要读取可选抖音号的商品。"))?;
    let mut ordered = Map::new();
    for item in products {
        let id = if item.is_object() { &item["id"] } else { item };
        let id = id.as_str().filter(|s| full_id(s)).ok_or_else(invalid_id)?;
        let prior = ordered.entry(id).or_insert(Value::Null);
        if !qianchuan_domain::truthy(prior) {
            *prior = item["name"].clone();
        }
    }
    if handles.len() > 30 || handles.iter().any(|s| !saved_handle(s)) {
        return Err(Error::local("请选择最多 30 个完整的公开抖音号。"));
    }
    let mut seen = HashSet::new();
    if handles.iter().any(|s| !seen.insert(casefold(s))) {
        return Err(Error::local("所选抖音号包含重复身份。"));
    }
    if handles.is_empty() {
        return Err(Error::local("请勾选本批要使用的抖音号。"));
    }
    Ok(ordered
        .into_iter()
        .map(|(id, name)| {
            let text = if !qianchuan_domain::truthy(&name) {
                String::new()
            } else {
                match name {
                    Value::String(name) => name,
                    Value::Bool(true) => "True".to_owned(),
                    other => other.to_string(),
                }
            };
            (id, text)
        })
        .collect())
}

fn saved_handle(s: &str) -> bool {
    (1..=80).contains(&s.chars().count())
        && !s.chars().any(qianchuan_domain::whitespace)
        && !s.contains("...")
}

fn pending(pid: &str, name: &str) -> Value {
    json!({
        "product_id":pid,
        "name":name,
        "status":"pending",
        "account_id":"",
        "accounts_complete":false,
        "roster_complete":false,
        "accounts":[],
        "message":"",
        "source":"",
    })
}
static NEXT: AtomicU64 = AtomicU64::new(1);
pub(crate) fn action(ctx: &Ctx, action: &str, p: &Value) -> Result<Value, Error> {
    action_inner(&JobContext::api(ctx), action, p)
}
fn action_inner(ctx: &JobContext, action: &str, p: &Value) -> Result<Value, Error> {
    let mut job = ctx.jobs.lock().unwrap();
    if action != "start"
        && (action != "status" || p["job_id"].as_str().is_some_and(|s| !s.is_empty()))
        && (p["job_id"].as_str().is_none_or(str::is_empty) || p["job_id"] != job["job_id"])
    {
        return Err(Error::local("未找到本机当前的整批读取任务。"));
    }
    if action == "status" {
        return Ok(job.clone());
    }
    if action == "cancel" {
        if job["state"] == "running" {
            job["cancel_requested"] = json!(true)
        }
        return Ok(job.clone());
    }
    let force = action == "retry" || p["force_refresh"] == true;
    if action == "start" {
        let scope = handles(&p["account_ids"], true)?;
        let goods = products(p.get("products").unwrap_or(&p["product_ids"]))?;
        if goods.is_empty() || goods.iter().any(|(id, _)| id.len() < 6) {
            return Err(Error::local("请先选择要读取可选抖音号的商品。"));
        }
        if job["state"] == "running" {
            let prior: HashSet<_> = job["account_ids"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .collect();
            if (job["advertiser_id"] == ctx.advertiser
                || ctx.api.is_none()
                    && (ctx.advertiser.is_empty()
                        || ctx.initial_owner.as_deref() == Some(ctx.advertiser.as_str())))
                && job["read_mode"] == ctx.mode()
                && prior == scope.iter().map(String::as_str).collect()
                && goods.iter().all(|(id, _)| {
                    job["rows"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|r| r["product_id"] == *id)
                })
            {
                return Ok(job.clone());
            }
            return Err(Error::local(
                "另一批商品正在读取。请先等待完成或取消现有任务。",
            ));
        }
        let mut next = ctx.cached_impl(p, !force)?;
        if force {
            next["rows"] = json!(
                goods
                    .iter()
                    .map(|(pid, name)| pending(pid, name))
                    .collect::<Vec<_>>()
            )
        }
        next["state"] = json!("running");
        next["job_id"] = json!(format!(
            "{:016x}{:016x}",
            (now() * 1e6) as u64,
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        *job = next
    } else {
        if job["state"] == "running" {
            return Err(Error::local("请等待本轮读取结束，再重试未完成商品。"));
        }
        let scope = handles(p.get("account_ids").unwrap_or(&job["account_ids"]), true)?;
        let candidates = if ctx.api.is_some() {
            job["retry_product_ids"].clone()
        } else {
            json!(
                job["rows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|r| roster::can_retry(r, &scope))
                    .map(|r| r["product_id"].clone())
                    .collect::<Vec<_>>()
            )
        };
        let requested = products(p.get("product_ids").unwrap_or(&candidates))?;
        if requested.is_empty()
            || requested.iter().any(|(pid, _)| {
                !job["rows"].as_array().unwrap().iter().any(|r| {
                    r["product_id"] == *pid
                        && (p["force_refresh"] == true
                            || !r["product_outcome"].is_null()
                            || if ctx.api.is_some() {
                                matches!(
                                    r["status"].as_str(),
                                    Some("partial" | "failed" | "cancelled")
                                )
                            } else {
                                roster::can_retry(r, &scope)
                            })
                })
            })
        {
            return Err(Error::local("仅可重试本批待核对、失败或取消的商品。"));
        }
        for row in job["rows"].as_array_mut().unwrap() {
            if requested.iter().any(|(pid, _)| row["product_id"] == *pid) {
                *row = pending(
                    row["product_id"].as_str().unwrap(),
                    row["name"].as_str().unwrap_or(""),
                )
            } else {
                if row["evidence_scope"] == "selection" {
                    scope_web_result(row, &scope);
                } else {
                    let (reasons, resolved) =
                        roster::selection(row, row["accounts"].as_array().unwrap(), &scope);
                    row["selection_ready"] = json!(resolved && reasons.is_empty());
                    row["selection_reason"] = json!(reasons.join(" "));
                }
                row["read_attempted"] = json!(false)
            }
        }
        job["state"] = json!("running");
        job["attempt"] = json!(job["attempt"].as_u64().unwrap_or(0) + 1);
        job["account_ids"] = json!(scope);
        job["read_mode"] = json!(ctx.mode());
        job["cancel_requested"] = json!(false);
    }
    roster::summarize(&mut job);
    let next = job.clone();
    let shared = ctx.clone();
    if std::thread::Builder::new()
        .name("roster-reader".into())
        .spawn(move || work(&shared, force))
        .is_err()
    {
        job["state"] = json!("cancelled");
        for row in job["rows"].as_array_mut().unwrap() {
            if row["status"] == "pending" {
                row["status"] = json!("cancelled")
            }
        }
        roster::summarize(&mut job);
        return Err(Error::local("无法启动本机候选号读取任务。"));
    }
    Ok(next)
}
fn failure(pid: &str, name: &str, msg: &str) -> Value {
    let mut row = pending(pid, name);
    row["status"] = json!("failed");
    row["source"] = json!("api");
    let d = diagnostic(
        &Evidence {
            message: msg,
            ..Default::default()
        },
        "accounts",
        &row,
        WriteState::None,
    );
    row["message"] = d["reason"].clone();
    row["diagnostic"] = d;
    row
}
fn observe(
    ctx: &Ctx,
    pid: &str,
    name: &str,
    scope: &[String],
    force: bool,
) -> Result<Value, Error> {
    let owner = &ctx.reader.advertiser;
    if !ctx.reader.has_current_token() {
        let mut row = failure(pid, name, "当前投放户没有可用的千川 API 授权。");
        row["undispatched"] = json!(true);
        row["selection_ready"] = json!(false);
        row["selection_reason"] = row["message"].clone();
        return Ok(row);
    }
    let key = json!(format!("{}:{owner}", ctx.principal));
    let table = BatchTable::RosterApiHold;
    let hold = ctx
        .store
        .read_snapshot(|s| {
            let mut rows = [
                s.batch_row(table, std::slice::from_ref(&key))?,
                s.batch_row(table, &[json!(owner)])?,
            ];
            Ok(rows.iter_mut().filter_map(Option::take).max_by(|a, b| {
                a["retry_at"]
                    .as_f64()
                    .unwrap_or(0.0)
                    .total_cmp(&b["retry_at"].as_f64().unwrap_or(0.0))
            }))
        })
        .map_err(|_| Error::local("读取本机限流缓存失败。"))?;
    let held = |reason: &str, kind: &str, retry_at: f64, dispatched: bool| {
        let mut row = failure(
            pid,
            name,
            &format!(
                "{}{reason}",
                if dispatched {
                    ""
                } else {
                    "本款尚未向该接口发出请求。"
                }
            ),
        );
        row["api_issue"] = json!(kind);
        row["undispatched"] = json!(!dispatched);
        row["retry_after_at"] = json!(retry_at);
        row["account_id"] = json!(owner);
        row
    };
    if let Some(h) = &hold
        && (!force || now() < h["retry_at"].as_f64().unwrap_or(0.0))
    {
        return Ok(held(
            h["reason"].as_str().unwrap_or("接口暂停读取。"),
            h["kind"].as_str().unwrap_or("service_unavailable"),
            h["retry_at"].as_f64().unwrap_or(0.0),
            false,
        ));
    }
    let mut row = ctx.reader.roster(pid)?;
    for (k, reason) in [
        ("rate_limited", "千川 API 已限流，本轮停止查询同一接口。"),
        (
            "permission_denied",
            "千川 API 未授予该户本接口权限，本轮停止查询。",
        ),
        (
            "service_unavailable",
            "千川 API 服务暂不可用，本轮停止查询同一接口。",
        ),
    ] {
        if row[k] == true {
            let retry_at = now()
                + row["retry_after"]
                    .as_u64()
                    .unwrap_or(if k == "permission_denied" { 0 } else { 30 })
                    .min(3600) as f64;
            let reason = format!(
                "{reason} {}",
                aixkom_contracts::public_reason(row["message"].as_str().unwrap_or(""))
            );
            ctx.store
                .batch_transaction(|tx| {
                    let old = tx.read().batch_row(table, std::slice::from_ref(&key))?;
                    let until = old
                        .and_then(|m| m["retry_at"].as_f64())
                        .unwrap_or(0.0)
                        .max(retry_at);
                    let v = json!({"owner":key,"kind":k,"reason":reason,"retry_at":until});
                    tx.apply(&[BatchChange::Upsert(table, v.as_object().unwrap())])
                })
                .map_err(|_| Error::local("保存接口暂停状态失败。"))?;
            return Ok(held(&reason, k, retry_at, true));
        }
    }
    if let Some(old) = hold {
        let old_key = [old["owner"].clone()];
        ctx.store
            .batch_transaction(|tx| {
                if tx.read().batch_row(table, &old_key)?.as_ref() == Some(&old) {
                    tx.apply(&[BatchChange::Delete(table, &old_key)])?
                }
                Ok(())
            })
            .map_err(|_| Error::local("更新接口暂停状态失败。"))?
    }
    for k in [
        "rate_limited",
        "permission_denied",
        "service_unavailable",
        "retry_after",
    ] {
        row.as_object_mut().unwrap().remove(k);
    }
    for a in row["accounts"].as_array_mut().unwrap() {
        a["selected"] = json!(false);
        if a.get("issue").is_none() {
            a["issue"] = json!("")
        }
    }
    let (reasons, resolved) = roster::selection(&row, row["accounts"].as_array().unwrap(), scope);
    row["selection_ready"] = json!(resolved && reasons.is_empty());
    row["selection_reason"] = json!(reasons.join(" "));
    row["name"] = json!(name);
    row["status"] = json!(if resolved { "complete" } else { "partial" });
    Ok(row)
}
fn work(ctx: &JobContext, force: bool) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work_loop(ctx, force)));
    let (why, interrupted) = match result {
        Ok(Ok(())) => (String::new(), false),
        Ok(Err(WebReadFailure::WindowInterrupted(s))) => (s, true),
        Ok(Err(WebReadFailure::Session(e))) => (e.message, false),
        Err(_) => ("后台工作台暂不可用。".into(), false),
    };
    let mut finalctx = ctx.clone();
    finalctx.advertiser = ctx.jobs.lock().unwrap()["advertiser_id"]
        .as_str()
        .unwrap_or("")
        .into();
    finalctx.owner = Some(finalctx.advertiser.clone()).filter(|s| !s.is_empty());
    let ctx = &finalctx;
    let read_guard = ctx.read_lock.as_ref().map(|lock| {
        lock.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    });
    let mut job = ctx.jobs.lock().unwrap();
    let cancelled = job["cancel_requested"] == true || interrupted;
    let scope = handles(&job["account_ids"], true).unwrap_or_default();
    for row in job["rows"].as_array_mut().unwrap() {
        if matches!(row["status"].as_str(), Some("pending" | "reading")) {
            let msg = if interrupted {
                format!("{why} 本款尚未读取。")
            } else if cancelled {
                "本轮已取消，尚未完成读取。".into()
            } else if why.is_empty() {
                "本款尚未完成。".into()
            } else {
                why.clone()
            };
            *row = web_error_row(
                row["product_id"].as_str().unwrap(),
                row["name"].as_str().unwrap_or(""),
                if cancelled { "cancelled" } else { "failed" },
                &WebReadError {
                    message: msg,
                    ..Default::default()
                },
                &ctx.advertiser,
            );
            let _ = remember_web(ctx.identity(), row, &scope, true, now(), false);
        }
    }
    let cancelled = job["rows"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["status"] == "cancelled");
    job["state"] = json!(if cancelled { "cancelled" } else { "complete" });
    roster::summarize(&mut job);
    let rows = job["rows"].as_array().unwrap();
    let count = |s: &str| rows.iter().filter(|r| r["status"] == s).count();
    let verified = rows
        .iter()
        .filter(|r| r["status"] == "complete" && r["read_attempted"] == true)
        .count();
    let restored = rows
        .iter()
        .filter(|r| {
            matches!(r["cache_source"].as_str(), Some("local" | "legacy"))
                && r["product_outcome"].is_null()
        })
        .count();
    let mut message = if verified > 0 {
        format!("本次读取并核对 {verified} 款。")
    } else {
        String::new()
    };
    if restored > 0 {
        message += &format!(" 已沿用本机记录 {restored} 款。");
    }
    if count("skipped") > 0 {
        message += &format!(" 千川选品结果已确认，本次跳过 {} 款。", count("skipped"));
    }
    let pending = count("partial") + count("failed") + count("cancelled");
    if pending > 0 {
        message += &format!(" 还有 {pending} 款待核对，可在整批结果中查看原因并重读。");
    }
    let message = if message.trim().is_empty() {
        "本批商品已处理完毕。"
    } else {
        message.trim()
    }
    .to_owned();
    drop(job);
    drop(read_guard);
    if let Some(notify) = &ctx.notify {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            notify(
                if cancelled {
                    "整批可选抖音号读取已取消"
                } else {
                    "整批可选抖音号读取完成"
                },
                &message,
            )
        }));
    }
}
fn work_loop(original: &JobContext, force: bool) -> Result<(), WebReadFailure> {
    let mut local = original.clone();
    let ctx = &mut local;
    let mut lease: Option<Box<dyn WebBatchLease>> = None;
    let mut access_error: Option<WebReadError> = None;
    let mut route_error: Option<WebReadError> = None;
    loop {
        let (pos, pid, name, scope) = {
            let mut job = ctx.jobs.lock().unwrap();
            let scope = handles(&job["account_ids"], true).unwrap();
            let cancel = job["cancel_requested"] == true;
            let rows = job["rows"].as_array_mut().unwrap();
            let next = rows.iter().position(|r| r["status"] == "pending");
            if cancel || next.is_none() {
                return Ok(());
            }
            let pos = next.unwrap();
            rows[pos]["status"] = json!("reading");
            (
                pos,
                rows[pos]["product_id"].as_str().unwrap().to_owned(),
                rows[pos]["name"].as_str().unwrap_or("").to_owned(),
                scope,
            )
        };
        let stamp = now();
        if ctx.api.is_none() {
            let read_guard = ctx
                .read_lock
                .as_ref()
                .unwrap()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !force
                && let Ok(hit) =
                    ctx.cached_impl(&json!({"product_ids":[pid],"account_ids":scope}), false)
                && matches!(
                    hit["rows"][0]["cache_source"].as_str(),
                    Some("local" | "attempt")
                )
            {
                ctx.jobs.lock().unwrap()["rows"][pos] = hit["rows"][0].clone();
                continue;
            }
            let reader = ctx.web.as_ref().unwrap();
            if lease.is_none() && access_error.is_none() {
                match reader.access(&ctx.advertiser) {
                    Ok(value) => lease = Some(value),
                    Err(e) => access_error = Some(e),
                }
            }
            let product = WebProduct {
                owner: &ctx.advertiser,
                pid: &pid,
                name: &name,
                scope: &scope,
                saved_batch: false,
            };
            let undispatched = route_error.is_some();
            let (mut row, interrupted) =
                match route_web_row(&product, &mut route_error, access_error.as_ref(), || {
                    observe_web(reader.as_ref(), &product, &|| {
                        ctx.jobs.lock().unwrap()["cancel_requested"] == true
                    })
                }) {
                    Ok(row) => (row, None),
                    Err(message) => {
                        let message = if message.is_empty() {
                            "后台工作台已被接管或关闭。".into()
                        } else {
                            message
                        };
                        let mut row = web_error_row(
                            &pid,
                            &name,
                            "cancelled",
                            &WebReadError {
                                message: message.clone(),
                                ..Default::default()
                            },
                            &ctx.advertiser,
                        );
                        row["source"] = json!("web");
                        scope_web_result(&mut row, &scope);
                        (row, Some(message))
                    }
                };
            if let Err(e) = remember_web(
                ctx.identity(),
                &mut row,
                &scope,
                interrupted.is_some() || undispatched,
                now(),
                false,
            ) {
                row = web_error_row(
                    &pid,
                    &name,
                    "failed",
                    &WebReadError {
                        message: e.message,
                        ..Default::default()
                    },
                    &ctx.advertiser,
                );
            }
            drop(read_guard);
            if ctx.advertiser.is_empty()
                && row["account_id"].as_str().is_some_and(|s| !s.is_empty())
            {
                ctx.advertiser = row["account_id"].as_str().unwrap().to_owned();
                ctx.owner = Some(ctx.advertiser.clone());
                ctx.jobs.lock().unwrap()["advertiser_id"] = json!(ctx.advertiser);
                if !force {
                    let pending: Vec<Value> = ctx.jobs.lock().unwrap()["rows"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|r| r["status"] == "pending")
                        .map(|r| json!({"id":r["product_id"],"name":r["name"]}))
                        .collect();
                    if !pending.is_empty() {
                        let hits = ctx
                            .cached(&json!({"products":pending,"account_ids":scope}))
                            .map_err(WebReadError::from)?;
                        let mut job = ctx.jobs.lock().unwrap();
                        for hit in hits["rows"].as_array().unwrap().iter().filter(|r| {
                            matches!(
                                r["cache_source"].as_str(),
                                Some("local" | "attempt" | "legacy")
                            )
                        }) {
                            if let Some(target) = job["rows"]
                                .as_array_mut()
                                .unwrap()
                                .iter_mut()
                                .find(|r| r["product_id"] == hit["product_id"])
                            {
                                *target = hit.clone();
                            }
                        }
                    }
                }
            }
            ctx.jobs.lock().unwrap()["rows"][pos] = row;
            if let Some(message) = interrupted {
                return Err(WebReadFailure::WindowInterrupted(message));
            }
            continue;
        }
        let observed = if let Some(api) = &ctx.api {
            observe(api, &pid, &name, &scope, force)
        } else {
            unreachable!()
        };
        let mut row = observed.unwrap_or_else(|e| {
            let mut row = failure(&pid, &name, &e.message);
            row["source"] = json!(ctx.mode());
            row
        });
        row["account_id"] = json!(ctx.advertiser);
        row["read_attempted"] = json!(row["undispatched"] != true);
        row["evidence_at"] = json!(stamp);
        if row["status"] == "complete" {
            row["expires_at"] = json!(stamp + 86400.0)
        } else {
            row["last_attempt_at"] = json!(stamp);
            if row["retry_after_at"].is_null() {
                row["retry_after_at"] = json!(stamp + 900.0)
            }
            if row["diagnostic"].is_null() {
                let d = diagnostic(
                    &Evidence {
                        message: row["message"].as_str().unwrap_or_default(),
                        ..Default::default()
                    },
                    "accounts",
                    &row,
                    WriteState::None,
                );
                row["diagnostic"] = d
            }
        }
        let remembered = if let Some(api) = &ctx.api {
            roster::remember(api, &row, stamp, &scope)
        } else {
            roster::remember_for(
                &ctx.store,
                &ctx.principal,
                &ctx.advertiser,
                &row,
                stamp,
                &scope,
            )
        };
        if let Err(e) = remembered {
            row = failure(&pid, &name, &e.message);
            row["source"] = json!(ctx.mode());
        }
        let mut job = ctx.jobs.lock().unwrap();
        job["rows"][pos] = row;
        roster::summarize(&mut job);
    }
}

struct WebProduct<'a> {
    owner: &'a str,
    pid: &'a str,
    name: &'a str,
    scope: &'a [String],
    saved_batch: bool,
}

fn route_web_row(
    product: &WebProduct<'_>,
    route_error: &mut Option<WebReadError>,
    access_error: Option<&WebReadError>,
    read: impl FnOnce() -> Result<Value, WebReadFailure>,
) -> Result<Value, String> {
    let undispatched = route_error.is_some();
    let result = if let Some(error) = route_error.as_ref().or(access_error) {
        Err(WebReadFailure::Session(error.clone()))
    } else {
        read()
    };
    let mut row = match result {
        Ok(row) => row,
        Err(WebReadFailure::WindowInterrupted(message)) => return Err(message),
        Err(WebReadFailure::Session(error)) => {
            if matches!(
                error.code.as_str(),
                "picker_service_error"
                    | "login_required"
                    | "permission_required"
                    | "account_mismatch"
            ) {
                *route_error = Some(error.clone());
            }
            let mut row = web_error_row(product.pid, product.name, "failed", &error, product.owner);
            if undispatched {
                row["undispatched"] = json!(true);
            }
            row
        }
    };
    row["source"] = json!("web");
    scope_web_result(&mut row, product.scope);
    Ok(row)
}

fn observe_web(
    reader: &dyn WebRosterReader,
    product: &WebProduct<'_>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Value, WebReadFailure> {
    let WebProduct {
        owner,
        pid,
        name,
        scope,
        saved_batch,
    } = *product;
    let mut row = reader.read(Some(owner).filter(|s| !s.is_empty()), pid, scope, cancelled)?;
    if row["product_id"] != pid {
        return Err(WebReadError {
            message: "后台返回的商品 ID 与本款不一致。".into(),
            ..Default::default()
        }
        .into());
    }
    if !owner.is_empty() && row["account_id"] != owner {
        return Err(WebReadError {
            message: "后台返回的广告账户与本批不一致。".into(),
            ..Default::default()
        }
        .into());
    }
    if row["account_id"]
        .as_str()
        .is_none_or(|s| !(6..=20).contains(&s.len()) || !crate::valid_id(s))
        || row["source"] != "web"
        || !row["accounts"].is_array()
    {
        return Err(WebReadError {
            message: "商品和广告账户 ID 须为完整数字文本。".into(),
            ..Default::default()
        }
        .into());
    }
    let accounts = row["accounts"].as_array().unwrap();
    let mut seen = HashSet::new();
    if accounts.iter().any(|a| {
        a["id"].as_str().is_none_or(|id| {
            if saved_batch {
                !saved_handle(id) || id.contains('…') || !seen.insert(casefold(id))
            } else {
                !roster::handle_id(id) || !seen.insert(id.to_ascii_lowercase())
            }
        }) || (!a["eligible"].is_null() && !a["eligible"].is_boolean())
    }) {
        return Err(WebReadError {
            message: "后台返回的候选号身份或可投资格无效。".into(),
            ..Default::default()
        }
        .into());
    }
    let (reasons, resolved) = roster::selection(&row, accounts, scope);
    row["name"] = json!(name);
    if row["product_outcome"].is_null() {
        row["status"] = json!(if resolved { "complete" } else { "partial" });
    }
    row["selection_ready"] = json!(resolved && reasons.is_empty());
    row["selection_reason"] = json!(reasons.join(" "));
    Ok(row)
}
pub fn confirmed_product_outcome(row: &Value, owner: &str, pid: &str) -> bool {
    !owner.is_empty()
        && row["account_id"] == owner
        && row["product_id"] == pid
        && row["status"] == "skipped"
        && row["source"] == "web"
        && matches!(
            row["product_outcome"].as_str(),
            Some("product_unavailable" | "product_no_match")
        )
        && row["diagnostic"]["code"] == row["product_outcome"]
        && row["diagnostic"]["reason"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
}
pub fn scope_web_result(row: &mut Value, handles: &[String]) {
    let (reasons, resolved) = roster::selection(row, row["accounts"].as_array().unwrap(), handles);
    row["selection_ready"] = json!(resolved && reasons.is_empty());
    row["selection_reason"] = json!(reasons.join(" "));
    if !row["product_outcome"].is_null() {
        return;
    }
    if !handles.is_empty() && resolved {
        row["status"] = json!("complete");
        row.as_object_mut().unwrap().remove("diagnostic");
    } else if !handles.is_empty()
        && (row["roster_complete"] == true || row["evidence_scope"] == "selection")
    {
        row["status"] = json!("partial");
    }
}
pub fn web_error_row(
    pid: &str,
    name: &str,
    status: &str,
    error: &WebReadError,
    owner: &str,
) -> Value {
    let mut error = error.clone();
    let mut row = pending(pid, name);
    row["status"] = json!(status);
    if matches!(status, "failed" | "partial" | "cancelled")
        && matches!(
            error.code.as_str(),
            "product_unavailable" | "product_no_match"
        )
    {
        if error.kind == "qianchuan"
            && !owner.is_empty()
            && error.product_id == pid
            && error.account_id == owner
        {
            row["status"] = json!("skipped");
            row["source"] = json!("web");
            row["account_id"] = json!(owner);
            row["product_outcome"] = json!(error.code);
        } else {
            error = WebReadError {
                message: "商品不可选提示未能同时核对本款完整 ID 和本次投放户。".into(),
                code: "product_search_unverified".into(),
                kind: "qianchuan".into(),
                ..Default::default()
            };
        }
    }
    let d = diagnostic(
        &Evidence {
            message: &error.message,
            reported: &error.code,
            kind: &error.kind,
            category: &error.category,
            outcome_unknown: error.write_state == "unknown",
            ..Default::default()
        },
        "accounts",
        &row,
        WriteState::None,
    );
    row["message"] = d["reason"].clone();
    row["diagnostic"] = d;
    row
}
fn remember_web(
    (store, principal, advertiser): (&aixkom_store::Store, &str, &str),
    row: &mut Value,
    scope: &[String],
    stopped: bool,
    stamp: f64,
    saved_batch: bool,
) -> Result<(), Error> {
    row["read_attempted"] = json!(!stopped);
    let owner = if advertiser.is_empty() {
        row["account_id"].as_str().unwrap_or("").to_owned()
    } else {
        advertiser.to_owned()
    };
    if owner.is_empty() {
        return Ok(());
    }
    if saved_batch
        && matches!(
            row["status"].as_str(),
            Some("partial" | "failed" | "cancelled")
        )
        && row["diagnostic"].is_null()
    {
        row["diagnostic"] = diagnostic(
            &Evidence {
                message: row["message"].as_str().unwrap_or_default(),
                ..Default::default()
            },
            "accounts",
            row,
            WriteState::None,
        );
    }
    let resolved = confirmed_product_outcome(row, &owner, row["product_id"].as_str().unwrap_or(""))
        || (row["account_id"] == owner
            && roster::selection(row, row["accounts"].as_array().unwrap(), scope).1);
    if row["account_id"].as_str().is_none_or(str::is_empty) {
        row["account_id"] = json!(owner);
    }
    row["evidence_at"] = json!(stamp);
    if resolved {
        row["expires_at"] = json!(stamp + 86400.);
    } else {
        row["selection_ready"] = json!(false);
        row["last_attempt_at"] = json!(stamp);
        if !saved_batch || !qianchuan_domain::truthy(&row["retry_after_at"]) {
            row["retry_after_at"] = json!(stamp + 900.);
        }
    }
    roster::remember_stopped(store, principal, &owner, row, stamp, scope, stopped)
}

#[cfg(test)]
#[path = "jobs_saved_batch_tests.rs"]
mod saved_batch_tests;
