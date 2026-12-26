use super::*;
use aixkom_doudian::{
    Page, Workbench,
    dedicated::{WebWorkbench, collect, merge_virtual, structured_row},
};
static DECIMAL: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"^\d+$").unwrap());

fn scope(address: &str) -> Value {
    let Ok(u) = Url::parse(address) else {
        return Value::Null;
    };
    let keys = [
        "aavid",
        "advertiser_id",
        "adId",
        "ad_id",
        "planId",
        "plan_id",
        "promotion_id",
        "shop_id",
        "shopId",
        "merchant_id",
    ];
    let mut identity = Vec::new();
    for bag in [
        u.query().unwrap_or_default(),
        u.fragment().unwrap_or_default().trim_start_matches('?'),
    ] {
        let pairs: Vec<_> = url::form_urlencoded::parse(bag.as_bytes()).collect();
        for key in keys {
            identity.push(
                pairs
                    .iter()
                    .filter(|(k, _)| k == key)
                    .map(|(_, v)| v.to_string())
                    .collect::<Vec<_>>(),
            );
        }
    }
    json!([
        u.scheme(),
        u.authority(),
        u.path().trim_end_matches('/'),
        identity
    ])
}
fn unfiltered(address: &str) -> bool {
    let Ok(u) = Url::parse(address) else {
        return false;
    };
    let mut values: HashMap<String, Vec<String>> = HashMap::new();
    for (k, v) in u.query_pairs().filter(|(_, v)| !v.is_empty()) {
        values
            .entry(k.into_owned())
            .or_default()
            .push(v.into_owned());
    }
    values.into_iter().all(|(k, v)| match k.as_str() {
        "pigeon_desk_act_id" => true,
        "sov_draft_status" | "sov_goodsType" => v == ["0"],
        "page" | "pageSize" | "page_size" => v.iter().all(|s| DECIMAL.is_match(s)),
        _ => false,
    })
}
impl Session {
    fn expire(&self, message: &str, code: &str) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        let k = state.kinds.get_mut("catalog").unwrap();
        if code == "login_required" {
            k.expired = k.time > 0.0;
        }
        k.needs = true;
        k.code = code.into();
        k.message = message.into();
        self.save(&state)?;
        Err(Error::new(message, code, "catalog"))
    }
    fn read_origin(self: &Arc<Self>, route: bool) -> Result<()> {
        let host = self.browser()?;
        let deadline = self.clock.mono() + 3.0;
        loop {
            let address = host
                .call("url", "worker-catalog", &Value::Null)?
                .as_str()
                .unwrap_or_default()
                .to_owned();
            if trusted(&address, "catalog")
                && !gate(&address)
                && (!route
                    || Url::parse(&address)
                        .is_ok_and(|u| u.path().trim_end_matches('/') == CATALOG))
            {
                return Ok(());
            }
            if self.clock.mono() >= deadline {
                if gate(&address) {
                    return self.expire(
                        "专用会话已返回官方认证页面，请在工具箱验证或重新登录。",
                        "login_required",
                    );
                }
                if !trusted(&address, "catalog") {
                    return self.expire(
                        "业务页面仍在跳转或未抵达所选入口，请重新验证专用会话。",
                        "login_verification",
                    );
                }
                if route {
                    let data = self.evidence("catalog", "worker-catalog")?;
                    return Err(Error::new(
                        if data["denied"] == true {
                            "当前登录账号无权访问所需的商家页面。"
                        } else {
                            "官方业务页面未进入预期路径，请核对专用账号权限或登录。"
                        },
                        "",
                        "",
                    ));
                }
                return Ok(());
            }
            self.clock.sleep(0.15);
        }
    }
    fn read_evidence(self: &Arc<Self>) -> Result<Value> {
        let deadline = self.clock.mono() + 4.0;
        loop {
            self.read_origin(true)?;
            match self.evidence("catalog", "worker-catalog") {
                Ok(data) if !data.is_null() => return Ok(data),
                Err(error) if error.code != "page_loading" => return Err(error),
                _ => {}
            }
            if self.clock.mono() >= deadline {
                return Err(Error::new(
                    "官方业务页在加载时连续切换，稍后可重新读取。",
                    "page_loading",
                    "catalog",
                ));
            }
            self.clock.sleep(0.15);
        }
    }
    pub(super) fn observe(
        self: &Arc<Self>,
        slot: &str,
        function: &str,
        args: Value,
        pure: bool,
    ) -> Result<Value> {
        let host = self.browser()?;
        let original = scope(
            host.call("url", slot, &Value::Null)?
                .as_str()
                .unwrap_or_default(),
        );
        let deadline = self.clock.mono() + 3.0;
        loop {
            if scope(
                host.call("url", slot, &Value::Null)?
                    .as_str()
                    .unwrap_or_default(),
            ) != original
            {
                let mut e = Error::new("读取前业务页面或账户已切换。", "page_loading", "");
                e.executed = Some(false);
                return Err(e);
            }
            match host.call("evaluate", slot, &json!({"function":function,"args":args})) {
                Ok(result) => {
                    if pure
                        && scope(
                            host.call("url", slot, &Value::Null)?
                                .as_str()
                                .unwrap_or_default(),
                        ) != original
                    {
                        let mut e =
                            Error::new("读取完成后业务页面或账户已切换。", "page_loading", "");
                        e.executed = Some(true);
                        return Err(e);
                    }
                    return Ok(result);
                }
                Err(e) => {
                    if !pure
                        || e.code != "page_loading"
                        || scope(
                            host.call("url", slot, &Value::Null)?
                                .as_str()
                                .unwrap_or_default(),
                        ) != original
                        || self.clock.mono() >= deadline
                    {
                        return Err(e);
                    }
                    self.clock.sleep(0.15);
                }
            }
        }
    }
    pub fn catalog(self: &Arc<Self>) -> Result<Value> {
        self.read_list(None)
    }
    pub fn stock_list(self: &Arc<Self>, offline: bool) -> Result<Value> {
        self.read_list(Some(offline))
    }
    fn read_list(self: &Arc<Self>, offline: Option<bool>) -> Result<Value> {
        let _worker = self
            .worker
            .try_lock()
            .map_err(|_| Error::new("同一专用工作区正处理另一项任务，稍后可继续。", "", ""))?;
        let state = self.state.lock().unwrap();
        if !state.login.is_empty() || state.kinds["catalog"].pending {
            return Err(Error::new(
                "商家登录或验证正在进行，请等待验证完成。",
                "session_busy",
                "catalog",
            ));
        }
        drop(state);
        let status = self.status("catalog")?;
        if status["ready"]["catalog"] != true {
            return Err(Error::new(
                status["reason"].as_str().unwrap_or_default(),
                status["verification"]["catalog"]["code"]
                    .as_str()
                    .unwrap_or_default(),
                "catalog",
            ));
        }
        let token = {
            let mut state = self.state.lock().unwrap();
            state.active += 1;
            state.kinds["catalog"].epoch.to_string()
        };
        struct Active<'a>(&'a Session);
        impl Drop for Active<'_> {
            fn drop(&mut self) {
                self.0.state.lock().unwrap().active -= 1;
            }
        }
        let _active = Active(self);
        let host = self.browser()?;
        host.call(
            "navigate",
            "worker-catalog",
            &json!(format!("{SHOP}{CATALOG}")),
        )?;
        let info = self.read_evidence()?;
        if info["login"] == true {
            let mut state = self.state.lock().unwrap();
            let k = state.kinds.get_mut("catalog").unwrap();
            k.expired = k.time > 0.0;
            k.needs = true;
            k.code = "login_required".into();
            k.message = "专用页面正在等待官方登录，请重新登录。".into();
            self.save(&state)?;
            return Err(Error::new(k_message(&state), "login_required", "catalog"));
        }
        if info["denied"] == true {
            return Err(Error::new("已登录的商家账号暂无此页面权限。", "", ""));
        }
        struct Clear(Arc<dyn Host>);
        impl Drop for Clear {
            fn drop(&mut self) {
                let _ = self
                    .0
                    .call("navigate", "worker-catalog", &json!("about:blank"));
            }
        }
        let _clear = Clear(host.clone());
        let adapter = Shop {
            offline,
            session: self.clone(),
            token,
            cache: Mutex::new(Vec::new()),
            error: Mutex::new(None),
            previous: Mutex::new(Vec::new()),
            total: Mutex::new(None),
        };
        let result = collect(&adapter).map_err(|message| {
            adapter
                .error
                .lock()
                .unwrap()
                .take()
                .unwrap_or_else(|| Error::new(message, "", ""))
        });
        if result.is_ok() {
            self.read_origin(false)?;
        }
        result
    }
}
fn k_message(state: &State) -> String {
    state.kinds["catalog"].message.clone()
}
struct Shop {
    offline: Option<bool>,
    session: Arc<Session>,
    token: String,
    cache: Mutex<Vec<Value>>,
    error: Mutex<Option<Error>>,
    previous: Mutex<Vec<Value>>,
    total: Mutex<Option<u64>>,
}
impl Shop {
    fn remember<T>(&self, result: Result<T>) -> std::result::Result<T, String> {
        result.map_err(|e| {
            let message = e.message.clone();
            *self.error.lock().unwrap() = Some(e);
            message
        })
    }
    fn sample(&self, action: &str) -> Result<Value> {
        let deadline = self.session.clock.mono() + 8.0;
        loop {
            let host = self.session.browser()?;
            let address = host
                .call("url", "worker-catalog", &Value::Null)?
                .as_str()
                .unwrap_or_default()
                .to_owned();
            if !trusted(&address, "catalog")
                || !Url::parse(&address).is_ok_and(|u| u.path().trim_end_matches('/') == CATALOG)
            {
                return Err(Error::new(
                    "专用抖店页需要登录。请打开「登录抖店」并进入目标店铺。",
                    "",
                    "",
                ));
            }
            let result = match self.session.observe(
                "worker-catalog",
                include_str!("catalog.js"),
                match self.offline {
                    None => json!(action),
                    Some(off) => {
                        json!(format!("stock:{}:{action}", if off { "off" } else { "on" }))
                    }
                },
                action == "sample",
            ) {
                Ok(v) => v,
                Err(e) => {
                    if e.executed == Some(false) && self.session.clock.mono() < deadline {
                        self.session.clock.sleep(0.15);
                        continue;
                    }
                    return Err(e);
                }
            };
            if !result.is_object() {
                return Err(Error::new("专用抖店页没有返回可读取的商品列表。", "", ""));
            }
            if let Some(error) = result["error"].as_str() {
                return Err(Error::new(error, "", ""));
            }
            if let Some(wait) = result["waiting"].as_str() {
                if self.session.clock.mono() >= deadline {
                    return Err(Error::new(wait, "", ""));
                }
                self.session.clock.sleep(0.15);
                continue;
            }
            return Ok(result);
        }
    }
    fn stable(&self, previous: &[Value]) -> Result<Value> {
        let deadline = self.session.clock.mono() + 10.0;
        let mut last = Value::Null;
        while self.session.clock.mono() < deadline {
            let snapshot = self.sample("sample")?;
            if snapshot == last
                && !snapshot["rows"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|r| previous.contains(r))
            {
                return Ok(snapshot);
            }
            last = snapshot;
            self.session.clock.sleep(0.2);
        }
        Err(Error::new(
            "在售列表翻页后未稳定更新。请重读商品，或导入后台导出的在售商品表。",
            "",
            "",
        ))
    }
    fn full_page(&self, first: bool) -> Result<Page> {
        let mut snapshot = self.stable(&[])?;
        let host = self.session.browser()?;
        let address = host
            .call("url", "worker-catalog", &Value::Null)?
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if first && (snapshot["prev"] == true || !unfiltered(&address)) {
            return Err(Error::new(
                "未能核实在售列表的第一页或查询条件，请重读在售商品。",
                "",
                "",
            ));
        }
        let count = snapshot["total"]
            .as_u64()
            .ok_or_else(|| Error::new("未找到唯一的在售商品总数。", "", ""))?;
        {
            let mut total = self.total.lock().unwrap();
            if total.is_some_and(|v| v != count) {
                return Err(Error::new(
                    "读取期间商品总数或查询条件改变，请重新读取。",
                    "",
                    "",
                ));
            }
            *total = Some(count);
        }
        let mut rows = Vec::new();
        self.sample("top")?;
        let mut last_scroll = -1;
        loop {
            snapshot = self.stable(&[])?;
            let address = host
                .call("url", "worker-catalog", &Value::Null)?
                .as_str()
                .unwrap_or_default()
                .to_owned();
            if snapshot["total"] != count || !unfiltered(&address) {
                return Err(Error::new(
                    "读取期间商品总数或查询条件改变，请重新读取。",
                    "",
                    "",
                ));
            }
            if let Some(off) = self.offline
                && snapshot["shelf"] != if off { "off" } else { "on" }
            {
                return Err(Error::new("未确认商品列表所属状态，请重试。", "", ""));
            }
            let mut current = Vec::new();
            for (index, text) in snapshot["rows"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
            {
                let codes = snapshot["codes"][index]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let mut row = structured_row(text.as_str().unwrap_or_default(), &codes)
                    .map_err(|e| Error::new(e, "", ""))?;
                if self.offline.is_some() {
                    row["sales"] = snapshot["sales"][index].clone();
                }
                current.push(row);
            }
            merge_virtual(&mut rows, current).map_err(|e| Error::new(e, "", ""))?;
            if snapshot["bottom"] == true {
                break;
            }
            let scroll = snapshot["scroll"].as_i64().unwrap_or_default();
            if scroll <= last_scroll {
                return Err(Error::new(
                    "在售列表未能加载本页余下的商品，请重新读取。",
                    "",
                    "",
                ));
            }
            last_scroll = scroll;
            self.sample("scroll")?;
        }
        *self.previous.lock().unwrap() = snapshot["rows"].as_array().cloned().unwrap_or_default();
        let cell_names = rows
            .iter()
            .map(|r| {
                format!(
                    "{} ID:{}",
                    r["name"].as_str().unwrap_or_default(),
                    r["id"].as_str().unwrap_or_default()
                )
            })
            .collect();
        *self.cache.lock().unwrap() = rows;
        Ok(Page {
            shop: self.token.clone(),
            url: address,
            total_names: vec![format!("共 {count} 件商品")],
            cell_names,
            previous: snapshot["prev"] == true,
            next: snapshot["next"] == true,
        })
    }
}
impl Workbench for Shop {
    fn expected_shop(&self) -> std::result::Result<String, String> {
        Ok(self.token.clone())
    }
    fn first(&self) -> std::result::Result<Page, String> {
        self.remember((|| {
            self.sample("select")?;
            self.sample("reset")?;
            self.sample("query")?;
            self.full_page(true)
        })())
    }
    fn next(&self) -> std::result::Result<Page, String> {
        self.remember((|| {
            let previous = self.previous.lock().unwrap().clone();
            self.sample("next")?;
            self.stable(&previous)?;
            self.full_page(false)
        })())
    }
}
impl WebWorkbench for Shop {
    fn structured_rows(&self) -> std::result::Result<Vec<Value>, String> {
        Ok(self.cache.lock().unwrap().clone())
    }
}
