#[path = "qianchuan_actions.rs"]
mod actions;
use aixkom_contracts::{BridgeErrorCode as Code, BridgeReply};
use aixkom_qianchuan_http::{
    Ctx, LatestRead, LocalReads, LocalState,
    http::{Error, Reader},
    jobs::{BatchAccountJobs, WEB_NOT_READY, WebRosterReader},
    oauth::{
        Secret,
        grant_store::GrantStore,
        runtime::{PreparedConnection, Provider, Runtime, Service},
        transport::Transport,
    },
};
use aixkom_store::Store;
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};
type BatchNotify = Arc<dyn Fn(&str, &str) + Send + Sync>;

fn error(message: &str) -> Error {
    Error {
        category: "platform",
        message: message.into(),
        status: None,
        business_code: None,
        retry_after: None,
        request_id: None,
    }
}
fn invalid(message: &str) -> BridgeReply {
    BridgeReply::failure(Code::InvalidArgs, message, None)
}
pub(super) fn batch_error(message: &str, payload: &Value) -> BridgeReply {
    use aixkom_qianchuan_http::errors::{Evidence, WriteState, diagnostic};
    let detail = diagnostic(
        &Evidence {
            message,
            ..Default::default()
        },
        "accounts",
        payload,
        WriteState::None,
    );
    BridgeReply::failure(
        Code::InvalidArgs,
        detail["reason"].as_str().unwrap_or(message),
        Some(detail.clone()),
    )
}
fn preference(store: &Store, account: &str, name: &str) -> Result<Option<Value>, String> {
    store
        .read_snapshot(|db| db.preference(Some(account), Some(name)))
        .map_err(|_| "本机偏好未能读取。".to_owned())?
        .map(|s| serde_json::from_str(&s).map_err(|_| "本机偏好格式无效。".to_owned()))
        .transpose()
}
fn save(store: &Store, account: &str, name: &str, value: &Value) -> Result<(), String> {
    let text = aixkom_qianchuan_library::dumps(value);
    store
        .batch_transaction(|tx| {
            tx.replace_preference(Some(account), Some(name), &text)
                .map(|_| ())
        })
        .map_err(|_| "本机偏好未能保存。".into())
}
struct Reads(Arc<Store>);
impl LocalReads for Reads {
    fn snapshot(&self, advertiser: &str) -> Result<LocalState, String> {
        Ok(LocalState {
            palette: preference(&self.0, "", "palette")?
                .and_then(|v| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned)),
            template: preference(&self.0, advertiser, "template")?.unwrap_or(Value::Null),
            ..LocalState::default()
        })
    }
}
#[derive(Clone)]
struct Connection {
    ctx: Ctx,
    primary: String,
    peers: Vec<String>,
    token: Secret,
    provider: Arc<Provider>,
    shop: bool,
}
struct ApiService {
    connection: Arc<Mutex<Option<Connection>>>,
    action_gate: Arc<Mutex<()>>,
    store: Arc<Store>,
    latest: Arc<LatestRead>,
    principal: String,
    port: Option<u16>,
    jobs: Arc<Mutex<Value>>,
    batch: Arc<BatchAccountJobs>,
}
fn ids(value: &Value) -> Result<Vec<String>, Error> {
    let Some(values) = value.as_array() else {
        return Err(error("请选择明细后再继续。"));
    };
    let mut ids = Vec::new();
    for value in values {
        let s = identifier(value)?;
        if !ids.contains(&s) {
            ids.push(s);
        }
    }
    Ok(ids)
}
fn identifier(v: &Value) -> Result<String, Error> {
    let s = v
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| v.to_string());
    let s = s.trim();
    if s.is_empty() || s.len() > 20 || s.starts_with('0') || !s.bytes().all(|b| b.is_ascii_digit())
    {
        Err(error("账户、商品和计划 ID 须为完整的数字文本。"))
    } else {
        Ok(s.into())
    }
}
impl Service for ApiService {
    fn suspend(&self, token: &Secret) {
        let c = self.connection.lock().unwrap();
        if let Some(c) = c.as_ref().filter(|c| c.token.matches(token)) {
            c.provider.revoke();
        }
    }
    fn prepare(&self, token: Secret, p: &Value) -> Result<PreparedConnection, Error> {
        let primary = identifier(&p["advertiser_id"])?;
        // Provider refuses an empty token before any network request.
        let peers = ids(p.get("compare_ids").unwrap_or(&json!([])))?;
        let mut trusted = vec![primary.clone()];
        for id in peers {
            if !trusted.contains(&id) {
                trusted.push(id);
            }
        }
        let provider = Arc::new(Provider::new(&trusted, token.clone()));
        use aixkom_qianchuan_http::http::TokenProvider;
        if provider.current(&primary).is_err() {
            return Err(error("请输入已授权的 Access Token。"));
        }
        let reader = |id: &str| -> Result<Reader, Error> {
            #[cfg(feature = "test-doubles")]
            {
                Reader::loopback(
                    id,
                    provider.clone(),
                    self.port.unwrap_or(1),
                    std::time::Duration::from_secs(20),
                )
            }
            #[cfg(not(feature = "test-doubles"))]
            {
                let _ = self.port;
                Reader::new(id, provider.clone())
            }
        };
        let main = reader(&primary)?;
        main.validate()?;
        if p["verify_account_access"] == true {
            main.validate_account_access()?;
        }
        let mut compare = Vec::new();
        for id in trusted.iter().skip(1) {
            let r = reader(id)?;
            r.validate()?;
            compare.push(Arc::new(r));
        }
        let catalog = if qianchuan_domain::truthy(&p["shop_credentials"]) {
            if !p["shop_credentials"].is_object() {
                return Err(error("当前步骤未取得可核实的结果。"));
            }
            let c = &p["shop_credentials"];
            #[cfg(feature = "test-doubles")]
            let result = aixkom_doudian::catalog::Catalog::loopback(
                c["app_key"].as_str().unwrap_or(""),
                c["app_secret"].as_str().unwrap_or(""),
                c["token"].as_str().unwrap_or(""),
                self.port.unwrap_or(1),
            );
            #[cfg(not(feature = "test-doubles"))]
            let result = aixkom_doudian::catalog::Catalog::new(
                c["app_key"].as_str().unwrap_or(""),
                c["app_secret"].as_str().unwrap_or(""),
                c["token"].as_str().unwrap_or(""),
            );
            Some(Arc::new(result.map_err(|m| error(&m))?))
        } else {
            None
        };
        let registered = self
            .store
            .read_snapshot(|db| aixkom_qianchuan_library::load_accounts(db, &json!(primary)))
            .map_err(|_| error("本机抖音号列表未能读取，请在「管理抖音号」中重新保存。"))?;
        let template = preference(&self.store, &primary, "template")
            .map_err(|m| error(&m))?
            .unwrap_or(Value::Null);
        let ctx = Ctx::new(
            main,
            self.store.clone(),
            self.principal.clone(),
            self.latest.clone(),
            registered.as_array().unwrap().clone(),
        )?
        .with_jobs(self.jobs.clone())
        .with_sources(catalog.clone(), compare)?
        .with_local_reads(Arc::new(Reads(self.store.clone())));
        let peers = trusted.into_iter().skip(1).collect::<Vec<_>>();
        let shop = catalog.is_some();
        let data = json!({"advertiser_id":primary,"compare_ids":peers,"template":template,"shop_catalog_enabled":shop});
        let connection = Connection {
            ctx,
            primary,
            peers,
            token,
            provider,
            shop,
        };
        let slot = self.connection.clone();
        let action_gate = self.action_gate.clone();
        Ok(PreparedConnection {
            data,
            commit: Box::new(move || {
                let _action = action_gate.lock().unwrap();
                let mut current = slot.lock().unwrap();
                if let Some(old) = current.as_ref() {
                    old.provider.revoke();
                }
                *current = Some(connection);
            }),
        })
    }
    fn disconnect_if_token(&self, token: &Secret) {
        let _action = self.action_gate.lock().unwrap();
        let mut c = self.connection.lock().unwrap();
        if c.as_ref().is_some_and(|c| c.token.matches(token)) {
            c.as_ref().unwrap().provider.revoke();
            *c = None;
        }
    }
    fn replace_token(&self, old: &Secret, new: &Secret) -> bool {
        let mut c = self.connection.lock().unwrap();
        if let Some(c) = c.as_mut().filter(|c| c.token.matches(old)) {
            c.provider.replace(old, new);
            c.token = new.clone();
            true
        } else {
            false
        }
    }
}
pub(super) struct Engine {
    runtime: Arc<Runtime>,
    service: Arc<ApiService>,
    latest: Arc<LatestRead>,
}
impl Engine {
    pub fn new(root: &Path, latest: Arc<LatestRead>) -> Result<Self, String> {
        let store =
            Arc::new(Store::open(&root.join("qianchuan")).map_err(|_| "千川本地存储未能打开。")?);
        #[cfg(feature = "test-doubles")]
        let loopback_port = std::env::var("R16_LOOPBACK_PORT")
            .ok()
            .map(|s| s.parse::<u16>())
            .transpose()
            .map_err(|_| "回环端口无效。")?
            .unwrap_or(1);
        #[cfg(feature = "test-doubles")]
        let port = Some(loopback_port);
        #[cfg(not(feature = "test-doubles"))]
        let port = None;
        let principal = principal()?;
        let batch = Arc::new(
            BatchAccountJobs::new(store.clone(), principal.clone()).map_err(|e| e.message)?,
        );
        let service = Arc::new(ApiService {
            connection: Arc::default(),
            action_gate: Arc::default(),
            store,
            latest: latest.clone(),
            principal,
            port,
            jobs: batch.state(),
            batch,
        });
        let grant = GrantStore::new(root).map_err(|e| e.to_string())?;
        #[cfg(feature = "test-doubles")]
        let runtime = {
            let callback = std::env::var("R16_CALLBACK_PORT")
                .ok()
                .map(|s| s.parse::<u16>())
                .transpose()
                .map_err(|_| "回环端口无效。")?
                .unwrap_or(1);
            Runtime::testing(
                grant,
                Arc::new(Transport::loopback(loopback_port).map_err(|e| e.message)?),
                service.clone(),
                Arc::new(RecordedOpener {
                    port: callback,
                    mode: std::env::var("R16_AUTO_CALLBACK").ok(),
                }),
                latest.clone(),
                Arc::new(aixkom_qianchuan_http::oauth::runtime::SystemClock::default()),
                callback,
                600.,
            )
            .map_err(|e| e.message)?
        };
        #[cfg(not(feature = "test-doubles"))]
        let runtime = Runtime::new(
            grant,
            Arc::new(Transport::production().map_err(|e| e.message)?),
            service.clone(),
            Arc::new(aixkom_qianchuan_http::oauth::runtime::SystemOpener),
            latest.clone(),
        );
        Ok(Self {
            runtime,
            service,
            latest,
        })
    }
    pub fn primary(&self) -> String {
        self.service
            .connection
            .lock()
            .unwrap()
            .as_ref()
            .map(|c| c.primary.clone())
            .unwrap_or_default()
    }
    pub fn set_batch_notify(&self, notify: BatchNotify) {
        self.service.batch.set_notify(notify);
    }
    pub fn primary_provider(&self) -> Arc<dyn Fn() -> Option<String> + Send + Sync> {
        let connection = self.service.connection.clone();
        Arc::new(move || {
            connection
                .lock()
                .unwrap()
                .as_ref()
                .map(|c| c.primary.clone())
        })
    }
    pub fn set_web_reader(&self, reader: Option<Arc<dyn WebRosterReader>>) {
        self.service.batch.set_web_reader(reader);
    }
    pub(crate) fn read_for_batch(
        &self,
        owner: &str,
        products: &Value,
        handles: &[String],
        force_refresh: bool,
    ) -> Result<serde_json::Map<String, Value>, Box<aixkom_qianchuan_http::jobs::WebReadError>>
    {
        self.service
            .batch
            .read_for_batch(owner, products, handles, force_refresh)
            .map_err(Box::new)
    }
    pub fn set_legacy_reader(
        &self,
        reader: Option<Arc<dyn aixkom_qianchuan_http::jobs::LegacyRosterReader>>,
    ) {
        self.service.batch.set_legacy_reader(reader);
    }
    /// Service-level read for dual lookup. No sequence, save_review or notice.
    pub fn lookup_plans_read(&self, p: &Value) -> Result<Value, Error> {
        self.runtime
            .service_ready("lookup_plans")
            .map_err(|e| error(&e.message))?;
        let c = self
            .service
            .connection
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| error("请先连接已授权的千川账户。"))?;
        let (data, ctx) = self.lookup_context(&c, p)?;
        aixkom_qianchuan_http::read_action("qianchuan", "lookup_plans", &data, &ctx)
    }
    fn lookup_context(&self, c: &Connection, p: &Value) -> Result<(Value, Ctx), Error> {
        let data = aixkom_qianchuan_library::lookup_payload(&self.service.store, p)
            .map_err(|e| error(&aixkom_qianchuan_library::error_message(&e)))?;
        let mut registered = self
            .service
            .store
            .read_snapshot(|db| aixkom_qianchuan_library::load_accounts(db, &json!(c.primary)))
            .map_err(|_| error("本机抖音号列表未能读取，请在「管理抖音号」中重新保存。"))?;
        if let Some(handles) = p["account_ids"].as_array() {
            for handle in handles {
                let entry = qianchuan_domain::registry::entries(&json!([{"id":handle}]), &[])
                    .map_err(|e| error(e.trim_start_matches("ValueError: ")))?;
                let row = &entry[0];
                let id = row["id"].as_str().unwrap();
                if !registered
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["id"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(id)))
                {
                    registered.as_array_mut().unwrap().push(row.clone());
                }
            }
        }
        Ok((
            data,
            c.ctx
                .clone()
                .with_registered(registered.as_array().unwrap().clone()),
        ))
    }
    fn batch(&self, action: &str, p: &Value) -> BridgeReply {
        if matches!(action, "start" | "cached" | "retry")
            && qianchuan_domain::truthy(&p["read_mode"])
            && !matches!(p["read_mode"].as_str(), Some("api" | "web" | "auto"))
        {
            return batch_error("请选择千川 API 或网页登录方式。", p);
        }
        let saved = self.service.jobs.lock().unwrap().clone();
        let mode = p["read_mode"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if matches!(action, "retry" | "status" | "cancel") {
                    saved["read_mode"].as_str().unwrap_or("web")
                } else {
                    "web"
                }
            });
        if mode == "api"
            && let Err(e) = self.runtime.service_ready(action)
        {
            return batch_error(&e.message, p);
        }
        let connection = self.service.connection.lock().unwrap().clone();
        match self
            .service
            .batch
            .action(action, p, connection.as_ref().map(|c| &c.ctx))
        {
            Ok(data) => BridgeReply::success(data),
            Err(e)
                if e.message == WEB_NOT_READY
                    || (e.message == "请先连接已授权的千川账户。" && connection.is_none()) =>
            {
                super::doudian::not_ready("accounts", p, false)
            }
            Err(e) => batch_error(&e.message, p),
        }
    }
    pub fn oauth(&self, action: &str, p: &Value) -> BridgeReply {
        match self.runtime.dispatch(action, p) {
            Ok(mut data) => {
                let phase = data["phase"].as_str().unwrap_or("");
                if action == "start"
                    && matches!(
                        phase,
                        "waiting" | "exchanging" | "choose_account" | "connected"
                    )
                {
                    let app = p["app_id"]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| p["app_id"].to_string());
                    let _ = save(&self.service.store, "", "oauth_app_id", &json!(app.trim()));
                }
                if matches!(phase, "idle" | "error" | "expired" | "cancelled")
                    && let Ok(hint) = preference(&self.service.store, "", "oauth_app_id")
                {
                    data["app_id_hint"] = hint.unwrap_or_else(|| json!(""));
                }
                BridgeReply::success(data)
            }
            Err(e) => invalid(&e.message),
        }
    }
    pub fn dispatch(
        &self,
        method: &str,
        action: &str,
        p: &Value,
        notify: &dyn Fn(&str, &str),
    ) -> BridgeReply {
        let seq = if method == "qianchuan" {
            match action {
                "scan" => Some(("scan", self.latest.begin("scan"))),
                "lookup_plans" => Some(("lookup", self.latest.begin("lookup"))),
                _ => None,
            }
        } else {
            None
        };
        let reject = |message: &str| {
            let reject = || {
                if action == "lookup_plans" {
                    notify("商品计划查漏未完成", "请在工具箱查看原因。");
                }
                invalid(message)
            };
            match seq {
                Some((pane, sequence)) => self.latest.finish(pane, sequence, reject),
                None => reject(),
            }
        };
        if method == "qianchuan" && action == "connect" {
            return match self.runtime.connect_manual(p) {
                Ok(v) => BridgeReply::success(v),
                Err(e) => invalid(&e.message),
            };
        }
        if method == "qianchuan" && actions::handles(action) {
            return actions::dispatch(self, action, p);
        }
        if method == "qianchuan_batch_accounts" {
            return self.batch(action, p);
        }
        if let Err(e) = self.runtime.service_ready(action) {
            return reject(&e.message);
        }
        if method == "qianchuan" {
            if action == "save_palette" {
                if !matches!(p["palette"].as_str(), Some("orange" | "blue")) {
                    return invalid("请选择暖橙或亮蓝。");
                }
                return match save(&self.service.store, "", "palette", &p["palette"]) {
                    Ok(()) => BridgeReply::success(json!({"palette":p["palette"]})),
                    Err(m) => invalid(&m),
                };
            }
            if action == "status" {
                return match self.status() {
                    Ok(v) => BridgeReply::success(v),
                    Err(e) => invalid(&e),
                };
            }
        }
        let generation = self.runtime.generation();
        let connection = self.service.connection.lock().unwrap().clone();
        let Some(c) = connection else {
            return reject("请先连接已授权的千川账户。");
        };
        if p.get("expected_advertiser_id")
            .is_some_and(|v| !v.is_null() && v != &c.primary)
        {
            return reject("当前投放账户已经切换，请在新账户重新核对后再操作。");
        }
        if action == "save_template" {
            return match template(p)
                .and_then(|v| save(&self.service.store, &c.primary, "template", &v).map(|_| v))
            {
                Ok(v) => BridgeReply::success(json!({"template":v})),
                Err(e) => invalid(&e),
            };
        }
        if method == "qianchuan"
            && !matches!(
                action,
                "scan" | "lookup_plans" | "accounts" | "product_roster"
            )
        {
            return invalid("未知的千川操作。");
        }
        let mut data = p.clone();
        if !data.is_object() {
            data = json!({});
        }
        let mut ctx = actions::context(c.ctx.clone());
        let result = (|| {
            if action == "lookup_plans" {
                (data, ctx) = self.lookup_context(&c, p)?;
            }
            if action == "product_roster"
                && !data
                    .as_object()
                    .unwrap()
                    .contains_key("expected_advertiser_id")
            {
                data["expected_advertiser_id"] = json!(c.primary);
            }
            if method == "qianchuan" && action == "scan" {
                actions::scan(self, &ctx, &data)
            } else {
                aixkom_qianchuan_http::read_action(method, action, &data, &ctx)
            }
        })();
        if result
            .as_ref()
            .is_err_and(|e| matches!(e.business_code, Some(40102 | 40104)))
        {
            let accepted = std::cell::Cell::new(false);
            let reject = || {
                accepted.set(true);
                if action == "lookup_plans" {
                    notify("商品计划查漏未完成", "请在工具箱查看原因。");
                }
                invalid(&result.as_ref().err().unwrap().message)
            };
            let reply = match seq {
                Some((pane, seq)) => self.latest.finish(pane, seq, reject),
                None => reject(),
            };
            if accepted.get()
                && let Some(message) = self.runtime.handle_api_error(&c.token, generation)
            {
                return invalid(&message);
            }
            return reply;
        }
        let accept = || match result {
            Ok(mut result) => {
                aixkom_qianchuan_http::accept_read(action, &data, &ctx);
                if action == "lookup_plans" {
                    result["source"] = json!("api");
                    if aixkom_qianchuan_library::save_review(
                        &self.service.store,
                        &result,
                        None,
                        false,
                        p["supplement"] == true,
                        super::qianchuan::clock(),
                    )
                    .is_err()
                    {
                        if !result["warnings"].is_array() {
                            result["warnings"] = json!([]);
                        }
                        result["warnings"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("本次结果可在当前窗口查看，本机未能保存这份核对表。"));
                    }
                    let items = result["items"].as_array().unwrap();
                    let pending = items.iter().filter(|r| r["status"] == "review").count();
                    notify(
                        "商品计划查漏结束",
                        &format!(
                            "共 {} 款，已核实 {} 款，待核对 {} 款。",
                            items.len(),
                            items.len() - pending,
                            pending
                        ),
                    );
                }
                BridgeReply::success(result)
            }
            Err(e) => {
                if action == "lookup_plans" {
                    notify("商品计划查漏未完成", "请在工具箱查看原因。");
                }
                if method == "qianchuan_batch_accounts" {
                    batch_error(&e.message, p)
                } else {
                    invalid(&e.message)
                }
            }
        };
        match seq {
            Some((pane, seq)) => self
                .latest
                .finish(pane, seq, || accept().with_query_seq(seq)),
            None => accept(),
        }
    }
    fn status(&self) -> Result<Value, String> {
        let c = self.service.connection.lock().unwrap().clone();
        let primary = c.as_ref().map(|c| c.primary.as_str()).unwrap_or("");
        Ok(
            json!({"connected":c.is_some(),"advertiser_id":primary,"shop_catalog_enabled":c.as_ref().is_some_and(|c|c.shop),"palette":preference(&self.service.store,"","palette")?.filter(qianchuan_domain::truthy).unwrap_or_else(||json!("orange")),"template":if primary.is_empty(){Value::Null}else{preference(&self.service.store,primary,"template")?.unwrap_or(Value::Null)},"compare_ids":c.map(|c|c.peers).unwrap_or_default()}),
        )
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        self.runtime.close();
    }
}
#[cfg(feature = "test-doubles")]
struct RecordedOpener {
    port: u16,
    mode: Option<String>,
}
#[cfg(feature = "test-doubles")]
impl aixkom_qianchuan_http::oauth::runtime::Opener for RecordedOpener {
    fn open(&self, url: &str) -> bool {
        if matches!(self.mode.as_deref(), Some("approve" | "deny")) {
            use std::io::{Read, Write};
            let Some(state) = url
                .split('?')
                .nth(1)
                .and_then(|q| q.split('&').find_map(|p| p.strip_prefix("state=")))
                .filter(|s| s.bytes().all(|c| c.is_ascii_hexdigit()))
            else {
                return false;
            };
            let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", self.port)) else {
                return false;
            };
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let field = if self.mode.as_deref() == Some("approve") {
                "auth_code=synthetic-code"
            } else {
                "error=access_denied"
            };
            if write!(stream,"GET /oauth/qianchuan/callback?state={state}&{field} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",self.port).is_err(){return false;}
            let mut response = Vec::new();
            if stream.take(65536).read_to_end(&mut response).is_err() {
                return false;
            }
        }
        true
    }
}

