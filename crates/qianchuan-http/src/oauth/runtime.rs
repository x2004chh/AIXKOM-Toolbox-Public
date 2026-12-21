use super::{
    Grant, OAuthError, Secret, accounts,
    grant_store::{GrantStore, RotationError, StoreError},
    listener::Listener,
    transport::{self, TokenData, Transport},
};
use crate::{
    LatestRead,
    http::{Error, TokenProvider},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub trait Opener: Send + Sync {
    fn open(&self, url: &str) -> bool;
}
pub trait Clock: Send + Sync {
    fn now(&self) -> f64;
    fn monotonic(&self) -> f64;
}
pub struct SystemClock(Instant);
impl Default for SystemClock {
    fn default() -> Self {
        Self(Instant::now())
    }
}
impl Clock for SystemClock {
    fn now(&self) -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64()
    }
    fn monotonic(&self) -> f64 {
        self.0.elapsed().as_secs_f64()
    }
}
pub struct SystemOpener;
impl Opener for SystemOpener {
    fn open(&self, url: &str) -> bool {
        #[cfg(all(windows, not(any(test, feature = "test-doubles"))))]
        {
            use windows_sys::Win32::UI::Shell::{
                SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW, ShellExecuteExW,
            };
            let verb = "open\0".encode_utf16().collect::<Vec<_>>();
            let url = url.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
            let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
            info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
            info.fMask = SEE_MASK_FLAG_NO_UI;
            info.lpVerb = verb.as_ptr();
            info.lpFile = url.as_ptr();
            info.nShow = 1;
            unsafe { ShellExecuteExW(&mut info) != 0 }
        }
        #[cfg(any(not(windows), test, feature = "test-doubles"))]
        {
            let _ = url;
            false
        }
    }
}
/// Network validation completes before the short commit closure is run under the authorization lock.
pub struct PreparedConnection {
    pub data: Value,
    pub commit: Box<dyn FnOnce() + Send>,
}
pub trait Service: Send + Sync {
    fn suspend(&self, _token: &Secret) {}
    fn prepare(&self, token: Secret, data: &Value) -> Result<PreparedConnection, Error>;
    fn disconnect_if_token(&self, token: &Secret);
    fn replace_token(&self, old: &Secret, new: &Secret) -> bool;
}

/// Trusted, advertiser-bound token source. An old response cannot invalidate a rotated value.
pub struct Provider {
    values: Mutex<BTreeMap<String, (Secret, bool)>>,
}
impl std::fmt::Debug for Provider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TokenProvider([REDACTED])")
    }
}
impl Provider {
    pub fn revoke(&self) {
        for (_, valid) in self.values.lock().unwrap().values_mut() {
            *valid = false;
        }
    }
    pub fn new(ids: &[String], token: Secret) -> Self {
        Self {
            values: Mutex::new(
                ids.iter()
                    .map(|id| (id.clone(), (token.clone(), true)))
                    .collect(),
            ),
        }
    }
    pub fn replace(&self, previous: &Secret, renewed: &Secret) {
        for (token, valid) in self.values.lock().unwrap().values_mut() {
            if token.expose() == previous.expose() {
                *token = renewed.clone();
                *valid = true;
            }
        }
    }
}
impl TokenProvider for Provider {
    fn current(&self, advertiser: &str) -> Result<String, String> {
        self.values
            .lock()
            .unwrap()
            .get(advertiser)
            .filter(|(v, valid)| *valid && !v.expose().is_empty())
            .map(|(v, _)| v.expose().to_owned())
            .ok_or_else(|| "请先连接已授权的千川账户。".into())
    }
    fn invalidate(&self, advertiser: &str, observed: &str) {
        let mut values = self.values.lock().unwrap();
        if let Some((token, valid)) = values.get_mut(advertiser)
            && token.expose() == observed
        {
            *valid = false;
        }
    }
}

