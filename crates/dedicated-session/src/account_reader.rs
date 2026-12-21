//! Candidate observation only. Never selects an author or publishes a plan.
use super::{
    plan_reader::{array, text},
    reader_page::ReaderPage,
    *,
};
fn issue(message: impl Into<String>, code: &str) -> Error {
    Error::new(
        message,
        code,
        if code.is_empty() { "" } else { "qianchuan" },
    )
}
type PickerOperation<'a> = Option<&'a dyn Fn(&str) -> Result<Value>>;
pub(crate) struct Picker<'a, 's> {
    page: &'a ReaderPage<'s>,
    product: String,
    key: String,
    operation: PickerOperation<'a>,
}
impl<'a, 's> Picker<'a, 's> {
    pub(crate) fn new(page: &'a ReaderPage<'s>, product: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            page,
            product: product.into(),
            operation: None,
            key: format!(
                "{:032x}",
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ),
        }
    }
    pub(crate) fn with_operation(
        page: &'a ReaderPage<'s>,
        product: &str,
        operation: &'a dyn Fn(&str) -> Result<Value>,
    ) -> Self {
        Self {
            page,
            product: product.into(),
            key: String::new(),
            operation: Some(operation),
        }
    }
    pub(crate) fn first(&self) -> Result<Value> {
        let p = self.account_page(None, None)?;
        if p["page"].as_u64().is_some_and(|n| n > 1) {
            if !qianchuan_domain::truthy(&self.op("firstAccounts")?) {
                return Err(issue(
                    "抖音号选择器无法回到第 1 页核实完整名单。",
                    "author_picker_unverified",
                ));
            }
            self.account_page(Some(&p), Some(1))
        } else {
            Ok(p)
        }
    }
    pub(crate) fn next(&self, prior: &Value) -> Result<Value> {
        if !qianchuan_domain::truthy(&self.op("nextAccounts")?) {
            return Err(issue(
                "专用选号面板无法翻到下一页。",
                "author_picker_unverified",
            ));
        }
        self.account_page(Some(prior), prior["page"].as_u64().map(|n| n + 1))
    }
}
impl Picker<'_, '_> {
    pub(crate) fn op(&self, op: &str) -> Result<Value> {
        if let Some(operation) = self.operation {
            return operation(op);
        }
        let address = self.page.url()?;
        if owner(&address) != self.page.account
            || !Url::parse(&address).is_ok_and(|u| u.path().trim_end_matches('/') == PRODUCT)
        {
            return Err(issue("专用页面的广告账户或商品乘方新建路径发生变化。", ""));
        }
        let r=self.page.evaluate(include_str!("accounts.js"),json!({"op":op,"product":self.product,"search_key":self.key,"account":self.page.account,"origin":QC,"route":PRODUCT}))?;
        if r["wrong_surface"] == true {
            return Err(issue("专用页面的广告账户或商品乘方新建路径发生变化。", ""));
        }
        Ok(r)
    }
    fn wait(
        &self,
        timeout: f64,
        message: &str,
        code: &str,
        mut f: impl FnMut() -> Result<Value>,
    ) -> Result<Value> {
        let end = self.page.session.clock.mono() + timeout;
        while self.page.session.clock.mono() < end {
            let v = f()?;
            if qianchuan_domain::truthy(&v) {
                return Ok(v);
            }
            self.page.session.clock.sleep(0.15);
        }
        Err(issue(message, code))
    }
    fn opening(&self) -> Result<Value> {
        let s = self.op("opening")?;
        match text(&s["kind"]) {
            "service_failure" => Err(issue(
                format!("千川选品服务返回异常。{}", text(&s["reason"])),
                "picker_service_error",
            )),
            "login_required" => Err(issue(
                "打开选品面板时，千川要求重新登录。",
                "login_required",
            )),
            _ => Ok(s),
        }
    }
    fn await_drawer(&self) -> Result<()> {
        let mut kind = String::new();
        for attempt in 0..2 {
            let end = self.page.session.clock.mono() + 7.0;
            let mut unchanged = None;
            let state = loop {
                let s = self.opening()?;
                kind = text(&s["kind"]).into();
                if kind == "ready" {
                    return Ok(());
                }
                let now = self.page.session.clock.mono();
                if kind != "unchanged" {
                    unchanged = None;
                } else if unchanged.is_none() {
                    unchanged = Some(now);
                }
                if now >= end {
                    break s;
                }
                self.page.session.clock.sleep(0.15);
            };
            let stable = unchanged.is_some_and(|n| self.page.session.clock.mono() - n >= 0.45);
            if stable && state["repeat"] == true {
                return Err(self.bound(
                    issue(
                        format!(
                            "商品 {} 的选品面板在同一投放户的空白草稿中两次未打开，本款尚未提交。",
                            self.product
                        ),
                        "product_search_unverified",
                    ),
                    false,
                ));
            }
            if attempt != 0 || !stable || !qianchuan_domain::truthy(&self.op("retryOpening")?) {
                break;
            }
        }
        Err(issue(
            format!(
                "打开选品面板后，{}，请核对专用窗口。",
                match kind.as_str() {
                    "blocked" => "页面出现其他尚未核实的面板或弹窗",
                    "pending" => "选品面板仍在加载，搜索控件尚未就绪",
                    _ => "原空白商品表单或入口已变化",
                }
            ),
            "product_search_unverified",
        ))
    }
    fn bound(&self, mut e: Error, query: bool) -> Error {
        e.evidence = Box::new(
            json!({"query_bound":query,"account_id":self.page.account,"product_id":self.product}),
        );
        e
    }
    fn find(&self, before: Value, mut submitted: bool, expanded: bool) -> Result<Value> {
        let start = self.page.session.clock.mono();
        let slow = start + 20.0;
        let mut deadline = start + 10.0;
        let mut restored = false;
        let mut loading = expanded && before["kind"] == "loading";
        let mut saw = qianchuan_domain::truthy(&before["total"]);
        let mut last = Value::Null;
        let mut since = start;
        let state = loop {
            let mut state = self.op("result")?;
            if expanded
                && ![
                    "service_failure",
                    "picker_closed",
                    "scope_lost",
                    "bound_drawer_changed",
                ]
                .contains(&text(&state["kind"]))
                && (state["onlyEligible"] != false || state["onlyRecommended"] != false)
            {
                state = json!({"kind":"scope_changed"});
            }
            let now = self.page.session.clock.mono();
            if state != last {
                last = state.clone();
                since = now;
            }
            let kind = text(&state["kind"]);
            if kind == "service_failure"
                || kind == "notice_unverified"
                    && super::plan_reader::regex("网络异常|(?:查询|服务)繁忙|请求频繁")
                        .is_match(text(&state["reason"]))
            {
                return Err(issue(
                    format!("千川选品服务返回异常。{}", text(&state["reason"])),
                    "picker_service_error",
                ));
            }
            if kind == "picker_closed" && submitted && now - since >= 0.45 {
                let mut e = issue(
                    format!(
                        "商品 {} 的选品抽屉在搜索后已关闭，已回读本投放户的空白商品表单。",
                        self.product
                    ),
                    "product_search_unverified",
                );
                e.evidence = Box::new(json!({"picker_closed":true}));
                return Err(e);
            }
            if kind == "input_reset" && !expanded && !restored && submitted && now - since >= 0.6 {
                restored = true;
                if self.op("prepareMode")? == "ready"
                    && qianchuan_domain::truthy(&self.op("setProduct")?)
                {
                    submitted = qianchuan_domain::truthy(&self.op("submitSearch")?);
                    deadline = slow.min(now + 10.0);
                    continue;
                }
            }
            loading |= kind == "loading";
            saw |= qianchuan_domain::truthy(&state["total"]);
            if now - since >= 0.15 {
                if kind == "match" {
                    return Ok(state);
                }
                if kind == "unavailable" && state["selected"] == 0 {
                    return Err(self.bound(
                        issue(
                            format!(
                                "商品 {} 在本投放户的选品列表中不可选。{}。",
                                self.product,
                                text(&state["reason"])
                            ),
                            "product_unavailable",
                        ),
                        true,
                    ));
                }
            }
            if now >= deadline {
                let index = ["different", "unread"].contains(&kind)
                    && state["query_bound"] == true
                    && state["total"].as_u64().unwrap_or(0) > 1;
                if deadline < slow
                    && (kind == "loading"
                        || index
                        || loading && !["empty", "match"].contains(&kind) && now - since < 3.0)
                {
                    deadline = slow;
                } else {
                    break state;
                }
            }
            self.page.session.clock.sleep(0.15);
        };
        let kind = text(&state["kind"]);
        if kind == "empty"
            && state["selected"] == 0
            && self.page.session.clock.mono() - since >= 0.45
            && submitted
            && (loading || saw)
        {
            return Ok(state);
        }
        let reason=match kind{
            "duplicate"=>"同一完整商品 ID 出现了多个候选行".into(),"ambiguous"=>"同一候选项包含多个商品 ID".into(),"different"=>"选品列表只显示了其他商品 ID".into(),"loading"=>"官方选品列表仍在加载".into(),"notice_mismatch"=>"官方空结果说明中的商品 ID 与本次查询不同".into(),"notice_unverified"=>format!("官方对本商品的说明为「{}」，本款当前可投状态仍待确认",text(&state["reason"])),"scope_changed"=>"选品筛选开关或搜索框中的完整商品 ID 已变化".into(),"scope_lost"=>"官方表单或当前选品抽屉已变化，无法确认原搜索仍然有效".into(),"bound_drawer_changed"=>"本款完整商品 ID 仍在原选品抽屉中，抽屉已选 0 款，但本商品的搜索控件或主表计数暂未读全".into(),"input_reset"=>"官方已清空商品 ID 输入框，未取得对应搜索结果".into(),"empty"=>"选品列表显示 0 条，但尚未核实本次查询已完成".into(),"unread" if qianchuan_domain::truthy(&state["reason"])=>text(&state["reason"]).into(),_=>if state["total"]==0{"官方计数为 0，未读到可核实的空结果文案".into()}else if !state["total"].is_null(){format!("官方显示 {} 条，未能同时核实目标商品和它的唯一勾选框",state["total"])}else{"未能同时核实目标商品、对应勾选框和结果数量".into()}};
        Err(self.bound(
            issue(
                format!("商品 {} 的搜索结果待核对。{}。", self.product, reason),
                "product_search_unverified",
            ),
            submitted
                && state["query_bound"] == true
                && [
                    "unread",
                    "empty",
                    "different",
                    "ambiguous",
                    "duplicate",
                    "notice_unverified",
                    "notice_mismatch",
                    "bound_drawer_changed",
                ]
                .contains(&kind),
        ))
    }
    fn explain_empty(&self, initial: &Value) -> Result<()> {
        if initial["onlyRecommended"] == true {
            return Err(issue(
                format!(
                    "商品 {} 在「只看跑量优选商品」筛选下为 0 条，全部商品范围尚未核实。",
                    self.product
                ),
                "product_search_unverified",
            ));
        }
        let narrow = initial["onlyEligible"] == true;
        let scope = if narrow {
            "「只看可投商品」"
        } else {
            "当前选品范围"
        };
        let summary = format!("商品 {} 在{}中为 0 条。", self.product, scope);
        if !narrow {
            return Err(self.bound(
                issue(
                    format!("{summary}官方显示「{}」。", text(&initial["marker"])),
                    "product_no_match",
                ),
                true,
            ));
        }
        if initial["onlyRecommended"] != false
            || !qianchuan_domain::truthy(&self.op("expandProducts")?)
        {
            return Err(issue(
                format!("{summary}尚未核实取消筛选后的商品状态。"),
                "product_search_unverified",
            ));
        }
        let result = (|| {
            let before = self.wait(
                3.0,
                "切换后未回显原商品 ID 或筛选开关。",
                "product_search_unverified",
                || {
                    let s = self.op("result")?;
                    Ok(
                        if s["onlyEligible"] == false && s["onlyRecommended"] == false {
                            s
                        } else {
                            Value::Null
                        },
                    )
                },
            )?;
            let row = self.find(
                before,
                qianchuan_domain::truthy(&self.op("submitSearch")?),
                true,
            )?;
            if row["kind"] == "empty" {
                return Err(self.bound(issue(format!("{summary}取消「只看可投商品」后按同一 ID 搜索仍为 0 条，官方显示「{}」。",text(&row["marker"])),"product_no_match"),true));
            }
            Err(self.bound(
                issue(
                    format!("{summary}取消筛选后找到了完整商品 ID，官方尚未明确说明本款限制。"),
                    "product_search_unverified",
                ),
                row["query_bound"] == true,
            ))
        })();
        self.op("restoreProductFilter")?;
        result
    }
    fn open(&self) -> Result<()> {
        self.open_mode(false)
    }
    pub(crate) fn open_mode(&self, allow_existing: bool) -> Result<()> {
        let state = self.wait(
            7.0,
            "专用页面未加载商品乘方选品控件，请核对广告账户权限。",
            "product_search_unverified",
            || {
                let s = self.op("state")?;
                Ok(if qianchuan_domain::truthy(&s["hasMain"]) {
                    s
                } else {
                    Value::Null
                })
            },
        )?;
        if allow_existing && state["onlyOne"] == true {
            if state["accounts"] != true && !qianchuan_domain::truthy(&self.op("openAccounts")?) {
                return Err(issue(
                    "专用草稿已选中本商品，但未找到其抖音号选择器。",
                    "author_picker_unverified",
                ));
            }
            self.wait(
                7.0,
                "未能回读该商品的账号选择器。",
                "author_picker_unverified",
                || Ok(self.op("state")?["accounts"].clone()),
            )?;
            return Ok(());
        }
        if !qianchuan_domain::truthy(&state["empty"]) {
            return Err(issue(
                "千川在专用页面恢复了已有草稿，请从空白商品表单核对。",
                "product_search_unverified",
            ));
        }
        if !qianchuan_domain::truthy(&state["products"])
            && !qianchuan_domain::truthy(&self.op("openProducts")?)
        {
            self.opening()?;
            return Err(issue(
                "未能在空白专用表单找到唯一「添加商品」入口。",
                "product_search_unverified",
            ));
        }
        let mut row = Value::Null;
        for attempt in 0..2 {
            self.await_drawer()?;
            self.wait(
                7.0,
                "未能在官方选品框核实或选中「商品 ID」搜索方式。",
                "product_search_unverified",
                || Ok(json!(self.op("prepareMode")? == "ready")),
            )?;
            let before = self.op("baseline")?;
            if !qianchuan_domain::truthy(&self.op("setProduct")?) {
                return Err(issue(
                    "专用页面没有回显要查询的完整商品 ID。",
                    "product_search_unverified",
                ));
            }
            match self.find(
                before,
                qianchuan_domain::truthy(&self.op("submitSearch")?),
                false,
            ) {
                Ok(r) => {
                    if r["kind"] == "empty" {
                        self.explain_empty(&r)?;
                    }
                    row = r;
                    break;
                }
                Err(e) if e.evidence["picker_closed"] == true => {
                    if attempt == 0 {
                        if qianchuan_domain::truthy(&self.op("reopenProducts")?) {
                            continue;
                        }
                        return Err(issue(
                            "选品抽屉关闭后，原投放户的空白表单或可用入口发生变化，请核对当前页面。",
                            "product_search_unverified",
                        ));
                    }
                    return Err(self.bound(issue(format!("商品 {} 在同一空白表单重新搜索后，选品抽屉再次关闭，本款仍待核对。",self.product),"product_search_unverified"),true));
                }
                Err(e) => return Err(e),
            }
        }
        if row["selected"] != 0
            || row["checked"] != false
            || !qianchuan_domain::truthy(&self.op("selectProduct")?)
        {
            return Err(issue(
                "商品的勾选状态或当前选择范围发生了变化。",
                "product_search_unverified",
            ));
        }
        self.wait(
            7.0,
            "本商品勾选未回读。",
            "product_search_unverified",
            || {
                let c = self.op("candidate")?;
                Ok(json!(c["checked"] == true && c["selected"] == 1))
            },
        )?;
        if !qianchuan_domain::truthy(&self.op("next")?) {
            return Err(issue(
                "本商品的下一步选号入口不可用。",
                "author_picker_unverified",
            ));
        }
        let s = self.wait(
            7.0,
            "专用表单未回显唯一商品或抖音号选择器。",
            "author_picker_unverified",
            || {
                let s = self.op("state")?;
                Ok(
                    if qianchuan_domain::truthy(&s["accounts"])
                        || qianchuan_domain::truthy(&s["onlyOne"])
                    {
                        s
                    } else {
                        Value::Null
                    },
                )
            },
        )?;
        if !qianchuan_domain::truthy(&s["accounts"])
            && !qianchuan_domain::truthy(&self.op("openAccounts")?)
        {
            return Err(issue(
                "所选商品未公开可确认的抖音号选择入口。",
                "author_picker_unverified",
            ));
        }
        self.wait(
            7.0,
            "本商品账号选择器未打开。",
            "author_picker_unverified",
            || Ok(self.op("state")?["accounts"].clone()),
        )?;
        Ok(())
    }
    pub(crate) fn account_page(
        &self,
        previous: Option<&Value>,
        expected: Option<u64>,
    ) -> Result<Value> {
        let end = self.page.session.clock.mono() + 15.0;
        let mut pending = None;
        let old = previous.map(|p| {
            array(&p["records"])
                .iter()
                .map(|r| r["id"].clone())
                .collect::<Vec<_>>()
        });
        while self.page.session.clock.mono() < end {
            let d = self.op("read")?;
            if qianchuan_domain::truthy(&d) && expected.is_none_or(|n| d["page"] == n) {
                let handles = array(&d["records"])
                    .iter()
                    .map(|r| r["id"].clone())
                    .collect::<Vec<_>>();
                if old.as_ref() != Some(&handles) {
                    pending = Some(d.clone());
                    if !handles.is_empty() {
                        return Ok(d);
                    }
                } else {
                    pending = None;
                }
            } else {
                pending = None;
            }
            self.page.session.clock.sleep(0.25);
        }
        if previous.is_none()
            && let Some(d) = pending
        {
            return Ok(d);
        }
        Err(issue(
            if previous.is_some() {
                "抖音号候选分页没有刷新。"
            } else {
                "未能核对账号候选总数、商品或当前筛选。"
            },
            "author_picker_unverified",
        ))
    }
    pub(crate) fn read(&self) -> Result<Value> {
        let mut p = self.account_page(None, None)?;
        if p["page"].as_u64().is_some_and(|n| n > 1) {
            if !qianchuan_domain::truthy(&self.op("firstAccounts")?) {
                return Err(issue(
                    "抖音号选择器无法回到第 1 页核实完整名单。",
                    "author_picker_unverified",
                ));
            }
            p = self.account_page(Some(&p), Some(1))?;
        }
        let total = p["total"].clone();
        let selected = p["selected"].clone();
        let mut rows: Vec<Value> = Vec::new();
        let mut by = HashMap::new();
        let mut filtered = false;
        let reason;
        loop {
            filtered |= p["filtered"] == true;
            if p["total"] != total || p["selected"] != selected {
                reason = "翻页期间本商品的候选总数或已选数量发生变化，请重新读取。".into();
                for r in &mut rows {
                    r["eligible"] = Value::Null;
                    r["authorization_status"] = json!("unverified");
                    r["reason"] = json!(reason);
                }
                break;
            }
            let mut duplicates = std::collections::BTreeSet::new();
            for r in array(&p["records"]) {
                let handle = text(&r["id"]);
                let key = aixkom_qianchuan_http::jobs::casefold(handle);
                if let Some(&index) = by.get(&key) {
                    duplicates.insert(handle.to_owned());
                    let r: &mut Value = &mut rows[index];
                    r["eligible"] = Value::Null;
                    r["authorization_status"] = json!("unverified");
                    r["reason"] = json!("本商品的候选列表出现了重复抖音号 ID。");
                } else {
                    by.insert(key, rows.len());
                    rows.push(r.clone());
                }
            }
            if !duplicates.is_empty() {
                reason = format!(
                    "本商品的候选列表出现了重复抖音号 ID：{}。",
                    duplicates.into_iter().collect::<Vec<_>>().join("、")
                );
                break;
            }
            if p["next"] != true {
                let roster = !filtered
                    && Some(rows.len() as u64) == total.as_u64()
                    && (total != 0 || p["empty"] == true);
                let mut counted = rows.iter().filter(|r| r["selected"] == true).count() as i64;
                let missing = rows.iter().filter(|r| r["selected"].is_null()).count() as i64;
                let n = selected.as_i64().unwrap_or(0);
                if roster && missing > 0 && [0, missing].contains(&(n - counted)) {
                    for r in &mut rows {
                        if r["selected"].is_null() {
                            r["selected"] = json!(n > counted);
                        }
                    }
                    counted = n;
                }
                let complete =
                    roster && counted == n && !rows.iter().any(|r| r["selected"].is_null());
                reason = if filtered {
                    "当前抖音号列表带有授权筛选，仅能核实出现在筛选结果中的候选号。".into()
                } else if total == 0 && !roster {
                    "官方计数暂为 0，账号选择器尚未回显空名单。".into()
                } else if !roster {
                    format!(
                        "官方列出 {total} 个候选号，已辨认 {} 个不同的完整抖音号。{}",
                        rows.len(),
                        if (rows.len() as u64) < total.as_u64().unwrap_or(0) {
                            " 仅以本次已读到的账号为准。"
                        } else {
                            ""
                        }
                    )
                } else if !complete {
                    format!(
                        "已读完 {total} 个候选号，官方显示已选 {selected} 个，逐行确认勾选 {counted} 个。"
                    )
                } else {
                    "已读完本商品的候选抖音号名单。".into()
                };
                return Ok(
                    json!({"product_id":self.product,"account_id":self.page.account,"accounts":rows,"accounts_complete":complete,"roster_complete":roster,"selection_complete":complete,"message":reason}),
                );
            }
            if array(&p["records"]).is_empty() || rows.len() as u64 >= total.as_u64().unwrap_or(0) {
                reason = format!(
                    "账号列表显示共 {total} 个，已辨认 {} 个，数量与下一页状态不一致。",
                    rows.len()
                );
                break;
            }
            let next = (|| {
                if !qianchuan_domain::truthy(&self.op("nextAccounts")?) {
                    return Err(issue(
                        "专用选号面板无法翻到下一页。",
                        "author_picker_unverified",
                    ));
                }
                self.account_page(Some(&p), p["page"].as_u64().map(|n| n + 1))
            })();
            match next {
                Ok(v) => p = v,
                Err(e) if e.evidence["interrupted"] == true => return Err(e),
                Err(e) => {
                    reason = e.message;
                    break;
                }
            }
        }
        Ok(
            json!({"product_id":self.product,"account_id":self.page.account,"accounts":rows,"accounts_complete":false,"roster_complete":false,"selection_complete":false,"message":reason}),
        )
    }
}
impl Session {
    pub fn accounts(self: &Arc<Self>, product: &str, expected: Option<&str>) -> Result<Value> {
        self.accounts_cancelled(product, expected, &|| false)
    }
    pub fn accounts_cancelled(
        self: &Arc<Self>,
        product: &str,
        expected: Option<&str>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value> {
        self.with_page_cancelled(PRODUCT, expected, Some(cancelled), |page| {
            if !valid_id(product) {
                return Err(issue("商品须提供完整数字 ID。", ""));
            }
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let picker = Picker {
                page,
                operation: None,
                product: product.into(),
                key: format!(
                    "{:032x}",
                    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                ),
            };
            picker.open()?;
            picker.read()
        })
    }
}