pub(super) fn principal() -> Result<String, String> {
    #[cfg(windows)]
    {
        use sha2::{Digest, Sha256};
        use windows_sys::Win32::{
            Foundation::{CloseHandle, LocalFree},
            Security::{
                Authorization::ConvertSidToStringSidW, GetTokenInformation, TOKEN_QUERY,
                TOKEN_USER, TokenUser,
            },
            System::Threading::{GetCurrentProcess, OpenProcessToken},
        };
        let mut token = std::ptr::null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err("无法核实本机用户身份。".into());
        }
        let result = (|| {
            let mut length = 0;
            unsafe {
                GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut length);
            }
            let mut buffer = vec![0usize; (length as usize).div_ceil(std::mem::size_of::<usize>())];
            if unsafe {
                GetTokenInformation(
                    token,
                    TokenUser,
                    buffer.as_mut_ptr().cast(),
                    length,
                    &mut length,
                )
            } == 0
            {
                return None;
            }
            let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
            let mut text = std::ptr::null_mut();
            if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut text) } == 0 {
                return None;
            }
            let mut len = 0;
            unsafe {
                while *text.add(len) != 0 {
                    len += 1;
                }
            }
            let sid = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
            unsafe {
                LocalFree(text.cast());
            }
            Some(format!("{:x}", Sha256::digest(sid.as_bytes())))
        })();
        unsafe {
            CloseHandle(token);
        }
        result.ok_or_else(|| "无法核实本机用户身份。".into())
    }
    #[cfg(not(windows))]
    Err("无法核实本机用户身份。".into())
}
fn template(p: &Value) -> Result<Value, String> {
    let mut out = json!({});
    for k in ["include_videos", "pause_when_empty", "commission", "aigc"] {
        out[k] = json!(p[k] == true);
    }
    for (k, label) in [("budget", "预算"), ("roi", "ROI")] {
        out[k] = json!("");
        if !p[k].is_null() && p[k] != "" {
            let raw = p[k]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| p[k].to_string());
            out[k] = json!(
                decimal_fixed(&raw)
                    .ok_or_else(|| format!("{label}须为正数，最多保留两位小数。"))?
            );
        }
    }
    out["timing"] = json!(if p["timing"] == "range" {
        "range"
    } else {
        "long"
    });
    for k in ["start_date", "end_date"] {
        if qianchuan_domain::truthy(&p[k]) && !p[k].is_string() {
            return Err("请输入有效的投放日期。".into());
        }
        let v = p[k].as_str().unwrap_or("");
        if !v.is_empty() && !regex_date(v) {
            return Err("请输入有效的投放日期。".into());
        }
        out[k] = json!(if out["timing"] == "range" { v } else { "" });
    }
    let selected = ids(p.get("account_ids").unwrap_or(&json!([]))).map_err(|e| e.message)?;
    out["account_ids"] = json!(selected);
    out["independent_account_ids"] = qianchuan_domain::validate_independent(
        &selected,
        p.get("independent_account_ids").unwrap_or(&json!([])),
    )
    .map_err(|e| e.trim_start_matches("ValueError: ").to_owned())?;
    Ok(out)
}
fn decimal_fixed(raw: &str) -> Option<String> {
    let text = raw.trim().replace('_', "");
    let text = text.strip_prefix('+').unwrap_or(&text);
    if text.starts_with('-') {
        return None;
    }
    let parts = text.split(['e', 'E']).collect::<Vec<_>>();
    if parts.len() > 2 {
        return None;
    }
    let exponent = if parts.len() == 2 {
        parts[1].parse::<i64>().ok()?
    } else {
        0
    };
    let mantissa = parts[0];
    let pieces = mantissa.split('.').collect::<Vec<_>>();
    if pieces.len() > 2 {
        return None;
    }
    let digits = pieces.concat();
    if digits.is_empty()
        || !digits.bytes().all(|b| b.is_ascii_digit())
        || !digits.bytes().any(|b| b != b'0')
    {
        return None;
    }
    let point = (pieces[0].len() as i64).checked_add(exponent)?;
    let first = digits.bytes().position(|b| b != b'0')? as i64;
    if point - first > 26
        || point < -2
        || digits
            .bytes()
            .enumerate()
            .any(|(i, c)| i as i64 >= point + 2 && c != b'0')
    {
        return None;
    }
    let mut result = if point <= 0 {
        format!("0.{}{}", "0".repeat((-point) as usize), digits)
    } else if point >= digits.len() as i64 {
        format!(
            "{}{}",
            digits,
            "0".repeat((point - digits.len() as i64) as usize)
        )
    } else {
        let point = point as usize;
        format!("{}.{}", &digits[..point], &digits[point..])
    };
    let zeros = result.bytes().take_while(|b| *b == b'0').count();
    if zeros > 0 {
        let keep = if result.as_bytes().get(zeros) == Some(&b'.') {
            zeros - 1
        } else {
            zeros
        };
        result.drain(..keep);
    }
    Some(result)
}
fn regex_date(s: &str) -> bool {
    s.len() == 10
        && s.bytes().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
}

