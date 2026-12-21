use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use url::Url;
pub const QC: &str = "https://qianchuan.jinritemai.com";
pub const SHOP: &str = "https://fxg.jinritemai.com";
pub const CATALOG: &str = "/ffa/g/list";
pub const PLANS: &str = "/overall-prom";
pub const PRODUCT: &str = "/create-ad/overall-product";
pub const KINDS: [&str; 2] = ["catalog", "qianchuan"];
#[path = "account_reader.rs"]
pub mod account_reader;
pub mod business_page {
    //! Fixed-purpose, private surfaces on the provider's existing host. No public evaluator.
    use super::{reader_page::ReaderPage, *};
    use std::sync::atomic::{AtomicBool, Ordering};

    #[derive(Clone, Copy)]
    pub enum Purpose {
        Draft,
        Editor,
    }
    impl Purpose {
        fn index(self) -> usize {
            match self {
                Self::Draft => 0,
                Self::Editor => 1,
            }
        }
        fn slot(self) -> &'static str {
            match self {
                Self::Draft => "business-draft",
                Self::Editor => "business-editor",
            }
        }
    }
    pub(crate) struct Binding {
        product: String,
        account: String,
        epoch: u64,
        revoked: AtomicBool,
    }
    impl Session {
        // Only the R17c editor is invalidated here. Disposable readers and the
        // accepted draft lease retain their existing verification lifecycle.
        pub(super) fn revoke_existing_editor(&self) {
            if let Some(binding) = self.business[Purpose::Editor.index()]
                .lock()
                .unwrap()
                .as_ref()
                && binding.product == "existing"
            {
                binding.revoked.store(true, Ordering::SeqCst);
            }
        }
        pub(crate) fn with_business<T>(
            self: &Arc<Self>,
            purpose: Purpose,
            product: &str,
            expected: Option<&str>,
            f: impl FnOnce(&ReaderPage<'_>) -> Result<T>,
        ) -> Result<T> {
            self.with_business_at(purpose, product, expected, PRODUCT, false, f)
        }
        pub(crate) fn with_existing_page<T>(
            self: &Arc<Self>,
            expected: Option<&str>,
            f: impl FnOnce(&ReaderPage<'_>) -> Result<T>,
        ) -> Result<T> {
            self.with_business_at(Purpose::Editor, "existing", expected, PLANS, true, f)
        }
        fn with_business_at<T>(
            self: &Arc<Self>,
            purpose: Purpose,
            product: &str,
            expected: Option<&str>,
            route: &str,
            existing: bool,
            f: impl FnOnce(&ReaderPage<'_>) -> Result<T>,
        ) -> Result<T> {
            let mut binding = self.business[purpose.index()]
                .try_lock()
                .map_err(|_| Error::new("已有一个商品草稿操作正在进行。", "", ""))?;
            // Reuse the provider factory. In the default host test build this hits native_host's guard.
            self.browser()?;
            let account = self.require_ready(expected)?;
            let epoch = {
                let mut state = self.state.lock().unwrap();
                if state.closed || state.account != account || state.kinds["qianchuan"].needs {
                    return Err(Error::new(
                        "专用业务页面的会话凭据已失效，请重新核对。",
                        "login_verification",
                        "qianchuan",
                    ));
                }
                state.active += 1;
                state.kinds["qianchuan"].epoch
            };
            struct Active<'a>(&'a Session);
            impl Drop for Active<'_> {
                fn drop(&mut self) {
                    self.0.state.lock().unwrap().active -= 1;
                }
            }
            let _active = Active(self);
            let fresh = binding.as_ref().is_none_or(|b| {
                b.product != product
                    || b.account != account
                    || b.epoch != epoch
                    || b.revoked.load(Ordering::SeqCst)
            });
            if fresh {
                *binding = Some(Binding {
                    product: product.into(),
                    account: account.clone(),
                    epoch,
                    revoked: AtomicBool::new(false),
                });
            }
            let page = ReaderPage {
                session: self,
                account,
                epoch,
                cancelled: None,
                slot: purpose.slot(),
                lease: Some(&binding.as_ref().unwrap().revoked),
            };
            if fresh {
                page.navigate(&format!("{QC}{route}?aavid={}", page.account))?;
            }
            let guard = || -> Result<()> {
                page.origin(if existing { None } else { Some(PRODUCT) })?;
                if existing
                    && !Url::parse(&page.url()?).is_ok_and(|u| {
                        [
                            PLANS,
                            PRODUCT,
                            "/edit-ad/overall-product",
                            "/overall-product/edit",
                        ]
                        .contains(&u.path().trim_end_matches('/'))
                    })
                {
                    return Err(Error::new("专用编辑页的路径已改变。", "", ""));
                }
                Ok(())
            };
            guard()?;
            let result = f(&page);
            if result.is_ok() {
                guard()?;
            }
            result
        }
    }
}
#[path = "catalog_reader.rs"]
mod catalog_reader;
#[path = "draft.rs"]
pub mod draft;
#[path = "existing_editor.rs"]
pub mod existing_editor;
#[path = "materials.rs"]
mod materials;
#[path = "plan_reader.rs"]
pub mod plan_reader;
#[path = "reader_page.rs"]
pub mod reader_page;
#[path = "receipt_view.rs"]
pub mod receipt_view;
#[path = "relation_reader.rs"]
pub mod relation_reader;
#[path = "roi_reader.rs"]
pub mod roi_reader;
#[path = "roi_workflow.rs"]
pub mod roi_workflow;
#[path = "video.rs"]
mod video;