struct State {
    serial: u64,
    discovery: u64,
    phase: &'static str,
    message: String,
    last_error: Option<Value>,
    app: String,
    secret: Secret,
    nonce: Secret,
    token: Secret,
    advertiser: String,
    requested: String,
    accounts: MapRows,
    workspaces: Vec<Value>,
    blocked: Vec<String>,
    complete: bool,
    accounts_message: String,
    refreshing: bool,
    seeds: Vec<String>,
    record: Option<Grant>,
    revision: i64,
    loaded: bool,
    saved: bool,
    save_warning: String,
    replacing: bool,
    prior_invalid: bool,
    restoring_account: bool,
    force_renew: bool,
    renewal_hold: String,
    last_rotation: f64,
    deadline: f64,
    expires_at: i128,
    retry_at: f64,
    listener: Option<Listener>,
}
type MapRows = serde_json::Map<String, Value>;
impl Default for State {
    fn default() -> Self {
        Self {
            serial: 0,
            discovery: 0,
            phase: "idle",
            message: "可以在本机发起千川授权。".into(),
            last_error: None,
            app: String::new(),
            secret: Secret::new(String::new()),
            nonce: Secret::new(String::new()),
            token: Secret::new(String::new()),
            advertiser: String::new(),
            requested: String::new(),
            accounts: MapRows::new(),
            workspaces: Vec::new(),
            blocked: Vec::new(),
            complete: false,
            accounts_message: String::new(),
            refreshing: false,
            seeds: Vec::new(),
            record: None,
            revision: 0,
            loaded: false,
            saved: false,
            save_warning: String::new(),
            replacing: false,
            prior_invalid: false,
            restoring_account: false,
            force_renew: false,
            renewal_hold: String::new(),
            last_rotation: 0.,
            deadline: 0.,
            expires_at: 0,
            retry_at: 0.,
            listener: None,
        }
    }
}
pub struct Runtime {
    state: Mutex<State>,
    selection: Mutex<()>,
    store: GrantStore,
    transport: Arc<Transport>,
    service: Arc<dyn Service>,
    opener: Arc<dyn Opener>,
    clock: Arc<dyn Clock>,
    latest: Arc<LatestRead>,
    port: u16,
    timeout: f64,
    closed: AtomicBool,
    workers: Mutex<Vec<JoinHandle<()>>>,
}
impl std::fmt::Debug for Runtime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OAuthRuntime([REDACTED])")
    }
}
impl Runtime {
    pub fn new(
        store: GrantStore,
        transport: Arc<Transport>,
        service: Arc<dyn Service>,
        opener: Arc<dyn Opener>,
        latest: Arc<LatestRead>,
    ) -> Arc<Self> {
        Self::build(
            store,
            transport,
            service,
            opener,
            latest,
            Arc::new(SystemClock::default()),
            transport::CALLBACK_PORT,
            600.,
        )
    }
    #[cfg(any(test, feature = "test-doubles"))]
    #[allow(clippy::too_many_arguments)] // Explicit offline dependencies, never bridge supplied.
    pub fn testing(
        store: GrantStore,
        transport: Arc<Transport>,
        service: Arc<dyn Service>,
        opener: Arc<dyn Opener>,
        latest: Arc<LatestRead>,
        clock: Arc<dyn Clock>,
        port: u16,
        timeout: f64,
    ) -> Result<Arc<Self>, OAuthError> {
        if port == 0 || port == transport::CALLBACK_PORT || !timeout.is_finite() || timeout <= 0. {
            return Err(OAuthError::local("等待时间或回环端口无效。"));
        }
        Ok(Self::build(
            store,
            transport,
            service,
            opener,
            latest,
            clock,
            port,
            timeout.min(600.),
        ))
    }
    #[allow(clippy::too_many_arguments)] // Shared production/test construction; no optional ambient services.
    fn build(
        store: GrantStore,
        transport: Arc<Transport>,
        service: Arc<dyn Service>,
        opener: Arc<dyn Opener>,
        latest: Arc<LatestRead>,
        clock: Arc<dyn Clock>,
        port: u16,
        timeout: f64,
    ) -> Arc<Self> {
        let runtime = Arc::new(Self {
            state: Mutex::new(State::default()),
            selection: Mutex::new(()),
            store,
            transport,
            service,
            opener,
            clock,
            latest,
            port,
            timeout,
            closed: AtomicBool::new(false),
            workers: Mutex::new(Vec::new()),
        });
        let weak = Arc::downgrade(&runtime);
        runtime.spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(50));
                let Some(r) = weak.upgrade() else {
                    break;
                };
                if r.closed.load(Ordering::Acquire) {
                    break;
                }
                r.tick();
            }
        });
        runtime
    }
    pub(super) fn spawn(&self, job: impl FnOnce() + Send + 'static) {
        let h = std::thread::spawn(job);
        let mut workers = self.workers.lock().unwrap();
        workers.retain(|worker| !worker.is_finished());
        workers.push(h);
    }
    pub fn generation(&self) -> u64 {
        self.state.lock().unwrap().serial
    }
    pub fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}{}", self.port, transport::CALLBACK_PATH)
    }
    fn snapshot(&self, s: &State) -> Value {
        let manual = s.record.as_ref().is_some_and(|g| g.0["mode"] == "manual");
        let ready = matches!(s.phase, "connected" | "choose_account") && !s.refreshing;
        let record = s.record.as_ref().map(|g| &g.0).unwrap_or(&Value::Null);
        let private = [
            s.token.expose(),
            s.secret.expose(),
            record["secret"].as_str().unwrap_or(""),
            record["refresh_token"].as_str().unwrap_or(""),
        ];
        let clean = |row: &Value| {
            let mut row = row.clone();
            if let Some(name) = row["name"].as_str() {
                row["name"] = json!(super::scrub(name, &private));
            }
            row
        };
        json!({"phase":s.phase,"message":s.message,"redirect_uri":self.redirect_uri(),"last_error":s.last_error,
            "advertisers":s.accounts.values().map(clean).collect::<Vec<_>>(),"advertiser_id":s.advertiser,"expires_at":s.expires_at,
            "workspaces":s.workspaces.iter().map(clean).collect::<Vec<_>>(),"accounts_complete":s.complete,"accounts_message":super::scrub(&s.accounts_message,&private),
            "saved":s.saved,"save_warning":s.save_warning,"persistent":true,"refreshing":s.refreshing,
            "can_refresh":ready&&!s.token.expose().is_empty()&&!manual,"can_switch":ready&&!manual,
            "token_expires_at":if s.token.expose().is_empty(){0}else{s.record.as_ref().map(|g|number(&g.0["expires"]) as i128).unwrap_or(0)}})
    }
    fn clear(&self, s: &mut State, phase: &'static str, message: &str, release: bool) {
        if release && !s.advertiser.is_empty() && !s.token.expose().is_empty() {
            self.latest.invalidate_account();
            self.service.disconnect_if_token(&s.token);
        }
        let (saved, revision, loaded, warning) =
            (s.saved, s.revision, s.loaded, s.save_warning.clone());
        let serial = s.serial + 1;
        let discovery = s.discovery + 1;
        *s = State {
            serial,
            discovery,
            phase,
            message: message.into(),
            saved,
            revision,
            loaded,
            save_warning: warning,
            ..State::default()
        };
    }
    fn remember(&self, s: &mut State, grant: Option<Grant>) {
        match self.store.update(s.revision, grant.clone()) {
            Ok((revision, _)) => {
                s.revision = revision;
                s.saved = grant.is_some();
                s.save_warning.clear();
            }
            Err(StoreError::Conflict) => {
                s.save_warning = "另一窗口已更新本机授权。下次打开将使用该窗口保存的连接。".into()
            }
            Err(_) => {
                s.save_warning = "Windows 未能保存这次连接。请检查当前用户的数据目录后重试。".into()
            }
        }
        s.record = grant;
    }
    fn arm(&self, s: &mut State) {
        s.deadline = 0.;
        s.expires_at = 0;
        s.retry_at = 0.;
        let expires = s
            .record
            .as_ref()
            .map(|g| number(&g.0["expires"]))
            .unwrap_or(0.);
        if expires != 0. {
            let delay = (expires - self.clock.now()).max(0.05);
            s.deadline = self.clock.monotonic() + delay;
            s.expires_at = (self.clock.now() + delay) as i128;
        }
    }
    fn retry(&self, s: &mut State, message: &str) {
        s.phase = "restore_retry";
        s.message = message.into();
        s.deadline = 0.;
        s.retry_at = self.clock.monotonic() + 60.;
    }
    fn expire(&self, s: &mut State) {
        self.remember(s, None);
        self.clear(s, "expired", "平台授权已失效，请重新授权后继续。", true);
    }
    fn end_attempt(
        self: &Arc<Self>,
        s: &mut State,
        phase: &'static str,
        message: &str,
        detail: Option<Value>,
    ) {
        if !s.replacing {
            self.clear(s, phase, message, true);
        } else {
            s.serial += 1;
            s.listener = None;
            s.app.clear();
            s.secret = Secret::new(String::new());
            s.nonce = Secret::new(String::new());
            s.requested.clear();
            s.deadline = 0.;
            s.expires_at = 0;
            s.replacing = false;
            let expired = s.record.as_ref().is_some_and(|g| {
                number(&g.0["expires"]) != 0. && number(&g.0["expires"]) <= self.clock.now()
            });
            if s.prior_invalid || expired {
                let forced = s.prior_invalid;
                s.prior_invalid = false;
                self.begin_restore(s, forced);
            } else {
                s.phase = if s.advertiser.is_empty() {
                    "choose_account"
                } else {
                    "connected"
                };
                s.message = format!("{message} 已保留上次的授权连接。");
                self.arm(s);
            }
        }
        s.last_error = detail;
    }
    fn load(self: &Arc<Self>) {
        let mut s = self.state.lock().unwrap();
        if s.loaded {
            return;
        }
        s.loaded = true;
        match self.store.load() {
            Ok((rev, grant)) => {
                s.revision = rev;
                s.saved = grant.is_some();
                s.record = grant;
                if s.record.is_some() {
                    self.begin_restore(&mut s, false);
                }
            }
            Err(e) => {
                if let StoreError::Unreadable { revision } = e {
                    s.revision = revision;
                    s.saved = true;
                }
                self.retry(
                    &mut s,
                    "暂时无法读取本机加密授权。请使用原 Windows 用户，或检查数据目录后重试。",
                );
            }
        }
    }
    pub fn dispatch(self: &Arc<Self>, action: &str, p: &Value) -> Result<Value, OAuthError> {
        if matches!(action, "select" | "forget") {
            self.latest.invalidate_account();
        }
        match action {
            "start" => return self.start(p),
            "select" => return self.select(&p["advertiser_id"], p.get("expected_advertiser_id")),
            "refresh" => return self.refresh(),
            _ => {}
        }
        if matches!(action, "status" | "resume" | "forget") {
            self.load();
        }
        if matches!(action, "status" | "stop_refresh") {
            self.tick();
        }
        let mut s = self.state.lock().unwrap();
        match action {
            "status" => {}
            "resume" => {
                if s.phase == "restore_retry"
                    || (s.saved && matches!(s.phase, "cancelled" | "idle" | "error" | "expired"))
                {
                    self.begin_restore(&mut s, false);
                }
            }
            "forget" => {
                match self.store.update(s.revision, None) {
                    Ok((rev, _)) => s.revision = rev,
                    Err(StoreError::Conflict) => {
                        return Err(OAuthError::local(
                            "另一窗口已更新授权。请重新打开账户设置再移除。",
                        ));
                    }
                    Err(_) => {
                        return Err(OAuthError::local(
                            "暂未能移除本机授权。请检查数据目录后重试。",
                        ));
                    }
                };
                s.saved = false;
                s.save_warning.clear();
                self.clear(&mut s, "idle", "已移除这台电脑保存的千川 API 授权。", true);
            }
            "cancel" => {
                if s.replacing {
                    self.end_attempt(&mut s, "cancelled", "已取消这次更换授权。", None);
                } else if matches!(
                    s.phase,
                    "waiting" | "exchanging" | "choose_account" | "connected"
                ) {
                    if s.record.is_some() {
                        self.remember(&mut s, None);
                    }
                    self.clear(&mut s, "cancelled", "本次授权已取消。", true);
                }
            }
            "stop_refresh" => {
                if s.refreshing {
                    s.discovery += 1;
                    s.refreshing = false;
                    s.complete = false;
                    s.requested.clear();
                    s.phase = if s.advertiser.is_empty() {
                        "choose_account"
                    } else {
                        "connected"
                    };
                    s.accounts_message = "已停止本轮读取，尚未核对全部投放账户。".into();
                    s.message = if s.advertiser.is_empty() {
                        "已保留本次授权，可刷新列表或填写投放账户 ID 核验。"
                    } else {
                        "已保留当前投放账户。"
                    }
                    .into();
                }
            }
            _ => return Err(OAuthError::local("不支持的本机授权操作。")),
        }
        Ok(self.snapshot(&s))
    }
    fn start(self: &Arc<Self>, p: &Value) -> Result<Value, OAuthError> {
        let app = super::id(&p["app_id"], "App ID")?;
        let secret = p["app_secret"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.chars().count() <= 4096)
            .ok_or_else(|| OAuthError::local("请填写应用的 App Secret。"))?;
        let advertiser = if !super::truthy(&p["advertiser_id"]) {
            String::new()
        } else {
            super::id(&p["advertiser_id"], "广告账户 ID")?
        };
        let nonce = format!(
            "{}{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let url = transport::authorize_url(
            p.get("authorization_url"),
            &app,
            &nonce,
            &self.redirect_uri(),
        )?;
        self.load();
        self.tick();
        let mut s = self.state.lock().unwrap();
        if matches!(s.phase, "waiting" | "exchanging") {
            return Err(OAuthError::local(
                "本次授权正在进行，若要重新开始请先取消。",
            ));
        }
        self.transport.check_authorization_transport()?;
        if s.record.is_some()
            && !s.token.expose().is_empty()
            && matches!(s.phase, "connected" | "choose_account")
        {
            s.serial += 1;
            s.discovery += 1;
            s.replacing = true;
            s.refreshing = false;
            s.last_error = None;
        } else {
            self.clear(&mut s, "idle", "", true);
        }
        let serial = s.serial;
        match Listener::bind(Arc::downgrade(self), self.port, serial) {
            Ok(listener) => s.listener = Some(listener),
            Err(_) => {
                self.end_attempt(
                    &mut s,
                    "error",
                    "本机回调端口 17645 无法监听，请检查端口占用后重试。",
                    None,
                );
                return Ok(self.snapshot(&s));
            }
        }
        s.app = app;
        s.secret = Secret::new(secret.into());
        s.nonce = Secret::new(nonce);
        s.requested = advertiser;
        s.phase = "waiting";
        s.message = "请在系统浏览器完成巨量官方授权，然后返回工具箱。".into();
        s.deadline = self.clock.monotonic() + self.timeout;
        s.expires_at = (self.clock.now() + self.timeout) as i128;
        drop(s);
        let opened = self.opener.open(&url);
        let mut s = self.state.lock().unwrap();
        if !opened && s.serial == serial && s.phase == "waiting" {
            self.end_attempt(
                &mut s,
                "error",
                "无法打开系统浏览器，请设置默认浏览器后再次发起授权。",
                None,
            );
        }
        Ok(self.snapshot(&s))
    }
    pub(super) fn accept(
        self: &Arc<Self>,
        serial: u64,
        fields: BTreeMap<String, String>,
    ) -> (u16, &'static str) {
        self.tick();
        let mut s = self.state.lock().unwrap();
        let nonce = fields.get("state").map(String::as_str).unwrap_or("");
        let a = s.nonce.expose().as_bytes();
        let b = nonce.as_bytes();
        let equal = a.len() == b.len() && a.iter().zip(b).fold(0, |acc, (a, b)| acc | (a ^ b)) == 0;
        if serial != s.serial || s.phase != "waiting" || !nonce.is_ascii() || !equal {
            return (400, "本次请求未通过校验，请返回工具箱。");
        }
        if let Some(error) = fields
            .get("error")
            .filter(|_| !fields.contains_key("auth_code"))
        {
            let denied = error == "access_denied";
            let message = if denied {
                "官方授权页返回未同意授权。"
            } else {
                "官方授权页未返回授权码。"
            };
            let detail = json!({"stage":"callback","category":if denied{"access_denied"}else{"callback_error"},"platform_code":null,"http_status":null,"request_id":"","message":message,"action":"从工具箱重新打开官方授权页，核对并确认此应用。"});
            self.end_attempt(&mut s, "cancelled", message, Some(detail));
            return (200, "本次授权未完成，可以返回工具箱。");
        }
        let code = fields.get("auth_code").map(String::as_str).unwrap_or("");
        if fields.contains_key("error")
            || code.is_empty()
            || code.chars().count() > 4096
            || code.chars().any(|c| c < '!' || c == '\u{7f}')
        {
            return (400, "回调参数无效，请返回工具箱。");
        }
        s.phase = "exchanging";
        s.message = "已收到本次授权，正在向巨量开放平台核验。".into();
        s.listener = None;
        let (app, secret, code) = (
            std::mem::take(&mut s.app),
            s.secret.clone(),
            Secret::new(code.into()),
        );
        s.secret = Secret::new(String::new());
        s.nonce = Secret::new(String::new());
        let weak = Arc::downgrade(self);
        self.spawn(move || {
            if let Some(r) = weak.upgrade() {
                r.complete(serial, app, secret, code);
            }
        });
        (
            200,
            "工具箱已收到官方回调。请返回 AIXKOM 电商工具箱查看连接结果并选择投放户。",
        )
    }
    fn complete(self: &Arc<Self>, serial: u64, app: String, secret: Secret, code: Secret) {
        let result = self
            .transport
            .exchange(&app, &secret, &code)
            .and_then(|d| make_grant(d, &app, &secret, None, self.clock.now()));
        self.tick();
        let mut s = self.state.lock().unwrap();
        if s.serial != serial || s.phase != "exchanging" {
            return;
        }
        let mut grant = match result {
            Ok(g) => g,
            Err(e) => {
                self.end_attempt(&mut s, "error", &e.message, e.detail);
                return;
            }
        };
        if s.replacing {
            self.latest.invalidate_account();
            self.service.disconnect_if_token(&s.token);
            s.replacing = false;
            s.prior_invalid = false;
            s.advertiser.clear();
            s.accounts.clear();
            s.blocked.clear();
            s.workspaces.clear();
            s.accounts_message.clear();
            s.complete = false;
        }
        s.token = Secret::new(grant.0["token"].as_str().unwrap().into());
        s.seeds = string_list(&grant.0["seeds"]);
        grant.0["advertiser_id"] = json!(s.requested);
        self.remember(&mut s, Some(grant));
        self.arm(&mut s);
        s.refreshing = true;
        s.discovery += 1;
        s.message = "授权回调已通过，正在读取授权工作台及下属千川投放账户。".into();
        let discovery = s.discovery;
        drop(s);
        self.read_accounts(serial, discovery, true);
    }
    fn active(&self, serial: u64, discovery: u64) -> bool {
        let s = self.state.lock().unwrap();
        s.serial == serial
            && s.discovery == discovery
            && !s.token.expose().is_empty()
            && !self.closed.load(Ordering::Acquire)
    }
    fn read_accounts(self: &Arc<Self>, serial: u64, discovery: u64, initial: bool) {
        let (token, seeds) = {
            let s = self.state.lock().unwrap();
            (s.token.clone(), s.seeds.clone())
        };
        let result = accounts::discover(&self.transport, &token, &seeds, &|| {
            self.active(serial, discovery)
        });
        if !self.active(serial, discovery) {
            return;
        }
        let result = match result {
            Ok(v) => v,
            Err(e) if e.token_invalid() => {
                self.invalid_access(&token);
                return;
            }
            Err(_) => {
                json!({"advertisers":[],"blocked_ids":[],"workspaces":[],"complete":false,"message":"未能读取官方授权账户清单，请刷新或填写投放账户 ID 核验。"})
            }
        };
        let mut s = self.state.lock().unwrap();
        if s.serial != serial || s.discovery != discovery {
            return;
        }
        s.refreshing = false;
        let complete = result["complete"] == true;
        let mut blocked = string_list(&result["blocked_ids"]);
        let mut accounts = result["advertisers"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["id"].as_str().map(|id| (id.to_owned(), v.clone())))
            .collect::<MapRows>();
        if !complete {
            for b in &s.blocked {
                if !blocked.contains(b) {
                    blocked.push(b.clone());
                }
            }
            if !s.advertiser.is_empty()
                && !blocked.contains(&s.advertiser)
                && !accounts.contains_key(&s.advertiser)
                && let Some(row) = s.accounts.get(&s.advertiser)
            {
                accounts.insert(s.advertiser.clone(), row.clone());
            }
        }
        accounts.retain(|id, _| !blocked.contains(id));
        s.blocked = blocked;
        s.accounts = accounts;
        s.workspaces = result["workspaces"].as_array().unwrap().clone();
        s.complete = complete;
        s.accounts_message = result["message"].as_str().unwrap_or("").into();
        if !s.advertiser.is_empty()
            && (s.blocked.contains(&s.advertiser)
                || (complete && !s.accounts.contains_key(&s.advertiser)))
        {
            self.latest.invalidate_account();
            self.service.disconnect_if_token(&s.token);
            s.advertiser.clear();
            if let Some(mut g) = s.record.clone() {
                g.0["advertiser_id"] = json!("");
                g.0["needs_selection"] = json!(true);
                self.remember(&mut s, Some(g));
            }
        }
        s.phase = if s.advertiser.is_empty() {
            "choose_account"
        } else {
            "connected"
        };
        if !initial {
            s.message = if complete {
                "已刷新本次授权的千川投放户。"
            } else {
                "官方账户列表未读全，可刷新或输入投放账户 ID 核验。"
            }
            .into();
            return;
        }
        let requested = std::mem::take(&mut s.requested);
        let selected = if !requested.is_empty() {
            if s.blocked.contains(&requested) || (complete && !s.accounts.contains_key(&requested))
            {
                s.restoring_account = false;
                if let Some(mut g) = s.record.clone() {
                    g.0["advertiser_id"] = json!("");
                    g.0["needs_selection"] = json!(true);
                    self.remember(&mut s, Some(g));
                }
                s.message = "上次指定的投放户不在当前授权清单中，请选择工作台下的投放账户。".into();
                None
            } else {
                Some(requested)
            }
        } else if s.accounts.len() == 1
            && complete
            && !s
                .record
                .as_ref()
                .is_some_and(|g| g.0["needs_selection"] == true)
        {
            s.accounts.keys().next().cloned()
        } else {
            s.message = if !s.accounts.is_empty() {
                "请选择本次授权的千川投放账户。"
            } else if complete {
                "已读完授权清单，未发现千川投放账户。"
            } else {
                "授权清单未读全，请刷新或填写广告账户 ID 以核验访问权限。"
            }
            .into();
            None
        };
        drop(s);
        if let Some(id) = selected {
            self.connect_account(&id);
        }
    }
    fn connect_account(self: &Arc<Self>, id: &str) {
        let (serial, token, verify) = {
            let s = self.state.lock().unwrap();
            (
                s.serial,
                s.token.clone(),
                s.accounts
                    .get(id)
                    .is_none_or(|v| matches!(v["source"].as_str(), Some("direct" | "verified"))),
            )
        };
        let result = self.service.prepare(
            token.clone(),
            &json!({"advertiser_id":id,"verify_account_access":verify}),
        );
        let mut s = self.state.lock().unwrap();
        if s.serial != serial || s.token.expose() != token.expose() {
            return;
        }
        match result {
            Ok(prepared) => {
                (prepared.commit)();
                s.advertiser = id.into();
                s.accounts.entry(id).or_insert_with(
                    || json!({"id":id,"name":"","workspace_ids":[],"source":"verified"}),
                );
                s.phase = "connected";
                s.message = if s.restoring_account {
                    "已恢复上次使用的千川投放户。"
                } else {
                    "千川投放账户已核验并连接。"
                }
                .into();
                s.restoring_account = false;
                if let Some(mut g) = s.record.clone()
                    && g.0["advertiser_id"] != id
                {
                    g.0["advertiser_id"] = json!(id);
                    g.0["needs_selection"] = json!(false);
                    self.remember(&mut s, Some(g));
                }
            }
            Err(e) => {
                if matches!(e.business_code, Some(40102 | 40104)) {
                    drop(s);
                    self.invalid_access(&token);
                    return;
                }
                if s.restoring_account {
                    self.retry(
                        &mut s,
                        "上次投放户暂未连接成功。工具箱会自动重试，请检查网络和该账户的权限。",
                    );
                    return;
                }
                s.message = if e.category != "platform" {
                    let (m, a) = crate::errors::api_text(e.category);
                    format!("{m}{a}")
                } else {
                    "未核验到所选账户的千川读取权限，请检查网络、授权范围与账户 ID。".into()
                };
                if !s.advertiser.is_empty() {
                    let old = s.advertiser.clone();
                    s.message.push_str(&format!("当前连接仍为 {old}。"));
                }
            }
        }
    }
    fn select(
        self: &Arc<Self>,
        value: &Value,
        expected: Option<&Value>,
    ) -> Result<Value, OAuthError> {
        let _selection = self.selection.lock().unwrap();
        let advertiser = super::id(value, "广告账户 ID")?;
        self.tick();
        let s = self.state.lock().unwrap();
        if !matches!(s.phase, "choose_account" | "connected") || s.token.expose().is_empty() {
            return Err(OAuthError::local(
                "当前没有可用于切换账户的授权，请重新发起授权。",
            ));
        }
        if s.refreshing {
            return Err(OAuthError::local("正在刷新工作台授权账户，请稍后选择。"));
        }
        if let Some(e) = expected {
            let e = e
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| e.to_string());
            if e != s.advertiser {
                return Err(OAuthError::local("当前投放账户已改变，请刷新后重新选择。"));
            }
        }
        if s.blocked.contains(&advertiser) {
            return Err(OAuthError::local(
                "此 ID 为管理账户、其他业务账户或已失效授权，请选择其下的千川投放账户。",
            ));
        }
        if s.complete && !s.accounts.contains_key(&advertiser) {
            return Err(OAuthError::local(
                "请选择本次官方返回的已授权千川投放账户。",
            ));
        }
        drop(s);
        self.connect_account(&advertiser);
        Ok(self.snapshot(&self.state.lock().unwrap()))
    }
    fn refresh(self: &Arc<Self>) -> Result<Value, OAuthError> {
        self.tick();
        let mut s = self.state.lock().unwrap();
        if s.refreshing {
            return Ok(self.snapshot(&s));
        }
        if !matches!(s.phase, "choose_account" | "connected") || s.token.expose().is_empty() {
            return Err(OAuthError::local(
                "请先完成本次浏览器授权，再刷新投放账户。",
            ));
        }
        s.refreshing = true;
        s.discovery += 1;
        s.message = "正在刷新已授权工作台及其投放账户。".into();
        let (serial, discovery) = (s.serial, s.discovery);
        let weak = Arc::downgrade(self);
        self.spawn(move || {
            if let Some(r) = weak.upgrade() {
                r.read_accounts(serial, discovery, false);
            }
        });
        Ok(self.snapshot(&s))
    }
    pub fn service_ready(self: &Arc<Self>, action: &str) -> Result<(), OAuthError> {
        self.load();
        self.tick();
        let s = self.state.lock().unwrap();
        if matches!(s.phase, "restoring" | "restore_retry")
            && !matches!(
                action,
                "status" | "save_palette" | "manual_roi_record" | "manual_roi_status"
            )
        {
            Err(OAuthError::local(&s.message))
        } else {
            Ok(())
        }
    }
    pub fn connect_manual(self: &Arc<Self>, p: &Value) -> Result<Value, OAuthError> {
        let _selection = self.selection.lock().unwrap();
        self.latest.invalidate_account();
        self.load();
        let serial = self.state.lock().unwrap().serial;
        let token = Secret::new(p["token"].as_str().unwrap_or("").trim().into());
        let prepared = self
            .service
            .prepare(token.clone(), p)
            .map_err(|e| OAuthError::local(&e.message))?;
        let mut s = self.state.lock().unwrap();
        if s.serial != serial {
            return Err(OAuthError::local("当前投放账户已改变，请刷新后重新选择。"));
        }
        (prepared.commit)();
        self.clear(&mut s, "idle", "已改用手动令牌连接。", false);
        s.token = token;
        s.advertiser = prepared.data["advertiser_id"].as_str().unwrap_or("").into();
        let mut options = json!({"compare_ids":prepared.data["compare_ids"]});
        if let Some(creds) = p.get("shop_credentials").filter(|v| super::truthy(v)) {
            options["shop_credentials"] = json!({"app_key":creds["app_key"],"app_secret":creds["app_secret"],"token":creds["token"]});
        }
        let g = Grant(
            json!({"mode":"manual","grant_id":uuid::Uuid::new_v4().simple().to_string(),"token":s.token.expose(),"advertiser_id":s.advertiser,"options":options}),
        );
        self.remember(&mut s, Some(g));
        s.phase = "connected";
        s.message = "千川投放账户已核验并连接。".into();
        Ok(prepared.data)
    }
    pub fn invalid_access(self: &Arc<Self>, observed: &Secret) {
        self.invalidate_observed(observed, None);
    }
    pub fn handle_api_error(
        self: &Arc<Self>,
        observed: &Secret,
        generation: u64,
    ) -> Option<String> {
        self.invalidate_observed(observed, Some(generation))
    }
    fn invalidate_observed(
        self: &Arc<Self>,
        observed: &Secret,
        generation: Option<u64>,
    ) -> Option<String> {
        let mut s = self.state.lock().unwrap();
        if s.token.expose() != observed.expose() || generation.is_some_and(|g| g != s.serial) {
            return None;
        }
        if s.replacing {
            s.prior_invalid = true;
            return Some("上次连接的访问凭证已失效，新的官方授权仍在进行。".into());
        }
        if s.record
            .as_ref()
            .is_some_and(|g| g.0["refresh_token"].as_str().is_some_and(|v| !v.is_empty()))
        {
            if s.last_rotation != 0. && self.clock.monotonic() - s.last_rotation < 30. {
                s.refreshing = false;
                s.force_renew = true;
                self.retry(
                    &mut s,
                    "平台暂未接受刚续期的访问凭证。工具箱会稍后自动重试。",
                );
            } else {
                s.phase = "restore_retry";
                self.begin_restore(&mut s, true);
            }
        } else {
            self.expire(&mut s);
        }
        Some(s.message.clone())
    }
    fn begin_restore(self: &Arc<Self>, s: &mut State, forced: bool) {
        if s.phase == "restoring" {
            return;
        }
        self.service.suspend(&s.token);
        s.serial += 1;
        s.deadline = 0.;
        s.retry_at = 0.;
        s.refreshing = false;
        s.phase = "restoring";
        s.message = "正在后台连接上次使用的千川投放户。".into();
        s.force_renew |= forced;
        let (serial, revision, grant, forced) =
            (s.serial, s.revision, s.record.clone(), s.force_renew);
        let weak = Arc::downgrade(self);
        self.spawn(move || {
            if let Some(r) = weak.upgrade() {
                r.restore(serial, revision, grant, forced);
            }
        });
    }
    fn restore(
        self: &Arc<Self>,
        serial: u64,
        revision: i64,
        record: Option<Grant>,
        mut forced: bool,
    ) {
        let mut rotated = false;
        let mut renewal_error = None;
        let result = (|| -> Result<_, RestoreError> {
            let (mut rev, mut grant) = self.store.load()?;
            if rev != revision || record.is_none() {
                forced = forced
                    && grant
                        .as_ref()
                        .zip(record.as_ref())
                        .is_some_and(|(a, b)| a.0["token"] == b.0["token"]);
            }
            if let Some(g) = grant.as_ref() {
                let now = self.clock.now();
                let expires = number(&g.0["expires"]);
                let expired = expires != 0. && expires <= now;
                let due = number(&g.0["renew_at"]) != 0. && number(&g.0["renew_at"]) <= now;
                let can = g.0["refresh_token"].as_str().is_some_and(|v| !v.is_empty())
                    && (number(&g.0["refresh_expires"]) == 0.
                        || number(&g.0["refresh_expires"]) > now);
                if (forced || expired) && !can {
                    let mut e = OAuthError::local("已保存的访问凭证到期，平台需要重新授权。");
                    e.expired = true;
                    return Err(RestoreError::OAuth(e));
                }
                if can && (forced || expired || due) {
                    let rotation = self.store.rotate(rev, |old| {
                        let old =
                            old.ok_or_else(|| OAuthError::local("已保存的授权记录不存在。"))?;
                        let data = self.transport.renew(
                            old.0["app_id"].as_str().unwrap_or(""),
                            &Secret::new(old.0["secret"].as_str().unwrap_or("").into()),
                            &Secret::new(old.0["refresh_token"].as_str().unwrap_or("").into()),
                        );
                        match data {
                            Err(e) if e.expired && !forced && !expired => {
                                let mut old = old;
                                for key in ["refresh_token", "secret"] {
                                    old.0[key] = json!("");
                                }
                                for key in ["refresh_expires", "renew_at"] {
                                    old.0[key] = json!(0);
                                }
                                Ok(Some(old))
                            }
                            result => result
                                .and_then(|data| {
                                    make_grant(
                                        data,
                                        old.0["app_id"].as_str().unwrap_or(""),
                                        &Secret::new(old.0["secret"].as_str().unwrap_or("").into()),
                                        Some(&old),
                                        self.clock.now(),
                                    )
                                })
                                .map(Some),
                        }
                    });
                    match rotation {
                        Ok((v, g)) => {
                            rev = v;
                            grant = g;
                            rotated = true;
                        }
                        Err(RotationError::Store(e)) => return Err(e.into()),
                        Err(RotationError::Transform(e)) => {
                            if e.expired
                                || e.detail.is_none()
                                || e.detail.as_ref().is_some_and(|d| {
                                    matches!(d["category"].as_str(), Some("rate_limit" | "service"))
                                })
                                || forced
                                || expired
                            {
                                return Err(RestoreError::OAuth(e));
                            }
                            renewal_error = Some(e);
                        }
                    }
                }
            }
            Ok((rev, grant))
        })();
        let mut s = self.state.lock().unwrap();
        if s.serial != serial {
            return;
        }
        let (revision, record) = match result {
            Ok(v) => v,
            Err(RestoreError::Store(StoreError::Conflict)) => {
                s.phase = "restore_retry";
                self.begin_restore(&mut s, false);
                return;
            }
            Err(RestoreError::OAuth(e)) => {
                if e.expired {
                    self.expire(&mut s);
                } else if e.detail.as_ref().is_some_and(|d| {
                    !matches!(d["category"].as_str(), Some("rate_limit" | "service"))
                }) {
                    self.clear(&mut s, "error", &e.message, true);
                    s.record = record;
                    s.saved = s.record.is_some();
                    s.force_renew = forced;
                } else {
                    self.retry(&mut s, &e.message);
                }
                s.last_error = e.detail;
                return;
            }
            Err(_) => {
                self.retry(&mut s,"暂时无法连接巨量开放平台或读取本机授权。工具箱会自动重试，也可以点「立即重试」。");
                return;
            }
        };
        s.revision = revision;
        s.saved = record.is_some();
        s.force_renew = false;
        let Some(record) = record else {
            self.clear(&mut s, "idle", "可以在本机发起千川授权。", true);
            return;
        };
        let previous = s.token.clone();
        let prior = s.advertiser.clone();
        let same = s
            .record
            .as_ref()
            .is_some_and(|g| g.0["grant_id"] == record.0["grant_id"]);
        let token = Secret::new(record.0["token"].as_str().unwrap().into());
        let requested = record.0["advertiser_id"].as_str().unwrap_or("").to_owned();
        s.record = Some(record.clone());
        s.token = token.clone();
        s.renewal_hold = if renewal_error.is_some() {
            record.0["grant_id"].as_str().unwrap_or("").into()
        } else {
            String::new()
        };
        if rotated || renewal_error.is_some() {
            s.last_error = renewal_error.as_ref().and_then(|e| e.detail.clone());
        }
        if rotated {
            s.last_rotation = self.clock.monotonic();
        }
        s.seeds = string_list(&record.0["seeds"]);
        self.arm(&mut s);
        if same
            && !previous.expose().is_empty()
            && prior == requested
            && !requested.is_empty()
            && self.service.replace_token(&previous, &token)
        {
            s.phase = "connected";
            s.message = renewal_error
                .map(|e| e.message)
                .unwrap_or_else(|| "已恢复当前投放户的连接。".into());
            return;
        }
        if !previous.expose().is_empty() && !prior.is_empty() {
            self.latest.invalidate_account();
            self.service.disconnect_if_token(&previous);
        }
        s.advertiser.clear();
        if record.0["mode"] == "manual" {
            let mut p = record.0["options"].clone();
            if !p.is_object() {
                p = json!({});
            }
            p["advertiser_id"] = json!(requested);
            drop(s);
            let prepared = self.service.prepare(token.clone(), &p);
            let mut s = self.state.lock().unwrap();
            if s.serial != serial {
                return;
            }
            match prepared {
                Ok(p) => {
                    self.latest.invalidate_account();
                    (p.commit)();
                    s.advertiser = requested;
                    s.phase = "connected";
                    s.message = "已恢复上次使用的千川投放户。".into();
                }
                Err(e) => {
                    if matches!(e.business_code, Some(40102 | 40104)) {
                        self.expire(&mut s);
                    } else {
                        self.retry(&mut s, "暂时无法核验已保存的投放户。工具箱会自动重试。");
                    }
                }
            }
            return;
        }
        s.requested = requested.clone();
        s.restoring_account = !requested.is_empty();
        s.accounts.clear();
        s.workspaces.clear();
        s.blocked.clear();
        s.refreshing = true;
        s.discovery += 1;
        let discovery = s.discovery;
        drop(s);
        self.read_accounts(serial, discovery, true);
    }
    pub fn tick(self: &Arc<Self>) {
        let mut s = self.state.lock().unwrap();
        let now = self.clock.monotonic();
        if s.retry_at != 0. && now >= s.retry_at && s.phase == "restore_retry" {
            self.begin_restore(&mut s, false);
            return;
        }
        let renew = s.record.as_ref().is_some_and(|g| {
            !s.replacing
                && g.0["grant_id"] != s.renewal_hold
                && number(&g.0["renew_at"]) != 0.
                && number(&g.0["renew_at"]) <= self.clock.now()
                && (number(&g.0["refresh_expires"]) == 0.
                    || number(&g.0["refresh_expires"]) > self.clock.now())
        });
        if renew && s.deadline != 0. {
            self.begin_restore(&mut s, false);
            return;
        }
        if s.deadline != 0. && now >= s.deadline {
            if s.replacing
                || (s.token.expose().is_empty() && matches!(s.phase, "waiting" | "exchanging"))
            {
                self.end_attempt(&mut s, "expired", "本次授权已超时，请重新发起。", None);
            } else if s.record.is_some() {
                let token = s.token.clone();
                drop(s);
                self.invalid_access(&token);
            } else {
                self.clear(&mut s, "expired", "本次授权已超时，请重新发起。", true);
            }
        }
    }
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        {
            let mut s = self.state.lock().unwrap();
            s.loaded = true;
            self.clear(&mut s, "idle", "授权会话已关闭。", true);
        }
        loop {
            let handles = std::mem::take(&mut *self.workers.lock().unwrap());
            if handles.is_empty() {
                break;
            }
            for h in handles {
                let _ = h.join();
            }
        }
    }
}
enum RestoreError {
    Store(StoreError),
    OAuth(OAuthError),
}
impl From<StoreError> for RestoreError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}
fn number(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.)
}
fn string_list(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}
fn duration(v: &Value) -> Result<f64, OAuthError> {
    if v.is_null() {
        return Ok(0.);
    }
    let n = if let Some(s) = v.as_str() {
        if s.trim().len() > 19
            || s.trim().is_empty()
            || !s.trim().bytes().all(|c| c.is_ascii_digit())
        {
            None
        } else {
            s.trim().parse::<i64>().ok().map(|v| v as f64)
        }
    } else if v.as_u64().is_some_and(|v| v > i64::MAX as u64) {
        None
    } else {
        v.as_f64()
    };
    let integral = v.is_string() || v.is_i64();
    n.filter(|v| v.is_finite() && *v > 0. && (integral || *v < 9223372036854775808.))
        .ok_or_else(|| {
            OAuthError::local("已收到回调，但平台返回的授权有效期无效。请重新发起官方授权。")
        })
}
fn make_grant(
    data: TokenData,
    app: &str,
    secret: &Secret,
    previous: Option<&Grant>,
    now: f64,
) -> Result<Grant, OAuthError> {
    let d = data.0;
    let token = d["access_token"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            OAuthError::local("已收到回调，但平台未返回访问凭证。请在工具箱重新发起官方授权。")
        })?;
    let p = previous.map(|g| &g.0).unwrap_or(&Value::Null);
    let lifetime = duration(&d["expires_in"])?;
    let refresh = d
        .get("refresh_token")
        .filter(|v| super::truthy(v))
        .unwrap_or(&p["refresh_token"]);
    let refresh = if refresh.is_null() {
        ""
    } else {
        refresh
            .as_str()
            .ok_or_else(|| OAuthError::local("平台返回的续期凭证格式无效。"))?
    };
    let refresh_lifetime = if refresh.is_empty() {
        0.
    } else {
        duration(&d["refresh_token_expires_in"])?
    };
    let expires = if lifetime != 0. { now + lifetime } else { 0. };
    let seeds = if let Some(ids) = d["advertiser_ids"].as_array() {
        let mut seeds = Vec::new();
        for v in ids {
            let id = v
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| v.to_string());
            if !id.is_empty()
                && id.len() <= 19
                && !id.starts_with('0')
                && id.bytes().all(|b| b.is_ascii_digit())
                && !seeds.contains(&id)
            {
                seeds.push(id);
            }
        }
        json!(seeds)
    } else {
        p.get("seeds").cloned().unwrap_or_else(|| json!([]))
    };
    Ok(Grant(
        json!({"mode":"oauth","grant_id":p["grant_id"].as_str().map(str::to_owned).unwrap_or_else(||uuid::Uuid::new_v4().simple().to_string()),"app_id":app,"secret":if refresh.is_empty(){""}else{secret.expose()},"token":token,"seeds":seeds,
        "advertiser_id":p["advertiser_id"].as_str().unwrap_or(""),"needs_selection":p["needs_selection"].as_bool().unwrap_or(false),"expires":expires,"refresh_token":refresh,"renew_at":if lifetime!=0.&&!refresh.is_empty(){expires-300f64.min(lifetime/10.)}else{0.},
        "refresh_expires":if refresh_lifetime!=0.{now+refresh_lifetime}else if p["refresh_token"]==refresh{number(&p["refresh_expires"])}else{0.}}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        sync::atomic::AtomicU64,
    };
    #[derive(Default)]
    struct FakeService {
        connection: Arc<Mutex<Option<(Secret, String)>>>,
    }
    impl Service for FakeService {
        fn prepare(&self, token: Secret, p: &Value) -> Result<PreparedConnection, Error> {
            let id = p["advertiser_id"].as_str().unwrap_or("").to_owned();
            let slot = self.connection.clone();
            let data = json!({"advertiser_id":id,"compare_ids":[],"template":null,"shop_catalog_enabled":false});
            Ok(PreparedConnection {
                data,
                commit: Box::new(move || *slot.lock().unwrap() = Some((token, id))),
            })
        }
        fn disconnect_if_token(&self, token: &Secret) {
            let mut c = self.connection.lock().unwrap();
            if c.as_ref().is_some_and(|(t, _)| t.matches(token)) {
                *c = None;
            }
        }
        fn replace_token(&self, old: &Secret, new: &Secret) -> bool {
            let mut c = self.connection.lock().unwrap();
            if let Some((t, _)) = c.as_mut().filter(|(t, _)| t.matches(old)) {
                *t = new.clone();
                true
            } else {
                false
            }
        }
    }
    #[derive(Default)]
    struct RecordingOpener(Mutex<Option<String>>);
    impl Opener for RecordingOpener {
        fn open(&self, url: &str) -> bool {
            *self.0.lock().unwrap() = Some(url.into());
            true
        }
    }
    struct FakeClock {
        seconds: AtomicU64,
    }
    impl Clock for FakeClock {
        fn now(&self) -> f64 {
            2000000000. + self.monotonic()
        }
        fn monotonic(&self) -> f64 {
            self.seconds.load(Ordering::Acquire) as f64
        }
    }
    fn wait(r: &Arc<Runtime>, phase: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if r.state.lock().unwrap().phase == phase {
                return;
            }
            let (observed, message) = {
                let s = r.state.lock().unwrap();
                (s.phase, s.message.clone())
            };
            assert!(
                Instant::now() < deadline,
                "phase deadline: expected {phase}, observed {observed}: {message}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    struct Running(Arc<Runtime>);
    impl Drop for Running {
        fn drop(&mut self) {
            self.0.close();
        }
    }
    #[test]
    fn provider_compares_observed_token_and_never_invalidates_rotation_or_other_advertiser() {
        let old = Secret::new("old-synthetic-only".into());
        let new = Secret::new("new-synthetic-only".into());
        let provider = Provider::new(&["12".into()], old.clone());
        assert!(provider.current("13").is_err());
        provider.replace(&old, &new);
        provider.invalidate("12", old.expose());
        assert!(provider.current("12").is_ok());
        provider.invalidate("12", new.expose());
        assert!(provider.current("12").is_err());
        provider.replace(&new, &old);
        assert!(provider.current("12").is_ok());
        assert!(!format!("{provider:?}").contains(old.expose()));
    }
    #[test]
    fn real_loopback_callback_exchange_selection_refresh_expiry_and_forget() {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = server.local_addr().unwrap().port();
        assert_ne!(port, 17645);
        server.set_nonblocking(true).unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = stopped.clone();
        let server_thread = std::thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                match server.accept() {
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
                        let headers = String::from_utf8_lossy(&bytes);
                        let length = headers
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        let mut body = vec![0; length];
                        let _ = stream.read_exact(&mut body);
                        let method = headers.split_whitespace().next().unwrap_or("");
                        if method.is_empty() {
                            continue;
                        }
                        assert!(
                            matches!(method, "POST" | "GET"),
                            "unexpected synthetic request method"
                        );
                        let data = if method == "POST" {
                            json!({"access_token":"synthetic-access","expires_in":1000,"refresh_token":"synthetic-refresh","refresh_token_expires_in":5000})
                        } else {
                            json!({"list":[{"account_id":"12","account_role":"ADVERTISER"},{"account_id":"13","account_role":"ADVERTISER"}]})
                        };
                        let response = json!({"code":0,"data":data}).to_string();
                        write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            response.len(),
                            response
                        )
                        .unwrap();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(_) => break,
                }
            }
        });
        let root = tempfile::tempdir().unwrap();
        let callback = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let callback_port = callback.local_addr().unwrap().port();
        assert_ne!(callback_port, 17645);
        drop(callback);
        let service = Arc::new(FakeService::default());
        let opener = Arc::new(RecordingOpener::default());
        let clock = Arc::new(FakeClock {
            seconds: AtomicU64::new(1),
        });
        let latest = Arc::new(LatestRead::default());
        let r = Runtime::testing(
            GrantStore::new(root.path()).unwrap(),
            Arc::new(Transport::loopback(port).unwrap()),
            service.clone(),
            opener.clone(),
            latest.clone(),
            clock.clone(),
            callback_port,
            60.,
        )
        .unwrap();
        let guard = Running(r.clone());
        let result = r
            .dispatch(
                "start",
                &json!({"app_id":"15","app_secret":"synthetic-secret"}),
            )
            .unwrap();
        assert_eq!(result["phase"], "waiting");
        let raw = opener.0.lock().unwrap().clone().unwrap();
        let url = url::Url::parse(&raw).unwrap();
        let nonce = url
            .query_pairs()
            .find(|(k, _)| k == "state")
            .unwrap()
            .1
            .to_string();
        let mut stream = TcpStream::connect(("127.0.0.1", callback_port)).unwrap();
        write!(stream,"GET {}?state={nonce}&auth_code=synthetic-code HTTP/1.1\r\nHost: 127.0.0.1:{callback_port}\r\n\r\n",transport::CALLBACK_PATH).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.0 200"));
        wait(&r, "choose_account");
        let seq = latest.begin("catalog");
        let old = latest.begin("lookup");
        let selected = r
            .dispatch(
                "select",
                &json!({"advertiser_id":"12","expected_advertiser_id":""}),
            )
            .unwrap();
        assert_eq!(selected["phase"], "connected");
        assert_eq!(service.connection.lock().unwrap().as_ref().unwrap().1, "12");
        assert_eq!(
            serde_json::to_value(latest.finish("lookup", old, || {
                aixkom_contracts::BridgeReply::success(json!(true))
            }))
            .unwrap()["stale"],
            true
        );
        assert_eq!(
            serde_json::to_value(latest.finish("catalog", seq, || {
                aixkom_contracts::BridgeReply::success(json!(true))
            }))
            .unwrap()["ok"],
            true
        );
        r.dispatch("refresh", &Value::Null).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while r.state.lock().unwrap().refreshing {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        let state = r.dispatch("status", &Value::Null).unwrap();
        for secret in [
            "synthetic-secret",
            "synthetic-access",
            "synthetic-refresh",
            "synthetic-code",
        ] {
            assert!(!state.to_string().contains(secret));
            assert!(!format!("{r:?}").contains(secret));
        }
        // Access and refresh both expire; only a synthetic record is removed.
        clock.seconds.store(6000, Ordering::Release);
        r.tick();
        wait(&r, "expired");
        let result = r.dispatch("forget", &Value::Null).unwrap();
        assert_eq!(result["phase"], "idle");
        assert!(service.connection.lock().unwrap().is_none());
        drop(guard);
        stopped.store(true, Ordering::Release);
        server_thread.join().unwrap();
        assert!(TcpListener::bind(("127.0.0.1", callback_port)).is_ok());
    }
}