#[cfg(all(test, feature = "test-doubles"))]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::atomic::{AtomicBool, Ordering},
        thread::JoinHandle,
        time::Duration,
    };
    struct Server {
        port: u16,
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }
    impl Server {
        fn new() -> Self {
            Self::with_second(false)
        }
        fn with_second(allow_second: bool) -> Self {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            assert_ne!(port, 17645);
            listener.set_nonblocking(true).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let stopped = stop.clone();
            let thread = std::thread::spawn(move || {
                while !stopped.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            stream.set_nonblocking(false).unwrap();
                            stream
                                .set_read_timeout(Some(Duration::from_secs(2)))
                                .unwrap();
                            let mut bytes = Vec::new();
                            let mut byte = [0];
                            while !bytes.ends_with(b"\r\n\r\n") {
                                if stream.read(&mut byte).unwrap_or(0) == 0 {
                                    break;
                                }
                                bytes.push(byte[0]);
                            }
                            let path = String::from_utf8_lossy(&bytes);
                            if bytes.is_empty() {
                                continue;
                            }
                            let result = if path.contains("100003") && !allow_second {
                                json!({"code":40002})
                            } else if path.contains("uni_promotion/list/") {
                                json!({"code":0,"data":{"ad_list":[],"page_info":{"page":1,"total_number":0,"total_page":1}}})
                            } else if allow_second {
                                json!({"code":0,"data":{"list":[{"advertiser_id":"100001"},{"advertiser_id":"100003"}]}})
                            } else {
                                json!({"code":0,"data":{"list":[{"advertiser_id":"100001"}]}})
                            };
                            let body = result.to_string();
                            write!(stream,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5))
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                port,
                stop,
                thread: Some(thread),
            }
        }
    }
    impl Drop for Server {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(t) = self.thread.take() {
                t.join().unwrap();
            }
        }
    }
    fn engine(root: &Path, port: u16, latest: Arc<LatestRead>) -> Engine {
        let store = Arc::new(Store::open(&root.join("qianchuan")).unwrap());
        let principal = principal().unwrap();
        let batch = Arc::new(BatchAccountJobs::new(store.clone(), principal.clone()).unwrap());
        let service = Arc::new(ApiService {
            connection: Arc::default(),
            action_gate: Arc::default(),
            store,
            latest: latest.clone(),
            principal,
            port: Some(port),
            jobs: batch.state(),
            batch,
        });
        let runtime = Runtime::testing(
            GrantStore::new(root).unwrap(),
            Arc::new(Transport::loopback(port).unwrap()),
            service.clone(),
            Arc::new(RecordedOpener {
                port: 1,
                mode: None,
            }),
            latest.clone(),
            Arc::new(aixkom_qianchuan_http::oauth::runtime::SystemClock::default()),
            1,
            600.,
        )
        .unwrap();
        Engine {
            runtime,
            service,
            latest,
        }
    }
    #[test]
    fn primary_is_committed_only_after_validation_and_forget_disconnects() {
        let root = tempfile::tempdir().unwrap();
        let server = Server::new();
        let latest = Arc::new(LatestRead::default());
        let engine = engine(root.path(), server.port, latest.clone());
        assert!(engine.primary().is_empty());
        assert!(Arc::ptr_eq(&latest, &engine.service.latest));
        assert!(Arc::ptr_eq(&latest, &engine.latest));
        let reply = engine.dispatch(
            "qianchuan",
            "connect",
            &json!({"advertiser_id":"100001","token":"synthetic-only","shop_credentials":{}}),
            &|_, _| {},
        );
        assert_eq!(serde_json::to_value(reply).unwrap()["ok"], true);
        assert_eq!(engine.primary(), "100001");
        let seq_catalog = latest.begin("catalog");
        let seq_product = latest.begin("product_view");
        let seq_lookup = latest.begin("lookup");
        let seq_scan = latest.begin("scan");
        let bad = engine.oauth(
            "select",
            &json!({"advertiser_id":"100003","expected_advertiser_id":"99"}),
        );
        assert_eq!(serde_json::to_value(bad).unwrap()["ok"], false);
        assert_eq!(engine.primary(), "100001");
        for (pane, seq) in [("lookup", seq_lookup), ("scan", seq_scan)] {
            assert_eq!(
                serde_json::to_value(
                    latest.finish(pane, seq, || BridgeReply::success(Value::Null))
                )
                .unwrap()["stale"],
                true
            );
        }
        for (pane, seq) in [("catalog", seq_catalog), ("product_view", seq_product)] {
            assert!(
                serde_json::to_value(
                    latest.finish(pane, seq, || BridgeReply::success(Value::Null))
                )
                .unwrap()
                .get("stale")
                .is_none()
            );
        }
        let reply = engine.dispatch(
            "qianchuan",
            "connect",
            &json!({"advertiser_id":"100003","token":"other-synthetic"}),
            &|_, _| {},
        );
        assert_eq!(serde_json::to_value(reply).unwrap()["ok"], false);
        assert_eq!(engine.primary(), "100001");
        let forgotten = engine.oauth("forget", &Value::Null);
        assert_eq!(
            serde_json::to_value(forgotten).unwrap()["data"]["phase"],
            "idle"
        );
        assert!(engine.primary().is_empty());
    }
    #[test]
    fn failed_forget_keeps_primary_and_readonly_accessor_does_not_load_saved_hint() {
        let root = tempfile::tempdir().unwrap();
        let server = Server::new();
        let engine = engine(root.path(), server.port, Arc::default());
        let r = engine
            .runtime
            .connect_manual(&json!({"advertiser_id":"100001","token":"synthetic-only"}));
        assert!(r.is_ok());
        let store = GrantStore::new(root.path()).unwrap();
        let revision = store.load().unwrap().0;
        store.update(revision, None).unwrap();
        let failed = engine.oauth("forget", &Value::Null);
        assert_eq!(serde_json::to_value(failed).unwrap()["ok"], false);
        assert_eq!(engine.primary(), "100001");
        drop(engine);
        let reopened = engine_for_read(root.path(), server.port);
        assert!(reopened.primary().is_empty());
    }
    fn engine_for_read(root: &Path, port: u16) -> Engine {
        engine(root, port, Arc::default())
    }
    #[test]
    fn template_decimal_quantization_matches_fixed_text_and_rejects_invalid_dates() {
        for (input, expected) in [
            ("1e2", "100"),
            ("2.5000", "2.5000"),
            ("00100.00", "100.00"),
            ("+100", "100"),
            (".50", "0.50"),
            (" 1_000.00 ", "1000.00"),
        ] {
            assert_eq!(decimal_fixed(input).as_deref(), Some(expected));
        }
        for input in ["0.001", "0", "-1", "NaN", "1e99999999", "1e27"] {
            assert!(decimal_fixed(input).is_none());
        }
        assert!(template(&json!({"start_date":123})).is_err());
    }
    #[test]
    fn lookup_saves_review_and_uses_injected_success_and_failure_notices() {
        let root = tempfile::tempdir().unwrap();
        let server = Server::new();
        let engine = engine(root.path(), server.port, Arc::default());
        assert!(
            engine
                .runtime
                .connect_manual(&json!({"advertiser_id":"100001","token":"synthetic-only"}))
                .is_ok()
        );
        save(
            &engine.service.store,
            "lookup:100001",
            "douyin_accounts",
            &json!([{"id":"demo002"}]),
        )
        .unwrap();
        let notices = Mutex::new(Vec::<(String, String)>::new());
        let notify = |title: &str, message: &str| {
            notices.lock().unwrap().push((title.into(), message.into()))
        };
        let result = engine.dispatch(
            "qianchuan",
            "lookup_plans",
            &json!({"product_ids":["100002"],"account_ids":["demo002"]}),
            &notify,
        );
        let value = serde_json::to_value(result).unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(value["data"]["source"], "api");
        assert!(
            preference(&engine.service.store, "lookup:100001", "last_review")
                .unwrap()
                .is_some()
        );
        let failed = engine.dispatch("qianchuan", "lookup_plans", &json!({}), &notify);
        assert_eq!(serde_json::to_value(failed).unwrap()["ok"], false);
        let notices = notices.lock().unwrap();
        assert_eq!(
            notices[0],
            (
                "商品计划查漏结束".into(),
                "共 1 款，已核实 1 款，待核对 0 款。".into()
            )
        );
        assert_eq!(
            notices[1],
            ("商品计划查漏未完成".into(), "请在工具箱查看原因。".into())
        );
    }
    #[test]
    fn live_primary_port_and_raw_lookup_leave_acceptance_to_the_caller() {
        let root = tempfile::tempdir().unwrap();
        let server = Server::with_second(true);
        let latest = Arc::new(LatestRead::default());
        let engine = engine(root.path(), server.port, latest.clone());
        let primary = engine.primary_provider();
        assert_eq!(primary(), None);
        engine
            .runtime
            .connect_manual(&json!({"advertiser_id":"100001","token":"synthetic-only"}))
            .unwrap();
        assert_eq!(primary().as_deref(), Some("100001"));
        let payload = json!({"product_ids":["100002"],"account_ids":["sample1"]});
        let seq = latest.begin("lookup");
        let raw = engine.lookup_plans_read(&payload).unwrap();
        assert_eq!(latest.begin("lookup"), seq + 1);
        assert!(
            preference(&engine.service.store, "lookup:100001", "last_review")
                .unwrap()
                .is_none()
        );
        let accepted = engine.dispatch("qianchuan", "lookup_plans", &payload, &|_, _| {});
        let data = serde_json::to_value(accepted).unwrap()["data"].clone();
        assert_eq!(raw["advertiser_id"], "100001");
        // Compare both paths with the same warmed Reader cache. The first HTTP
        // result may carry rate_limited:false while cached results omit it.
        assert_eq!(engine.lookup_plans_read(&payload).unwrap(), data);
        assert!(
            engine
                .lookup_plans_read(
                    &json!({"product_ids":["100002"],"expected_advertiser_id":"100099"})
                )
                .is_err()
        );
        engine
            .runtime
            .connect_manual(&json!({"advertiser_id":"100003","token":"synthetic-only"}))
            .unwrap();
        assert_eq!(primary().as_deref(), Some("100003"));
        engine.oauth("forget", &Value::Null);
        assert_eq!(primary(), None);
        assert!(engine.lookup_plans_read(&payload).is_err());
    }
    #[test]
    fn batch_notice_callback_observes_sink_set_after_engine_creation() {
        let root = tempfile::tempdir().unwrap();
        let server = Server::new();
        let engine = engine(root.path(), server.port, Arc::default());
        let slot = Arc::new(std::sync::OnceLock::<Arc<dyn crate::notice::NoticeSink>>::new());
        let late = slot.clone();
        engine.set_batch_notify(Arc::new(move |t, m| {
            if let Some(sink) = late.get() {
                sink.notify(t, m);
            }
        }));
        assert!(slot.get().is_none());
        assert!(
            slot.set(crate::notice::sink(root.path().to_owned()))
                .is_ok()
        );
        engine
            .runtime
            .connect_manual(&json!({"advertiser_id":"100001","token":"synthetic-only"}))
            .unwrap();
        assert_eq!(
            serde_json::to_value(engine.batch(
                "start",
                &json!({"read_mode":"api","product_ids":["100002"]})
            ))
            .unwrap()["ok"],
            true
        );
        let path = root.path().join("r15a-notices.jsonl");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !path.exists() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        let text = std::fs::read_to_string(path).unwrap();
        let value: Value = serde_json::from_str(text.trim()).unwrap();
        assert_eq!(value["title"], "整批可选抖音号读取完成");
        assert_eq!(text.lines().count(), 1);
    }
}
