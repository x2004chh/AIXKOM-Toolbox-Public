//! Disposable page on the existing host. No HWND, script or URL is exposed over IPC.
use super::*;
pub struct ReaderPage<'a> {
    pub(crate) session: &'a Arc<Session>,
    pub account: String,
    pub(crate) epoch: u64,
    pub(crate) cancelled: Option<&'a dyn Fn() -> bool>,
    pub(crate) slot: &'static str,
    pub(crate) lease: Option<&'a std::sync::atomic::AtomicBool>,
}
impl ReaderPage<'_> {
    pub(crate) fn check_cancelled(&self) -> Result<()> {
        if let Some(revoked) = self.lease {
            use std::sync::atomic::Ordering;
            let state = self.session.state.lock().unwrap();
            let kind = &state.kinds["qianchuan"];
            if state.closed
                || !state.login.is_empty()
                || kind.pending
                || kind.needs
                || kind.expired
                || kind.epoch != self.epoch
                || state.account != self.account
            {
                revoked.store(true, Ordering::SeqCst);
            }
            if revoked.load(Ordering::SeqCst) {
                return Err(Error::new(
                    "专用业务页面的会话凭据已失效，请重新核对。",
                    "login_verification",
                    "qianchuan",
                ));
            }
        }
        if self.cancelled.is_some_and(|f| f()) {
            let mut e = Error::new("本轮已取消，尚未完成读取。", "cancelled", "qianchuan");
            e.evidence = Box::new(json!({"interrupted":true}));
            return Err(e);
        }
        Ok(())
    }
    pub fn url(&self) -> Result<String> {
        self.check_cancelled()?;
        Ok(self
            .session
            .browser()?
            .call("url", self.slot, &Value::Null)?
            .as_str()
            .unwrap_or_default()
            .into())
    }
    pub(crate) fn evaluate(&self, script: &str, args: Value) -> Result<Value> {
        self.check_cancelled()?;
        let value = self.session.browser()?.call(
            "evaluate",
            self.slot,
            &json!({"function":script,"args":args}),
        )?;
        self.check_cancelled()?;
        Ok(value)
    }
    pub(crate) fn navigate(&self, address: &str) -> Result<()> {
        self.check_cancelled()?;
        self.session
            .browser()?
            .call("navigate", self.slot, &json!(address))?;
        Ok(())
    }
    fn expire(&self, message: &str, code: &str) -> Result<()> {
        let mut state = self.session.state.lock().unwrap();
        let k = state.kinds.get_mut("qianchuan").unwrap();
        if k.epoch == self.epoch {
            k.expired |= code == "login_required" && k.time > 0.0;
            k.needs = true;
            k.code = code.into();
            k.message = message.into();
            self.session.save(&state)?;
        }
        Err(Error::new(message, code, "qianchuan"))
    }
    pub(crate) fn origin(&self, route: Option<&str>) -> Result<()> {
        let end = self.session.clock.mono() + 3.0;
        loop {
            let address = self.url()?;
            let path = Url::parse(&address)
                .ok()
                .map(|u| u.path().trim_end_matches('/').to_owned());
            if trusted(&address, "qianchuan")
                && !gate(&address)
                && owner(&address) == self.account
                && route.is_none_or(|r| path.as_deref() == Some(r))
            {
                return Ok(());
            }
            if self.session.clock.mono() >= end {
                if gate(&address) {
                    return self.expire(
                        "专用会话已返回官方认证页面，请在工具箱验证或重新登录。",
                        "login_required",
                    );
                }
                if !trusted(&address, "qianchuan") {
                    return self.expire(
                        "业务页面仍在跳转或未抵达所选入口，请重新验证专用会话。",
                        "login_verification",
                    );
                }
                let observed = owner(&address);
                if observed != self.account {
                    return self.expire(
                        "专用会话的广告账户已变更或未返回完整广告账户 ID，请重新验证。",
                        if observed.is_empty() {
                            "account_selection"
                        } else {
                            "account_mismatch"
                        },
                    );
                }
                let info = self.session.evidence("qianchuan", self.slot)?;
                return Err(Error::new(
                    if info["denied"] == true {
                        "当前登录账号无权访问所需的商家页面。"
                    } else {
                        "官方业务页面未进入预期路径，请核对专用账号权限或登录。"
                    },
                    "",
                    "",
                ));
            }
            self.session.clock.sleep(0.15);
        }
    }
}
impl Session {
    pub fn require_ready(&self, expected: Option<&str>) -> Result<String> {
        let state = self.state.lock().unwrap();
        if !state.login.is_empty() || state.kinds["qianchuan"].pending {
            return Err(Error::new(
                "商家登录或验证正在进行，请等待验证完成。",
                "session_busy",
                "qianchuan",
            ));
        }
        drop(state);
        let status = self.status("qianchuan")?;
        if status["ready"]["qianchuan"] != true {
            return Err(Error::new(
                status["reason"].as_str().unwrap_or_default(),
                status["verification"]["qianchuan"]["code"]
                    .as_str()
                    .unwrap_or_default(),
                "qianchuan",
            ));
        }
        let account = status["account_id"].as_str().unwrap_or_default().to_owned();
        if expected.is_some_and(|s| !s.is_empty() && s != account) {
            return Err(Error::new(
                "专用窗口的广告账户与本次指定账户不符。",
                "account_mismatch",
                "qianchuan",
            ));
        }
        Ok(account)
    }
    pub(crate) fn with_page<T>(
        self: &Arc<Self>,
        route: &str,
        expected: Option<&str>,
        f: impl FnOnce(&ReaderPage<'_>) -> Result<T>,
    ) -> Result<T> {
        self.with_page_cancelled(route, expected, None, f)
    }
    pub(crate) fn with_page_cancelled<T>(
        self: &Arc<Self>,
        route: &str,
        expected: Option<&str>,
        cancelled: Option<&dyn Fn() -> bool>,
        f: impl FnOnce(&ReaderPage<'_>) -> Result<T>,
    ) -> Result<T> {
        if ![PLANS, PRODUCT].contains(&route) {
            return Err(Error::new("未知的专用后台业务页面。", "", ""));
        }
        let _worker = self
            .worker
            .try_lock()
            .map_err(|_| Error::new("同一专用工作区正处理另一项任务，稍后可继续。", "", ""))?;
        let (account, epoch) = loop {
            let account = self.require_ready(expected)?;
            let mut state = self.state.lock().unwrap();
            if !state.login.is_empty()
                || state.kinds["qianchuan"].pending
                || state.account != account
            {
                continue;
            }
            state.active += 1;
            break (account, state.kinds["qianchuan"].epoch);
        };
        struct Active<'a>(&'a Session);
        impl Drop for Active<'_> {
            fn drop(&mut self) {
                self.0.state.lock().unwrap().active -= 1;
            }
        }
        let _active = Active(self);
        let page = ReaderPage {
            session: self,
            account,
            epoch,
            cancelled,
            slot: "worker",
            lease: None,
        };
        page.navigate(&format!("{QC}{route}?aavid={}", page.account))?;
        struct Clear(Arc<dyn Host>);
        impl Drop for Clear {
            fn drop(&mut self) {
                let _ = self.0.call("navigate", "worker", &json!("about:blank"));
            }
        }
        let _clear = Clear(self.browser()?);
        let end = self.clock.mono() + 4.0;
        let info = loop {
            page.origin(Some(route))?;
            match self.evidence("qianchuan", "worker") {
                Ok(v) if !v.is_null() => break v,
                Err(e) if e.code != "page_loading" => return Err(e),
                _ => {}
            }
            if self.clock.mono() >= end {
                return Err(Error::new(
                    "官方业务页在加载时连续切换，稍后可重新读取。",
                    "page_loading",
                    "qianchuan",
                ));
            }
            self.clock.sleep(0.15);
        };
        if info["login"] == true {
            page.expire("专用页面正在等待官方登录，请重新登录。", "login_required")?;
        }
        if info["denied"] == true {
            return Err(Error::new("已登录的商家账号暂无此页面权限。", "", ""));
        }
        let result = f(&page)?;
        page.origin(None)?;
        Ok(result)
    }
}