#[derive(Clone, Debug)]
pub struct Error {
    pub message: String,
    pub code: String,
    pub kind: String,
    pub executed: Option<bool>,
    pub evidence: Box<Value>,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Error {}
impl Error {
    pub fn new(message: impl Into<String>, code: &str, kind: &str) -> Self {
        Self {
            message: message.into(),
            code: code.into(),
            kind: kind.into(),
            executed: None,
            evidence: Box::new(Value::Null),
        }
    }
}
pub type Result<T> = std::result::Result<T, Error>;
pub trait Host: Send + Sync {
    fn call(&self, method: &str, slot: &str, args: &Value) -> Result<Value>;
    fn close(&self);
}
pub type Factory =
    Arc<dyn Fn(&Path, Arc<dyn Fn(String) + Send + Sync>) -> Result<Arc<dyn Host>> + Send + Sync>;
pub trait Clock: Send + Sync {
    fn wall(&self) -> f64;
    fn mono(&self) -> f64;
    fn sleep(&self, seconds: f64);
}
pub struct RealClock(Instant);
impl Default for RealClock {
    fn default() -> Self {
        Self(Instant::now())
    }
}
impl Clock for RealClock {
    fn wall(&self) -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64()
    }
    fn mono(&self) -> f64 {
        self.0.elapsed().as_secs_f64()
    }
    fn sleep(&self, s: f64) {
        std::thread::sleep(Duration::from_secs_f64(s.max(0.0)));
    }
}
pub fn valid_id(s: &str) -> bool {
    (6..=20).contains(&s.len())
        && s.starts_with(|c: char| ('1'..='9').contains(&c))
        && s.bytes().all(|b| b.is_ascii_digit())
}
pub fn kind_name(s: &str) -> Result<&str> {
    match s {
        "catalog" | "shop" => Ok("catalog"),
        "qianchuan" => Ok("qianchuan"),
        _ => Err(Error::new("请选择抖店商品管理或千川广告账户登录。", "", "")),
    }
}
pub fn trusted(address: &str, kind: &str) -> bool {
    let Ok(u) = Url::parse(address) else {
        return false;
    };
    let origin = if kind == "catalog" { SHOP } else { QC };
    address.strip_prefix(origin).is_some_and(|tail| {
        tail.is_empty() || tail.starts_with('/') || tail.starts_with('?') || tail.starts_with('#')
    }) && u.username().is_empty()
        && u.password().is_none()
        && !u.fragment().unwrap_or_default().starts_with("javascript:")
}
fn owner(address: &str) -> String {
    if !trusted(address, "qianchuan") {
        return String::new();
    }
    let u = Url::parse(address).unwrap();
    let ids: Vec<_> = u
        .query_pairs()
        .filter(|(k, _)| k == "aavid")
        .map(|(_, v)| v.into_owned())
        .collect();
    if ids.len() == 1 && valid_id(&ids[0]) {
        ids[0].clone()
    } else {
        String::new()
    }
}
fn gate(address: &str) -> bool {
    let Ok(u) = Url::parse(address) else {
        return false;
    };
    if u.scheme() != "https" {
        return false;
    }
    if [
        "sso.douyin.com",
        "sso.jinritemai.com",
        "sso.oceanengine.com",
        "passport.oceanengine.com",
    ]
    .contains(&u.host_str().unwrap_or_default())
    {
        return true;
    }
    KINDS.iter().any(|kind| trusted(address, kind))
        && u.path()
            .split('/')
            .any(|part| ["login", "passport", "sso"].contains(&part.to_lowercase().as_str()))
}
fn qc(account: &str) -> String {
    format!(
        "{QC}{PLANS}{}",
        if account.is_empty() {
            String::new()
        } else {
            format!("?aavid={account}")
        }
    )
}
#[derive(Clone, Default)]
struct Kind {
    time: f64,
    expired: bool,
    needs: bool,
    epoch: u64,
    code: String,
    message: String,
    pending: bool,
    resumed: Option<f64>,
    profile_busy: bool,
}
#[derive(Default)]
struct State {
    account: String,
    previous: String,
    login: String,
    kinds: HashMap<String, Kind>,
    shown: HashSet<String>,
    active: usize,
    closed: bool,
    busy: bool,
}
pub struct Session {
    root: PathBuf,
    state: Mutex<State>,
    host: OnceLock<Arc<dyn Host>>,
    factory: Factory,
    clock: Arc<dyn Clock>,
    worker: Mutex<()>,
    starting: Mutex<()>,
    visible: Mutex<()>,
    verify: [Mutex<()>; 2],
    business: [Mutex<Option<business_page::Binding>>; 2],
}
impl Session {
    pub fn roi_clock(&self) -> Arc<dyn Clock> {
        self.clock.clone()
    }
    pub fn checked_at(&self) -> i64 {
        self.clock.wall() as i64
    }
    pub fn new(root: PathBuf, factory: Factory, clock: Arc<dyn Clock>) -> Arc<Self> {
        let mut state = State::default();
        for k in KINDS {
            state.kinds.insert(k.into(), Kind::default());
        }
        let s = Arc::new(Self {
            root,
            state: Mutex::new(state),
            host: OnceLock::new(),
            factory,
            clock,
            worker: Mutex::new(()),
            starting: Mutex::new(()),
            visible: Mutex::new(()),
            verify: [Mutex::new(()), Mutex::new(())],
            business: [Mutex::new(None), Mutex::new(None)],
        });
        s.load();
        s
    }
    fn load(&self) {
        let data = std::fs::read(self.root.join("verified.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .unwrap_or(Value::Null);
        let mut state = self.state.lock().unwrap();
        let account = data["account_id"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| data["account_id"].to_string());
        state.account = if valid_id(&account) {
            account
        } else {
            String::new()
        };
        for name in KINDS {
            let k = state.kinds.get_mut(name).unwrap();
            k.time = data["verified_at"][name]
                .as_f64()
                .filter(|v| *v > 0.0)
                .unwrap_or_default();
            k.expired = truthy(&data["expired"][name]);
            k.needs = truthy(&data["needs_check"][name]);
        }
    }
    fn save(&self, state: &State) -> Result<()> {
        if self.host.get().is_none() {
            return Ok(());
        }
        let data = json!({"account_id":state.account,"verified_at":KINDS.iter().map(|k|((*k).to_owned(),json!(state.kinds[*k].time))).collect::<serde_json::Map<_,_>>(),"expired":KINDS.iter().map(|k|((*k).to_owned(),json!(state.kinds[*k].expired))).collect::<serde_json::Map<_,_>>(),"needs_check":KINDS.iter().map(|k|((*k).to_owned(),json!(state.kinds[*k].needs))).collect::<serde_json::Map<_,_>>()});
        (|| -> std::io::Result<()> {
            std::fs::create_dir_all(&self.root)?;
            std::fs::write(self.root.join("verified.new"), serde_json::to_vec(&data)?)?;
            std::fs::rename(
                self.root.join("verified.new"),
                self.root.join("verified.json"),
            )
        })()
        .map_err(|_| Error::new("专用会话状态保存失败。", "", ""))
    }
    fn browser(self: &Arc<Self>) -> Result<Arc<dyn Host>> {
        let _starting = self.starting.lock().unwrap();
        if let Some(h) = self.host.get() {
            return Ok(h.clone());
        }
        let state = self.state.lock().unwrap();
        if state.closed {
            return Err(Error::new("工具箱的专用浏览器已关闭。", "", ""));
        }
        drop(state);
        let weak = Arc::downgrade(self);
        let callback = Arc::new(move |kind: String| {
            if let Some(s) = weak.upgrade() {
                s.manual_close(&kind);
            }
        });
        let host = match (self.factory)(&self.root, callback) {
            Ok(h) => h,
            Err(e) => {
                if e.code == "session_busy" {
                    let mut state = self.state.lock().unwrap();
                    state.busy = true;
                    for name in KINDS {
                        let k = state.kinds.get_mut(name).unwrap();
                        k.code = e.code.clone();
                        k.message = e.message.clone();
                        k.profile_busy = true;
                    }
                }
                return Err(e);
            }
        };
        if self.host.set(host.clone()).is_err() {
            host.close();
            return Ok(self.host.get().unwrap().clone());
        }
        self.load();
        let mut state = self.state.lock().unwrap();
        if state.busy {
            state.busy = false;
            for name in KINDS {
                let k = state.kinds.get_mut(name).unwrap();
                k.needs = true;
                k.code.clear();
                k.message.clear();
                k.profile_busy = false;
                k.resumed = None;
            }
        }
        Ok(host)
    }
    #[cfg(feature = "test-doubles")]
    pub fn wait_checks(&self) {
        for _ in 0..10000 {
            if !self.state.lock().unwrap().kinds.values().any(|k| k.pending) {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    pub fn status(&self, name: &str) -> Result<Value> {
        let name = kind_name(name)?;
        let state = self.state.lock().unwrap();
        let previous = self.root.join("webview").is_dir();
        let mut configured = serde_json::Map::new();
        let mut ready = serde_json::Map::new();
        let mut times = serde_json::Map::new();
        let mut expired = serde_json::Map::new();
        let mut reasons = serde_json::Map::new();
        let mut verdict = serde_json::Map::new();
        for kind in KINDS {
            let k = &state.kinds[kind];
            let label = if kind == "catalog" {
                "抖店"
            } else {
                "千川"
            };
            let available = k.time > 0.0
                && !state.busy
                && !k.needs
                && !k.expired
                && (kind != "qianchuan" || !state.account.is_empty());
            let has = k.time > 0.0 || previous;
            let code = if !available && k.code.is_empty() {
                if has {
                    "login_verification"
                } else {
                    "login_required"
                }
            } else {
                &k.code
            };
            let reason = if k.pending {
                format!("正在验证专用{label}页面。")
            } else if !k.message.is_empty() {
                k.message.clone()
            } else if state.login == kind {
                "请完成当前官方登录后验证。".into()
            } else if available {
                String::new()
            } else if has {
                format!("请验证已有{label}会话，或打开专用窗口登录。")
            } else {
                format!("请先在工具箱完成{label}专用登录。")
            };
            configured.insert(kind.into(), json!(k.time > 0.0));
            ready.insert(kind.into(), json!(available));
            times.insert(kind.into(), json!(k.time));
            expired.insert(kind.into(), json!(k.expired));
            reasons.insert(kind.into(), json!(reason));
            let mut v = json!({"code":code,"message":k.message,"pending":k.pending});
            if k.profile_busy {
                v["profile_busy"] = json!(true);
            }
            verdict.insert(kind.into(), v);
        }
        Ok(
            json!({"kind":"dedicated","login_open":!state.login.is_empty(),"login_kind":state.login,"account_id":state.account,"expected_account_id":state.account,"configured":configured,"available":ready[name]==true&&state.login.is_empty()&&!state.kinds[name].pending,"ready":ready,"verified_at":times,"expired":expired,"reason":reasons[name],"reasons":reasons,"verification":verdict}),
        )
    }
    pub fn view(self: &Arc<Self>, kind: &str) -> Result<Value> {
        let kind = kind_name(kind)?;
        let _visible = self.visible.lock().unwrap();
        let state = self.state.lock().unwrap();
        if state.active > 0 {
            return Err(Error::new(
                "专用后台正在读取或核对，请等当前任务结束后再切换登录。",
                "session_busy",
                kind,
            ));
        }
        drop(state);
        let _worker = self.worker.try_lock().map_err(|_| {
            Error::new(
                "专用后台正在读取或核对，请等当前任务结束后再切换登录。",
                "session_busy",
                kind,
            )
        })?;
        let host = self.browser()?;
        let mut state = self.state.lock().unwrap();
        let previous = state.login.clone();
        let opened = state.shown.contains(kind);
        if previous != kind && !state.kinds[kind].pending {
            let k = state.kinds.get_mut(kind).unwrap();
            k.epoch += 1;
            k.code.clear();
            k.message.clear();
            if k.time > 0.0 {
                k.needs = true;
                self.save(&state)?;
            }
        }
        drop(state);
        self.state.lock().unwrap().login = kind.into();
        let result = (|| {
            if !previous.is_empty() && previous != kind {
                host.call("hide", &format!("login-{previous}"), &Value::Null)?;
            }
            host.call("show", &format!("login-{kind}"), &Value::Null)?;
            if !opened {
                host.call(
                    "navigate",
                    &format!("login-{kind}"),
                    &json!(if kind == "catalog" {
                        format!("{SHOP}{CATALOG}")
                    } else {
                        qc("")
                    }),
                )?;
                self.state.lock().unwrap().shown.insert(kind.into());
            }
            Ok(())
        })();
        if let Err(error) = result {
            self.state.lock().unwrap().login.clear();
            let _ = host.call("hide", &format!("login-{kind}"), &Value::Null);
            return Err(error);
        }
        self.status(kind)
    }
    pub fn resume(self: &Arc<Self>, hint: &str) -> Result<Value> {
        let mut jobs = Vec::new();
        {
            let mut state = self.state.lock().unwrap();
            if valid_id(hint) {
                state.previous = hint.into();
            }
            let has = self.root.join("webview").is_dir();
            let now = self.clock.mono();
            for kind in KINDS {
                if state.closed || !state.login.is_empty() || state.active > 0 {
                    continue;
                }
                let busy = state.busy;
                let k = state.kinds.get_mut(kind).unwrap();
                if k.pending || !(has || k.time > 0.0 || k.needs) {
                    continue;
                }
                if let Some(last) = k.resumed
                    && (!["session_busy", "login_verification", "page_loading"]
                        .contains(&k.code.as_str())
                        || now - last < if busy { 5.0 } else { 60.0 })
                {
                    continue;
                }
                k.pending = true;
                k.resumed = Some(now);
                jobs.push((kind.to_owned(), k.epoch));
            }
        }
        for (kind, epoch) in jobs {
            let session = self.clone();
            std::thread::spawn(move || {
                let _ = session.verify(&kind, epoch);
            });
        }
        self.status("qianchuan")
    }
    fn evidence(self: &Arc<Self>, kind: &str, slot: &str) -> Result<Value> {
        let host = self.browser()?;
        let address = host
            .call("url", slot, &Value::Null)?
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if !trusted(&address, kind) {
            return Ok(Value::Null);
        }
        self.observe(slot, include_str!("evidence.js"), json!(kind), true)
    }
    fn validate(self: &Arc<Self>, kind: &str, epoch: u64) -> Result<String> {
        let host = self.browser()?;
        let slot = format!("verify-{kind}");
        let mut account = if kind == "qianchuan" {
            let state = self.state.lock().unwrap();
            if state.shown.contains(kind) {
                drop(state);
                let address = host
                    .call("url", "login-qianchuan", &Value::Null)?
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                if !trusted(&address, kind) || gate(&address) {
                    String::new()
                } else {
                    let observed = owner(&address);
                    if !observed.is_empty() {
                        observed
                    } else {
                        let data = self.evidence(kind, "login-qianchuan")?;
                        unique_account(&data)
                    }
                }
            } else if state.account.is_empty() {
                state.previous.clone()
            } else {
                state.account.clone()
            }
        } else {
            String::new()
        };
        let navigate = |account: &str| {
            host.call(
                "navigate",
                &slot,
                &json!(if kind == "catalog" {
                    format!("{SHOP}{CATALOG}")
                } else {
                    qc(account)
                }),
            )
        };
        navigate(&account)?;
        let start = self.clock.mono();
        let mut reprobed = false;
        let mut last = "login_verification";
        loop {
            {
                let state = self.state.lock().unwrap();
                if state.closed || state.kinds[kind].epoch != epoch {
                    return Err(Error::new(
                        "商家登录窗口已切换，请再验证当前会话。",
                        "session_busy",
                        kind,
                    ));
                }
            }
            let address = host
                .call("url", &slot, &Value::Null)?
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let trusted_page = trusted(&address, kind);
            let at_gate = gate(&address);
            let data = if trusted_page && !at_gate {
                self.evidence(kind, &slot).unwrap_or(Value::Null)
            } else {
                Value::Null
            };
            let observed = owner(&address);
            if data["denied"] == true {
                return Err(Error::new(
                    "已收到官方页面的访问权限提示，请核对当前店铺或广告账户的业务权限。",
                    "permission_required",
                    kind,
                ));
            }
            if data["chooseShop"] == true {
                last = "shop_selection";
            } else if data["chooseAccount"] == true {
                last = "account_selection";
            } else if at_gate || data["login"] == true {
                last = "login_required";
            } else if trusted_page
                && Url::parse(&address).is_ok_and(|u| {
                    u.path().trim_end_matches('/')
                        == if kind == "catalog" { CATALOG } else { PLANS }
                })
            {
                if data["business"] == true {
                    if kind == "catalog"
                        || !observed.is_empty() && (account.is_empty() || observed == account)
                    {
                        if host.call("url", &slot, &Value::Null)? == address {
                            return Ok(observed);
                        }
                        continue;
                    }
                    if !account.is_empty() && !observed.is_empty() && observed != account {
                        return Err(Error::new(
                            "验证页显示的广告账户与所选账户不一致，请在千川登录窗口核对。",
                            "account_mismatch",
                            kind,
                        ));
                    }
                }
                last = if kind == "qianchuan" && observed.is_empty() {
                    "account_selection"
                } else {
                    "page_loading"
                };
            }
            if kind == "qianchuan"
                && account.is_empty()
                && data.is_object()
                && data["login"] != true
            {
                let discovered = if observed.is_empty() {
                    unique_account(&data)
                } else {
                    observed
                };
                if !discovered.is_empty() {
                    account = discovered;
                    navigate(&account)?;
                    continue;
                }
            }
            let now = self.clock.mono();
            if now - start >= 8.0 {
                break;
            }
            if !reprobed
                && now - start >= 1.3
                && ["login_required", "login_verification"].contains(&last)
            {
                reprobed = true;
                navigate(&account)?;
                continue;
            }
            self.clock.sleep((8.0 - (now - start)).min(0.2));
        }
        let message = match last {
            "login_required" => {
                "专用业务页仍返回官方登录或验证码页面，请在专用登录窗完成认证后再次验证。"
            }
            "shop_selection" => "官方页面要求先选择店铺，请在抖店登录窗进入目标店铺后再次验证。",
            "account_selection" => {
                "官方页面尚未确认唯一广告账户，请在千川登录窗选择目标广告账户后再次验证。"
            }
            "page_loading" if kind == "catalog" => {
                "已到达官方商品管理页，尚未读到商品查询和售卖中标签，请稍后再次验证。"
            }
            "page_loading" => "已到达千川账户页，尚未读到乘方商品或计划视图，请稍后再次验证。",
            _ => {
                "已重新打开官方业务入口，仍未取得可验证的业务页面。请查看保留的专用登录窗，并核对网络或页面提示。"
            }
        };
        Err(Error::new(message, last, kind))
    }
    fn verify(self: &Arc<Self>, kind: &str, epoch: u64) -> Result<()> {
        let _io = self.verify[usize::from(kind == "qianchuan")]
            .lock()
            .unwrap();
        let result = self.validate(kind, epoch);
        let mut state = self.state.lock().unwrap();
        if state.closed || state.kinds[kind].epoch != epoch {
            return Err(Error::new(
                "商家登录窗口已切换，请再验证当前会话。",
                "session_busy",
                kind,
            ));
        }
        let result = match result {
            Ok(account) => {
                if kind == "qianchuan" {
                    state.account = account;
                }
                let k = state.kinds.get_mut(kind).unwrap();
                k.time = self.clock.wall();
                k.expired = false;
                k.needs = false;
                k.resumed = Some(self.clock.mono());
                k.code.clear();
                k.message.clear();
                self.save(&state)
            }
            Err(mut error) => {
                if error.code.is_empty() {
                    error = Error::new(
                        "未能从专用业务页完成验证，请检查网络和系统 WebView2 后重试。",
                        "login_verification",
                        kind,
                    );
                }
                let k = state.kinds.get_mut(kind).unwrap();
                k.needs = true;
                if error.code == "login_required" {
                    k.expired = k.time > 0.0;
                }
                k.code = error.code.clone();
                k.message = error.message.clone();
                if error.code != "session_busy" {
                    let _ = self.save(&state);
                }
                Err(error)
            }
        };
        state.kinds.get_mut(kind).unwrap().pending = false;
        result
    }
    pub fn finish(self: &Arc<Self>, kind: &str) -> Result<Value> {
        let kind = kind_name(kind)?;
        let epoch;
        {
            let mut state = self.state.lock().unwrap();
            if state.active > 0 {
                return Err(Error::new(
                    "专用后台有任务正在运行，请结束后验证登录。",
                    "session_busy",
                    kind,
                ));
            }
            let k = state.kinds.get_mut(kind).unwrap();
            epoch = k.epoch;
            if k.pending {
                drop(state);
                if kind == "qianchuan" {
                    self.revoke_existing_editor();
                }
                loop {
                    self.clock.sleep(0.02);
                    let state = self.state.lock().unwrap();
                    if !state.kinds[kind].pending {
                        if !state.kinds[kind].code.is_empty() {
                            return Err(Error::new(
                                state.kinds[kind].message.clone(),
                                &state.kinds[kind].code,
                                kind,
                            ));
                        }
                        break;
                    }
                }
            } else {
                k.pending = true;
                drop(state);
                if kind == "qianchuan" {
                    self.revoke_existing_editor();
                }
                self.verify(kind, epoch)?;
            }
        }
        let _visible = self.visible.lock().unwrap();
        let mut state = self.state.lock().unwrap();
        let hide = state.login == kind && state.kinds[kind].epoch == epoch;
        if hide {
            state.login.clear();
        }
        drop(state);
        if hide {
            self.browser()?
                .call("hide", &format!("login-{kind}"), &Value::Null)?;
        }
        self.status(kind)
    }
    fn manual_close(self: &Arc<Self>, kind: &str) {
        let mut state = self.state.lock().unwrap();
        if state.closed || state.login != kind {
            return;
        }
        state.login.clear();
        let k = state.kinds.get_mut(kind).unwrap();
        if k.pending {
            return;
        }
        k.pending = true;
        let epoch = k.epoch;
        drop(state);
        let s = self.clone();
        let kind = kind.to_owned();
        std::thread::spawn(move || {
            let _ = s.verify(&kind, epoch);
        });
    }
    pub fn close(&self) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        state.login.clear();
        drop(state);
        if let Some(host) = self.host.get() {
            host.close();
        }
    }
}
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::String(v) => !v.is_empty(),
        Value::Array(v) => !v.is_empty(),
        Value::Object(v) => !v.is_empty(),
        Value::Number(v) => v.as_f64() != Some(0.0),
    }
}
fn unique_account(data: &Value) -> String {
    if data["login"] == true {
        return String::new();
    }
    let ids: Vec<_> = data["accounts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| valid_id(s))
        .collect();
    if ids.len() == 1 {
        ids[0].into()
    } else {
        String::new()
    }
}
