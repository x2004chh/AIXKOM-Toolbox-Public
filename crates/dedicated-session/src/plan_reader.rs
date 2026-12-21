use super::{reader_page::ReaderPage, *};
use qianchuan_domain::relations;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
pub(crate) fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
pub(crate) fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
pub(crate) fn err(s: impl Into<String>) -> Error {
    Error::new(s, "", "")
}
pub(crate) fn regex(s: &str) -> Regex {
    Regex::new(s).expect("static expression")
}
pub(crate) fn unique(rows: Vec<Value>) -> Vec<Value> {
    let mut out = Vec::new();
    for r in rows {
        if !out.contains(&r) {
            out.push(r);
        }
    }
    out
}
pub(crate) fn scope_ok(v: &Value) -> bool {
    let dates = [text(&v["date_start"]), text(&v["date_end"])];
    v["plan_search"] == ""
        && v["filters"] == json!([])
        && dates
            .iter()
            .all(|d| regex(r"^20[0-9]{2}-[0-9]{2}-[0-9]{2}$").is_match(d))
        && dates[0] <= dates[1]
}
pub(crate) struct View<'a, 's> {
    pub page: &'a ReaderPage<'s>,
    pub mode: &'static str,
    pub lookup: bool,
    pub target: String,
}
impl<'a, 's> View<'a, 's> {
    pub fn new(page: &'a ReaderPage<'s>, mode: &'static str, lookup: bool) -> Result<Self> {
        let v = Self {
            page,
            mode,
            lookup,
            target: String::new(),
        };
        v.check_owner()?;
        Ok(v)
    }
    fn check_owner(&self) -> Result<()> {
        let address = self.page.url()?;
        let url = Url::parse(&address)
            .map_err(|_| err("请在专用浏览器中完成千川登录，选择广告账户后进入商品乘方。"))?;
        let pairs: Vec<_> = url
            .fragment()
            .unwrap_or_default()
            .strip_prefix('?')
            .map(|s| url::form_urlencoded::parse(s.as_bytes()).collect::<Vec<_>>())
            .unwrap_or_default();
        let valid_fragment = url.fragment().is_none_or(str::is_empty)
            || self.lookup
                && url.fragment().unwrap_or_default().starts_with('?')
                && pairs
                    .iter()
                    .filter(|(k, _)| k == "overallPromViewTab")
                    .count()
                    == 1
                && pairs.iter().any(|(k, v)| {
                    k == "overallPromViewTab" && ["product", "plan"].contains(&v.as_ref())
                })
                && !pairs.iter().any(|(k, _)| {
                    regex(r"(?i)^(aavid|advertiser_?id|ad_?id|plan_?id|promotion_?id)$").is_match(k)
                });
        if url.origin().ascii_serialization() != QC
            || url.path().trim_end_matches('/') != PLANS
            || !valid_fragment
            || owner(&address).is_empty()
        {
            return Err(err(
                "请在专用浏览器中完成千川登录，选择广告账户后进入商品乘方。",
            ));
        }
        if owner(&address) != self.page.account {
            return Err(err("读取期间广告账户已经改变。"));
        }
        Ok(())
    }
    pub fn call(&self, op: &str, extra: Value) -> Result<Value> {
        let mut args = json!({"op":op,"owner":self.page.account,"mode":self.mode,"target":self.target,"lookup":self.lookup});
        if let Some(o) = extra.as_object() {
            for (k, v) in o {
                args[k] = v.clone();
            }
        }
        let end = self.page.session.clock.mono() + 3.0;
        let raw = loop {
            self.check_owner()?;
            match self.page.evaluate(include_str!("plans.js"), args.clone()) {
                Ok(v) => break v,
                Err(e)
                    if e.code == "page_loading"
                        && self.page.session.clock.mono() < end
                        && (e.executed == Some(false)
                            || ["page", "detail", "filter", "filter_option", "result_scope"]
                                .contains(&op)) =>
                {
                    self.page.session.clock.sleep(0.12)
                }
                Err(e) => return Err(e),
            }
        };
        if !raw.is_object() {
            return Err(err("专用浏览器未返回可识别的官方控件。"));
        }
        if let Some(message) = raw["error"].as_str() {
            let mut e = Error::new(
                message,
                text(&raw["session_error"]),
                if raw["session_error"].is_string() {
                    "qianchuan"
                } else {
                    ""
                },
            );
            if raw["list_pending"] == true && self.mode == "计划视图" {
                e.evidence = Box::new(json!({"pending_plan_list":true}));
            }
            return Err(e);
        }
        Ok(raw)
    }
    pub fn wait(
        &self,
        timeout: f64,
        stable: bool,
        mut f: impl FnMut() -> Result<Value>,
    ) -> Result<Value> {
        let end = self.page.session.clock.mono() + timeout;
        let mut last = Value::Null;
        loop {
            let error = match f() {
                Ok(v) => {
                    if truthy(&v) && (!stable || v == last) {
                        return Ok(v);
                    }
                    last = v;
                    None
                }
                Err(e) if !e.code.is_empty() || !e.kind.is_empty() => return Err(e),
                Err(e) => {
                    last = Value::Null;
                    Some(e)
                }
            };
            if self.page.session.clock.mono() >= end {
                return Err(
                    error.unwrap_or_else(|| err("官方页面没有稳定回显本次读取的列表或分页。"))
                );
            }
            self.page.session.clock.sleep(0.12);
        }
    }
    pub fn select(&self) -> Result<()> {
        self.wait(12.0, false, || {
            Ok(self.call("select", Value::Null)?["selected"].clone())
        })?;
        Ok(())
    }
    pub fn page(&self) -> Result<Value> {
        let raw = self.call("page", Value::Null)?;
        let plans = self.mode == "计划视图";
        let info = &raw["scope"];
        let mut scope = format!(
            "千川乘方 · 商品 · {} · 广告账户 {} · 日期 {} 至 {}",
            self.mode,
            self.page.account,
            if truthy(&info["date_start"]) {
                text(&info["date_start"])
            } else {
                "待核对"
            },
            if truthy(&info["date_end"]) {
                text(&info["date_end"])
            } else {
                "待核对"
            }
        );
        if !array(&info["filters"]).is_empty() {
            scope += &format!(
                " · {}",
                array(&info["filters"])
                    .iter()
                    .map(text)
                    .collect::<Vec<_>>()
                    .join("、")
            );
        } else {
            scope += " · 搜索为空，状态及更多筛选无已选项";
        }
        if truthy(&info["plan_search"]) {
            scope += &format!(" · 搜索词 {}", text(&info["plan_search"]));
        }
        let mut rows = Vec::new();
        let mut keys = Vec::new();
        for r in array(&raw["rows"]) {
            let row = if plans {
                let mut m = relations::metadata(text(&r["info"]), text(&r["status"]));
                if m.is_null() {
                    return Err(err("计划信息列未返回完整且唯一的计划 ID。"));
                }
                m["advertiser_id"] = json!(self.page.account);
                if truthy(&r["dynamic"]) {
                    m["dynamic_products"] = json!(true);
                }
                keys.push(m["plan_id"].clone());
                m
            } else {
                keys.push(json!([r["info"], r["status"]]));
                row_evidence(
                    &format!("{} {}", text(&r["info"]), text(&r["status"])),
                    array(&r["details"]),
                    array(&r["links"]),
                )
            };
            rows.push(row);
        }
        let n = raw["total"]
            .as_u64()
            .ok_or_else(|| self.list_pending("官方列表未显示完整的行数或明确的空结果。"))?;
        if rows.len() as u64 > n || rows.is_empty() && (n != 0 || raw["empty"] != true) {
            return Err(self.list_pending("官方列表未显示完整的行数或明确的空结果。"));
        }
        if n > rows.len() as u64 && (raw["prev"].is_null() || raw["next"].is_null()) {
            return Err(self.list_pending("计划列表已有数据，官方分页控件还在加载。"));
        }
        Ok(
            json!({"scope":scope,"scope_info":info,"advertiser_id":self.page.account,"rows":rows,"total":n,"prev":raw["prev"],"next":raw["next"],"key":keys}),
        )
    }
    pub fn stable(&self, previous: Option<&Value>) -> Result<Value> {
        let mut missing = None;
        self.wait(16.0, true, || {
            let p = self.page()?;
            if previous.is_some_and(|v| p["key"] == *v) {
                return Ok(Value::Null);
            }
            if self.mode == "计划视图"
                && array(&p["rows"]).iter().any(|r| {
                    !truthy(&r["dynamic_products"])
                        && (r["product_count"].is_null() || r["account_count"].is_null())
                })
            {
                let start = *missing.get_or_insert(self.page.session.clock.mono());
                if self.page.session.clock.mono() - start < 6.0 {
                    return Ok(Value::Null);
                }
            }
            Ok(p)
        })
    }
    fn list_pending(&self, message: &str) -> Error {
        let mut e = err(message);
        if self.mode == "计划视图" {
            e.evidence = Box::new(json!({"pending_plan_list":true}));
        }
        e
    }
    pub fn first(&self, index_only: bool) -> Result<Value> {
        let mut p = if index_only {
            self.wait(16.0, true, || self.page())?
        } else {
            self.stable(None)?
        };
        if p["prev"].is_null()
            && p["rows"].as_array().map(Vec::len).map(|v| v as u64) != p["total"].as_u64()
        {
            return Err(self.list_pending("未识别当前列表的第一页和分页控件。"));
        }
        if p["prev"] == true {
            self.call("first", Value::Null)?;
            p = self.wait(4.0, true, || {
                let p = self.page()?;
                Ok(if p["prev"] == false { p } else { Value::Null })
            })?;
        }
        Ok(p)
    }
    pub fn detail_table(&self, plan: &str, label: &str) -> Result<Value> {
        let args = json!({"plan":plan,"label":label});
        self.call("detail_tab", args.clone())?;
        let first = self.wait(12.0, true, || {
            let r = self.call("detail", args.clone())?;
            Ok(if !array(&r["rows"]).is_empty() || truthy(&r["empty"]) {
                r
            } else {
                Value::Null
            })
        })?;
        if !truthy(&first["shape_ok"]) || !truthy(&first["current"]) || first["prev"] == true {
            return Ok(Value::Null);
        }
        let mut result = first.clone();
        let mut p = first.clone();
        let mut seen = vec![p["rows"].clone()];
        while p["next"] == true {
            self.call("detail_next", args.clone())?;
            let old = p["rows"].clone();
            p = self.wait(4.0, true, || {
                let r = self.call("detail", args.clone())?;
                Ok(if r["rows"] != old { r } else { Value::Null })
            })?;
            if !truthy(&p["shape_ok"])
                || !truthy(&p["current"])
                || p["headers"] != first["headers"]
                || seen.contains(&p["rows"])
                || array(&p["rows"]).is_empty()
            {
                return Ok(Value::Null);
            }
            seen.push(p["rows"].clone());
            result["rows"]
                .as_array_mut()
                .unwrap()
                .extend(array(&p["rows"]).iter().cloned());
        }
        Ok(result)
    }
    pub fn details(&self, meta: &Value) -> Result<Value> {
        let pid = text(&meta["plan_id"]);
        self.call("open", json!({"plan":pid}))?;
        let result = (|| {
            self.wait(4.0, false, || {
                self.call("detail_tab", json!({"plan":pid,"label":"抖音号"}))
            })?;
            let authors = self.detail_table(pid, "抖音号")?;
            if !authors.is_null() {
                let headers = array(&authors["headers"])
                    .iter()
                    .map(|v| text(v).to_owned())
                    .collect::<Vec<_>>();
                let rows = array(&authors["rows"])
                    .iter()
                    .map(|r| array(r).iter().map(|v| text(v).to_owned()).collect())
                    .collect::<Vec<_>>();
                let direct = relations::current_delivery_rows(meta, &headers, &rows);
                if !direct.is_null() {
                    return Ok(direct);
                }
            }
            let goods = self.detail_table(pid, "商品")?;
            Ok(relations::relations(meta, &goods, &authors))
        })();
        self.call("close", json!({"plan":pid}))?;
        self.wait(3.0, true, || self.page())?;
        result
    }
}
fn truthy(v: &Value) -> bool {
    qianchuan_domain::truthy(v)
}
pub fn row_evidence(value: &str, details: &[Value], links: &[Value]) -> Value {
    let mut ids = BTreeSet::new();
    for s in details.iter().map(text) {
        if valid_id(s.trim()) {
            ids.insert(s.trim().to_owned());
        }
    }
    let drop = regex(r"(?i)(计划|抖音号?|账户|广告主|SKU)\s*ID\s*[:：]?\s*[0-9.．…]+");
    let trunc = regex(r"(?i)((?:商品\s*)?ID\s*[:：]?\s*)[0-9]+\s*(?:\.{2,}|[．…*]+)[0-9]*");
    let display = regex(r"(?i)(?:商品\s*)?ID\s*[:：]?\s*([1-9][0-9]{5,19})");
    for part in std::iter::once(value).chain(details.iter().map(text)) {
        let cleaned = drop.replace_all(part, "");
        let cleaned = trunc.replace_all(&cleaned, "");
        for c in display.captures_iter(&cleaned) {
            let m = c.get(0).unwrap();
            let after = cleaned[m.end()..].chars().next();
            let before = cleaned[..m.start()].chars().next_back();
            if before.is_none_or(|c| !c.is_alphanumeric() && c != '_')
                && after.is_none_or(|c| c.is_whitespace() || "|｜,，;；)]".contains(c))
            {
                ids.insert(c[1].to_owned());
            }
        }
    }
    for link in links.iter().map(text) {
        if let Ok(u) = Url::parse(link) {
            let host = u.host_str().unwrap_or_default();
            if u.scheme() != "https"
                || !["jinritemai.com", "douyin.com"]
                    .iter()
                    .any(|h| host == *h || host.ends_with(&format!(".{h}")))
            {
                continue;
            }
            for (k, v) in u.query_pairs() {
                if (k == "product_id"
                    || (k == "id" && regex(r"/product/(?:item2|detail)/?$").is_match(u.path())))
                    && valid_id(&v)
                {
                    ids.insert(v.into_owned());
                }
            }
            if let Some(c) = regex(r"^/(?:ecommerce/)?product/(?:detail/)?([1-9][0-9]{5,19})/?$")
                .captures(u.path())
            {
                ids.insert(c[1].into());
            }
        }
    }
    let plan_ids: BTreeSet<_> =
        regex(r"计划\s*ID\s*[:：]?\s*([1-9][0-9]{5,19})(?:\s|[|｜,，;；)]|$)")
            .captures_iter(value)
            .map(|c| c[1].to_owned())
            .collect();
    let counts: BTreeSet<_> = regex(r"计划\s*[:：]?\s*([0-9]+)(?:\s|[>›＞个条|｜,，]|$)")
        .captures_iter(value)
        .filter_map(|c| c[1].parse::<u64>().ok())
        .collect();
    let count = if counts.len() == 1 {
        counts.first().copied()
    } else {
        None
    };
    let paused = ["已暂停", "暂停中", "计划暂停"]
        .iter()
        .any(|s| value.contains(s));
    let active = value.contains("投放中");
    let ended = ["已删除", "已结束", "已终止", "已完成"]
        .iter()
        .any(|s| value.contains(s));
    let waiting = ["待投放", "未投放", "未建计划", "暂无计划"]
        .iter()
        .any(|s| value.contains(s));
    let (status, mut reason) = if ended
        || counts.len() > 1
        || count == Some(0) && (!plan_ids.is_empty() || paused || active)
    {
        (
            "review",
            "该行包含历史状态或计划信息不一致，请核对计划详情".into(),
        )
    } else if !plan_ids.is_empty() || count.is_some_and(|n| n > 0) {
        let mut r = count
            .map(|n| format!("当前商品行列出 {n} 条计划"))
            .unwrap_or("当前商品行列出关联计划 ID".into());
        r += if paused {
            "，显示已暂停"
        } else if active {
            "，显示投放中"
        } else {
            ""
        };
        r += "，商城资格待核对";
        ("matched", r)
    } else if count == Some(0) && waiting {
        (
            "absent",
            "当前商品行显示计划 0、待投放，其他账户与历史状态待核对".into(),
        )
    } else {
        (
            "review",
            "商品行未披露足够的计划关系，请核对计划详情".into(),
        )
    };
    let pid = if ids.len() == 1 {
        ids.first().cloned().unwrap()
    } else {
        String::new()
    };
    let mut coverage = "unknown";
    if !pid.is_empty() && status == "matched" {
        let anchor = regex(&format!(r"(?i)ID\s*[:：]?\s*{}", regex::escape(&pid)));
        if let Some(m) = anchor.find(value)
            && regex(r"(?:^|\s)(?:已建商品卡计划数|商品卡计划数)\s*[:：]\s*[1-9][0-9]*(?:\s|$)")
                .is_match(&value[m.end()..])
        {
            coverage = "confirmed";
            reason = reason.replace("商城资格待核对", "本行明确列有商品卡计划");
        }
    }
    json!({"id":pid,"status":status,"reason":reason,"plan_ids":plan_ids,"card_coverage":coverage})
}
impl Session {
    pub fn product_view(
        self: &Arc<Self>,
        products: &[Value],
        expected: Option<&str>,
    ) -> Result<Value> {
        self.with_page(PLANS,expected,|page|{
            let mut goods=BTreeMap::new();let mut order=Vec::new();
            for r in products{let pid=r["id"].as_str().filter(|s|valid_id(s)).ok_or_else(||err("在售清单缺少完整商品 ID。"))?;if !goods.contains_key(pid){order.push(pid.to_owned());}goods.insert(pid.to_owned(),if truthy(&r["name"]){r["name"].as_str().map(str::to_owned).unwrap_or_else(||r["name"].to_string())}else{pid.into()});}
            if goods.is_empty(){return Err(err("请先读取本店在售商品。"));}
            let view=View::new(page,"商品视图",true)?;view.select()?;view.first(false)?;let scope=view.stable(None)?["scope_info"].clone();
            let mut p=view.stable(None)?;let source=p["scope"].clone();let total=p["total"].as_u64().unwrap_or(0);let mut read=0;let mut found=BTreeMap::new();let mut warnings=Vec::new();
            if p["prev"]==true||p["prev"].is_null()&&total!=array(&p["rows"]).len() as u64{warnings.push(json!("起始页未确认为第一页"));}
            loop{
                if p["scope"]!=source||p["total"]!=total{warnings.push(json!("读取期间视图范围或商品数量发生变化"));break;}
                let batch=array(&p["rows"]);read+=batch.len() as u64;
                for r in batch{let pid=text(&r["id"]);if pid.is_empty(){warnings.push(json!("部分商品行只有截断 ID，或缺少可验证的完整商品 ID"));}else if found.contains_key(pid){warnings.push(json!("商品行或分页重复"));let mut r=r.clone();r["status"]=json!("review");r["card_coverage"]=json!("unknown");r["reason"]=json!("相同商品 ID 出现多次，请核对计划明细");found.insert(pid.to_owned(),r);}else{found.insert(pid.to_owned(),r.clone());}}
                if batch.is_empty()&&read!=total{warnings.push(json!("当前页未读取到完整商品行"));break;}
                if p["next"]!=true{if p["next"].is_null()&&read!=total{warnings.push(json!("无法识别下一页"));}break;}
                if read>=total||warnings.contains(&json!("商品行或分页重复")){warnings.push(json!("表尾总数与翻页控件不一致"));break;}
                let result=view.call("next",Value::Null).and_then(|_|view.stable(Some(&p["key"])));match result{Ok(v)=>p=v,Err(e)=>{warnings.push(json!(e.message));break;}}
            }
            if read!=total||found.len() as u64!=total{warnings.push(json!("读取行数或完整商品 ID 数量与表尾总数不一致"));}
            let complete=warnings.is_empty();let mut items=Vec::new();for pid in order{
                let mut r=found.get(&pid).cloned().unwrap_or_else(||if complete{json!({"status":"absent","plan_ids":[],"reason":"仅在当前账户、日期和筛选下的商品视图未见，其他范围待核对"})}else{json!({"status":"review","plan_ids":[],"reason":"本次视图未读全，请在千川按完整商品 ID 核对"})});
                if r["status"]=="absent"&&!complete{r["status"]=json!("review");r["reason"]=json!("本次视图未读全，请核对该商品各计划状态");}r["id"]=json!(pid);r["name"]=json!(goods[&pid]);items.push(r);
            }
            let mut result=json!({"items":items,"total":items.len(),"filename":"千川专用浏览器商品视图","source":"千川专用浏览器商品视图","scope":source,"complete":complete,"view_total":total,"read_count":read,"warnings":unique(warnings),"channel":"dedicated_web","advertiser_id":page.account});
            if !scope_ok(&scope)||view.stable(None)?["scope_info"]!=scope{result["complete"]=json!(false);result["warnings"].as_array_mut().unwrap().push(json!("当前商品视图的搜索、日期或投放状态筛选尚未完整核实。"));for r in result["items"].as_array_mut().unwrap(){if r["status"]=="absent"{r["status"]=json!("review");r["reason"]=json!("请在同一广告账户确认全部筛选及日期后按商品 ID 核对。");}}}Ok(result)
        })
    }
}
