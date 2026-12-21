//! Merchant-visible receipt matching on the existing disposable, guarded reader.
use super::{
    plan_reader::{View, array, err, regex, text},
    reader_page::ReaderPage,
    *,
};
use chrono::{FixedOffset, NaiveDateTime, TimeZone};
use std::collections::{BTreeMap, BTreeSet};

pub trait ReceiptPage {
    fn account(&self) -> &str;
    fn locate(&mut self, rec: &Value) -> Result<Value>;
    fn pause(&mut self, rec: &Value, plan: &str, confirmed: bool) -> Result<()>;
}
pub trait BatchReceiptPage: ReceiptPage {
    fn verify_empty(&mut self, rec: &Value, plan: &str) -> Result<Value>;
    fn pause_verified(
        &mut self,
        rec: &Value,
        plan: &str,
        confirmed: bool,
        signature: Option<&Value>,
    ) -> Result<()>;
}
/// Same-message, labelled creation receipt. No name-only or unlabelled ID match.
pub fn success_id(words: &Value, request: &Value) -> Option<String> {
    let words = array(words);
    if !words
        .iter()
        .any(|w| ["计划创建成功", "发布成功", "计划发布成功"].contains(&text(w)))
    {
        return None;
    }
    let values = |label: &str| {
        let pattern = regex(&format!(r"^{label}\s*[:：]\s*(.+)$"));
        words
            .iter()
            .filter_map(|w| pattern.captures(text(w).trim()).map(|m| m[1].to_owned()))
            .collect::<Vec<_>>()
    };
    if values("计划名称") != [text(&request["plan_name"])]
        || values(r"商品\s*ID") != [text(&request["product_id"])]
    {
        return None;
    }
    let ids = values(r"(?:新)?计划\s*ID");
    (ids.len() == 1 && valid_id(&ids[0])).then(|| ids[0].clone())
}
pub fn authors(rec: &Value) -> Result<Vec<Value>> {
    let raw = &rec["authors"];
    let value = if let Some(s) = raw.as_str() {
        serde_json::from_str(s).map_err(|e| err(e.to_string()))?
    } else {
        raw.clone()
    };
    Ok(array(&value).to_vec())
}
fn sorted(mut values: Vec<Value>) -> Vec<Value> {
    values.sort_by(|a, b| text(a).cmp(text(b)));
    values
}
fn fields(words: &[Value], pattern: &str) -> Vec<String> {
    let re = regex(pattern);
    words
        .iter()
        .filter_map(|w| re.captures(text(w)).map(|m| m[1].to_owned()))
        .collect()
}
fn split(s: &str) -> Vec<Value> {
    regex(r"[、，,\s]+").split(s).map(|v| json!(v)).collect()
}
pub fn creation_time(words: &[Value]) -> Option<f64> {
    let times = fields(
        words,
        r"^(?:计划)?创建时间\s*[:：]\s*(\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2})$",
    );
    if times.len() != 1 {
        return None;
    }
    let time = NaiveDateTime::parse_from_str(&times[0], "%Y-%m-%d %H:%M:%S").ok()?;
    FixedOffset::east_opt(8 * 3600)?
        .from_local_datetime(&time)
        .single()
        .map(|v| v.timestamp() as f64)
}
pub fn new_named_row(rec: &Value, plan: &str, words: &[Value], now: f64) -> Result<bool> {
    let products: BTreeSet<_> = fields(words, r"^商品\s*ID\s*[:：]\s*([1-9][0-9]{5,19})$")
        .into_iter()
        .collect();
    let product = text(&rec["product"]);
    if !products.is_empty() && products != BTreeSet::from([product.to_owned()]) {
        return Ok(false);
    }
    if super::truthy(&rec["plan"]) {
        return Ok(rec["plan"] == plan);
    }
    if array(&rec["preflight_zero"]["prior_plan_ids"]).contains(&json!(plan)) {
        return Ok(false);
    }
    if !super::truthy(&rec["named"]) {
        return Ok(true);
    }
    let rosters = fields(words, r"^所选抖音号\s*ID\s*[:：]\s*(.+)$");
    let ids = authors(rec)?;
    let set = |xs: Vec<Value>| {
        xs.into_iter()
            .map(|v| text(&v).to_owned())
            .collect::<BTreeSet<_>>()
    };
    if rosters.len() != 1 || ids.is_empty() || set(split(rosters[0].trim())) != set(ids) {
        return Ok(false);
    }
    Ok(products == BTreeSet::from([product.to_owned()])
        && rec["created"].as_f64().is_some_and(|sent| {
            sent != 0.0
                && creation_time(words).is_some_and(|created| {
                    sent < created && created <= (now + 1.0).min(sent + 300.0)
                })
        }))
}
pub fn preflight_matches(
    rec: &Value,
    now: f64,
    candidate: Option<&str>,
    current_ids: Option<&BTreeSet<String>>,
) -> Result<bool> {
    let proof = &rec["preflight_zero"];
    if !proof.is_object() {
        return Ok(false);
    }
    let ids = authors(rec)?;
    let Some(total) = proof["total"].as_u64() else {
        return Ok(false);
    };
    let prior = proof.get("prior_plan_ids").cloned().unwrap_or(json!([]));
    if !prior.is_array() || array(&prior).len() as u64 != total {
        return Ok(false);
    }
    if total > 0 {
        let before: BTreeSet<String> = array(&prior).iter().map(|v| text(v).to_owned()).collect();
        let mut expected = before.clone();
        if let Some(candidate) = candidate {
            expected.insert(candidate.to_owned());
        }
        if array(&prior)
            .iter()
            .any(|v| !v.as_str().is_some_and(valid_id))
            || before.len() as u64 != total
            || candidate.is_none_or(|v| before.contains(v) || v.is_empty())
            || current_ids != Some(&expected)
        {
            return Ok(false);
        }
    }
    let unique: BTreeSet<_> = ids.iter().map(Value::to_string).collect();
    Ok(proof["account_id"] == rec["account"]
        && proof["product_id"] == rec["product"]
        && !ids.is_empty()
        && proof["account_ids"] == json!(sorted(ids.clone()))
        && unique.len() == ids.len()
        && proof["source"] == "web_product_filter"
        && proof["complete"] == true
        && proof["checked_at"]
            .as_f64()
            .zip(rec["created"].as_f64())
            .is_some_and(|(checked, sent)| {
                (0.0..=60.0).contains(&(sent - checked)) && (0.0..=300.0).contains(&(now - sent))
            }))
}
pub fn unchanged_empty(rec: &Value, observed: &Value) -> Result<bool> {
    let words = array(&observed["words"]);
    if !words
        .iter()
        .any(|v| regex(r"^已选主页视频[：:]\s*0\s*(?:条|个)$").is_match(text(v)))
    {
        return Ok(false);
    }
    let rosters = fields(words, r"^所选抖音号\s*ID[：:]\s*([\w.,、， -]+)$");
    Ok(rosters.len() == 1 && sorted(split(rosters[0].trim())) == sorted(authors(rec)?))
}
pub fn can_pause(observed: &Value) -> bool {
    observed["control"] == true
        && super::truthy(&observed["same_roster"])
        && fields(
            array(&observed["words"]),
            r"^已选主页视频[：:]\s*(\d+)\s*(?:条|个)$",
        )
        .iter()
        .all(|s| s.chars().all(|c| c == '0'))
}

pub struct ReceiptView<'a, 's> {
    view: View<'a, 's>,
    snapshot: Option<Value>,
    focused: String,
    last_pause: Option<(String, Value)>,
}
impl<'a, 's> ReceiptView<'a, 's> {
    fn new(page: &'a ReaderPage<'s>) -> Result<Self> {
        let view = View::new(page, "计划视图", true)?;
        view.select()?;
        Ok(Self {
            view,
            snapshot: None,
            focused: String::new(),
            last_pause: None,
        })
    }
    fn rows(&self, rec: &Value, op: &str, extra: Value) -> Result<Value> {
        let mut args =
            json!({"op":op,"account":self.view.page.account,"name":rec["name"],"pid":self.focused});
        if let Some(o) = extra.as_object() {
            for (k, v) in o {
                args[k] = v.clone();
            }
        }
        // Never retry a mutating command after a lost script result.
        self.view.page.evaluate(include_str!("receipts.js"), args)
    }
    fn restart(&mut self, pid: &str) -> Result<()> {
        if self.view.page.evaluate(
            include_str!("receipts.js"),
            json!({"op":"read_restart","account":self.account(),"pid":pid}),
        )? != true
        {
            return Err(err("回执页没有回显本次读取的投放户及商品，未重新打开。"));
        }
        self.view
            .page
            .navigate(&format!("{QC}{PLANS}?aavid={}", self.account()))?;
        self.snapshot = None;
        self.view.target.clear();
        self.last_pause = None;
        Ok(())
    }
    fn focus(&mut self, pid: &str, retry: bool) -> Result<()> {
        if self.focused != pid || self.snapshot.is_none() {
            if !self.focused.is_empty() {
                if !retry {
                    return Err(err("暂停前的回执页尚未核实本款商品，请先只读核对回执。"));
                }
                self.restart(&self.focused.clone())?;
            }
            self.snapshot = None;
            self.focused = pid.into();
            let mut result = None;
            for attempt in 0..2 {
                let mut reader = View::new(self.view.page, "计划视图", true)?;
                let reading = (|| {
                    reader.select()?;
                    super::relation_reader::filtered(&mut reader, &[pid.into()], true)
                })();
                let reading = match reading {
                    Err(e) if e.code.is_empty() || e.code == "page_loading" => {
                        // Original read_plan_relations catches page failures after
                        // selecting, verifies identity, then classifies the scope.
                        let address = self.view.page.url()?;
                        if !Url::parse(&address)
                            .is_ok_and(|u| u.path().trim_end_matches('/') == PLANS)
                            || super::owner(&address).is_empty()
                        {
                            return Err(Error::new(
                                "专用窗口已离开当前投放户的计划视图，请验证千川登录。",
                                "login_verification",
                                "qianchuan",
                            ));
                        }
                        if super::owner(&address) != self.account() {
                            return Err(Error::new(
                                "搜索商品期间专用窗口的广告账户已经改变。",
                                "account_mismatch",
                                "qianchuan",
                            ));
                        }
                        let mut e = e;
                        if !e.evidence["filter_failure"].is_string() {
                            if e.evidence["pending_plan_list"] == true && reader.target.is_empty() {
                                e.message = format!(
                                    "本款商品 ID 尚未搜索，千川初始计划列表未就绪。{}",
                                    e.message
                                );
                                e.evidence["filter_failure"] = json!("unverified");
                            } else {
                                e.message =
                                    format!("计划视图未确认商品 {pid} 的搜索结果。{}", e.message);
                                e.evidence["filter_failure"] = json!("unavailable");
                            }
                        }
                        Err(e)
                    }
                    other => other,
                };
                match reading {
                    Ok(Some(v)) => {
                        result = Some(v);
                        break;
                    }
                    Ok(None) => {
                        return Err(err(format!("计划视图未能核实商品 {pid} 的精确搜索结果。")));
                    }
                    Err(e) => {
                        let class = text(&e.evidence["filter_failure"]);
                        if !retry || attempt > 0 || !["unverified", "incomplete"].contains(&class) {
                            return Err(e);
                        }
                        if class == "incomplete"
                            && (e.evidence["account_id"] != self.account()
                                || e.evidence["product_id"] != pid)
                        {
                            return Err(err("回执查询未能核实同一投放户和商品，未重新打开。"));
                        }
                        self.restart(pid)?;
                    }
                }
            }
            let mut snap = result.ok_or_else(|| err("千川尚未核实本款商品的回执查询范围。"))?;
            // read_plan_relations' final scope projection; filtered() is the
            // existing in-page engine and deliberately does not own this stamp.
            let verified = super::plan_reader::scope_ok(&snap["scope_info"]);
            if !verified {
                snap["complete"] = json!(false);
                if let Some(w) = snap["warnings"].as_array_mut() {
                    w.push(json!(
                        "筛选或日期范围尚未完整核实，该范围内未匹配的商品与抖音号待核对。"
                    ));
                }
            }
            snap["scope_verified"] = json!(verified);
            snap["source"] = json!("workbench_current_plans");
            snap["captured_at"] = json!(self.view.page.session.clock.wall());
            snap["channel"] = json!("dedicated_web");
            if snap["lookup"] != "product_filter"
                || snap["filter_product_ids"] != json!([pid])
                || snap["advertiser_id"] != self.account()
                || !super::truthy(&snap["scope_verified"])
            {
                return Err(err("千川尚未核实本款商品的回执查询范围。"));
            }
            self.snapshot = Some(snap);
            self.view.target = pid.into();
        }
        if !super::truthy(&self.view.call("filter", json!({"pid":pid}))?["applied"]) {
            return Err(err("计划回执页的商品筛选已改变，请重新核对。"));
        }
        Ok(())
    }
    fn match_row(
        &self,
        rec: &Value,
        row: &Value,
        plans: &BTreeMap<String, Value>,
    ) -> Result<Value> {
        let Some(plan) = plans.get(text(&row["id"])) else {
            return Ok(Value::Null);
        };
        if !array(&plan["products"]).contains(&rec["product"]) {
            return Ok(Value::Null);
        }
        let mut words: BTreeSet<String> = array(&row["words"])
            .iter()
            .map(|v| text(v).into())
            .collect();
        if super::truthy(&plan["products_complete"]) && plan["products"] == json!([rec["product"]])
        {
            words.insert(format!("商品ID：{}", text(&rec["product"])));
        }
        let mut roster = Value::Null;
        if super::truthy(&plan["relations_complete"]) {
            let ids: Vec<_> = array(&plan["relations"])
                .iter()
                .filter(|r| r["product_id"] == rec["product"])
                .map(|r| r["account"]["handle"].clone())
                .collect();
            if !ids.is_empty()
                && ids.iter().all(super::truthy)
                && ids
                    .iter()
                    .map(Value::to_string)
                    .collect::<BTreeSet<_>>()
                    .len()
                    == ids.len()
            {
                roster = json!(sorted(ids));
                if !words
                    .iter()
                    .any(|s| regex(r"^所选抖音号\s*ID\s*[:：]").is_match(s))
                {
                    words.insert(format!(
                        "所选抖音号ID：{}",
                        array(&roster)
                            .iter()
                            .map(text)
                            .collect::<Vec<_>>()
                            .join(",")
                    ));
                }
            }
        }
        let expected = sorted(authors(rec)?);
        let words: Vec<_> = words.into_iter().map(Value::String).collect();
        let declared = fields(&words, r"^所选抖音号\s*ID\s*[:：]\s*(.+)$");
        let products: BTreeSet<_> = fields(&words, r"^商品\s*ID\s*[:：]\s*([1-9]\d{5,19})$")
            .into_iter()
            .collect();
        let same = plan["products"] == json!([rec["product"]])
            && roster == json!(expected)
            && declared.iter().all(|s| sorted(split(s)) == expected);
        let mut matched = row.clone();
        if new_named_row(
            rec,
            text(&row["id"]),
            &words,
            self.view.page.session.clock.wall(),
        )? {
            matched["submission_verified"] = json!(true);
            matched["same_roster"] = json!(same);
            return Ok(matched);
        }
        let has_stamp = words
            .iter()
            .any(|w| regex(r"^(?:计划)?创建时间\s*[:：]").is_match(text(w)));
        let snapshot = self.snapshot.as_ref().expect("focused snapshot");
        let ids = plans.keys().cloned().collect();
        if super::truthy(&rec["named"])
            && !super::truthy(&rec["plan"])
            && super::truthy(&snapshot["complete"])
            && same
            && products == BTreeSet::from([text(&rec["product"]).into()])
            && preflight_matches(
                rec,
                self.view.page.session.clock.wall(),
                row["id"].as_str(),
                Some(&ids),
            )?
            && (!has_stamp || creation_time(&words) == rec["created"].as_f64().map(f64::trunc))
            && plans.values().filter(|p| p["name"] == rec["name"]).count() == 1
        {
            matched["submission_verified"] = json!(true);
            matched["same_roster"] = json!(true);
            return Ok(matched);
        }
        Ok(Value::Null)
    }
    fn next(&self, prior: &Value) -> Result<Value> {
        self.view.call("next", Value::Null)?;
        self.view.wait(4.0, false, || {
            let p = self.view.page()?;
            Ok(if p["key"] != prior["key"] {
                p
            } else {
                Value::Null
            })
        })
    }
    fn locate_inner(&mut self, rec: &Value, retry: bool) -> Result<Value> {
        if rec["account"] != self.account() {
            return Err(err("计划回执所属广告账户不一致。"));
        }
        let pid = rec["product"]
            .as_str()
            .filter(|v| valid_id(v))
            .ok_or_else(|| err("回执缺少完整的商品 ID。"))?;
        if let Some((name, action)) = &self.last_pause
            && rec["plan"] == action["id"]
            && rec["name"] == *name
            && rec["product"] == action["product"]
            && json!(sorted(authors(rec)?)) == action["actors"]
        {
            let mut paused = self.rows(rec, "recheck_pause", action.clone())?;
            if super::truthy(&paused) {
                paused["submission_verified"] = json!(true);
                paused["same_roster"] = json!(true);
                return Ok(paused);
            }
        }
        if self.focused.is_empty() && rec["plan"].as_str().is_some_and(valid_id) {
            let direct = self.rows(rec, "read", json!({"id":rec["plan"],"direct_probe":true}))?;
            if let [row] = array(&direct)
                && unchanged_empty(rec, row)?
                && new_named_row(
                    rec,
                    text(&rec["plan"]),
                    array(&row["words"]),
                    self.view.page.session.clock.wall(),
                )?
            {
                let mut row = row.clone();
                row["submission_verified"] = json!(true);
                row["same_roster"] = json!(true);
                row["direct"] = json!(true);
                return Ok(row);
            }
        }
        self.focus(pid, retry)?;
        let plans: BTreeMap<_, _> = array(&self.snapshot.as_ref().expect("focused")["plans"])
            .iter()
            .map(|p| (text(&p["plan_id"]).to_owned(), p.clone()))
            .collect();
        let mut page = self.view.first(true)?;
        let mut seen = BTreeSet::new();
        let mut found = Value::Null;
        loop {
            for id in array(&page["key"]) {
                if !seen.insert(text(id).to_owned()) {
                    return Err(err("回执核对期间商品计划分页发生变化。"));
                }
            }
            for row in array(&self.rows(
                rec,
                "read",
                json!({"id":rec["plan"].as_str().unwrap_or_default()}),
            )?) {
                let matched = self.match_row(rec, row, &plans)?;
                if super::truthy(&matched) {
                    if !found.is_null() {
                        return Err(err("该商品有多个同名回执，需核对完整计划 ID。"));
                    }
                    found = matched;
                }
            }
            if !super::truthy(&page["next"]) {
                if page["total"].as_u64() != Some(seen.len() as u64)
                    || seen != plans.keys().cloned().collect()
                {
                    return Err(err("此商品的计划名单已变化，请重新核对回执。"));
                }
                return Ok(found);
            }
            page = self.next(&page)?;
        }
    }
    fn verify_empty_inner(&mut self, rec: &Value, plan: &str) -> Result<Value> {
        if rec["account"] != self.account() || rec["plan"] != plan {
            return Err(err("待核实素材的计划 ID 或广告账户与原回执不一致。"));
        }
        self.restart(text(&rec["product"]))?;
        let snapshot = super::existing_editor::formal_snapshot_on(
            self.view.page,
            &json!({"advertiser_id":self.account(),"product_id":rec["product"],"plan_id":plan}),
        );
        // Python's finally runs even for guard/read failures; a restoration failure
        // supersedes the original error, just as in the original context.
        let page = self.view.page;
        page.navigate(&format!("{QC}{PLANS}?aavid={}", self.account()))?;
        self.view = View::new(page, "计划视图", true)?;
        self.view.select()?;
        let snapshot = snapshot?;
        let products = &snapshot["products"];
        let actors = &products[text(&rec["product"])];
        let keys = |v: &Value| {
            v.as_object()
                .map(|m| m.keys().cloned().collect::<BTreeSet<_>>())
                .unwrap_or_default()
        };
        let wanted = authors(rec)?
            .iter()
            .map(|v| text(v).to_owned())
            .collect::<BTreeSet<_>>();
        if snapshot["settings"]["fields"]["计划名称"]["value"] != rec["name"]
            || keys(products) != BTreeSet::from([text(&rec["product"]).to_owned()])
            || !truthy(actors)
            || keys(actors) != wanted
            || actors
                .as_object()
                .unwrap()
                .values()
                .any(|a| a["videos"] != json!([]))
        {
            return Ok(Value::Null);
        }
        self.locate_inner(rec, true)
    }
    fn pause_checked(
        &mut self,
        rec: &Value,
        plan: &str,
        confirmed: bool,
        verified_signature: Option<&Value>,
    ) -> Result<()> {
        if super::truthy(&rec["plan"]) && rec["plan"] != plan {
            return Err(err("请求暂停的计划 ID 与已绑定回执不一致。"));
        }
        let mut bound = rec.clone();
        bound["plan"] = json!(plan);
        let actual = self.locate_inner(&bound, false)?;
        if actual.is_null()
            || actual["id"] != plan
            || actual["state"] != "active"
            || !can_pause(&actual)
        {
            return Err(err("暂停前未找到该计划唯一可用的投放开关。"));
        }
        if verified_signature.is_some_and(|signature| actual["signature"] != *signature) {
            return Err(err("正式计划核实后状态或素材字段已变化，请重新核对。"));
        }
        if !confirmed && verified_signature.is_none() && !unchanged_empty(rec, &actual)? {
            return Err(err("该计划的抖音号或视频数已变，请重新核对。"));
        }
        if !super::truthy(&actual["direct"]) {
            let mut p = self.view.first(true)?;
            while !array(&p["key"]).contains(&json!(plan)) && super::truthy(&p["next"]) {
                p = self.next(&p)?;
            }
            if !array(&p["key"]).contains(&json!(plan)) {
                return Err(err("暂停前计划所在页已改变，请重新核对。"));
            }
        }
        static TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let action = json!({"id":plan,"product":rec["product"],"actors":sorted(authors(rec)?),"token":format!("{}-{}",self.view.page.session.clock.wall(),TOKEN.fetch_add(1,std::sync::atomic::Ordering::SeqCst))});
        let mut command = action.clone();
        command["signature"] = actual["signature"].clone();
        self.rows(rec, "pause", command)?;
        let until = self.view.page.session.clock.mono() + 9.0;
        while self.view.page.session.clock.mono() < until {
            let state = self.rows(rec, "pause_result", action.clone())?;
            if state["state"] == "paused" {
                self.last_pause = Some((text(&rec["name"]).into(), action));
                return Ok(());
            }
            if state["state"] == "confirm" {
                self.rows(rec, "confirm_pause", action.clone())?;
            }
            self.view.page.session.clock.sleep(0.15);
        }
        Err(err(
            "已请求暂停，尚未读到千川的已暂停状态，请核对该计划回执。",
        ))
    }
}
impl ReceiptPage for ReceiptView<'_, '_> {
    fn account(&self) -> &str {
        &self.view.page.account
    }
    fn locate(&mut self, rec: &Value) -> Result<Value> {
        self.locate_inner(rec, true)
    }
    fn pause(&mut self, rec: &Value, plan: &str, confirmed: bool) -> Result<()> {
        self.pause_checked(rec, plan, confirmed, None)
    }
}
impl BatchReceiptPage for ReceiptView<'_, '_> {
    fn verify_empty(&mut self, rec: &Value, plan: &str) -> Result<Value> {
        self.verify_empty_inner(rec, plan)
    }
    fn pause_verified(
        &mut self,
        rec: &Value,
        plan: &str,
        confirmed: bool,
        signature: Option<&Value>,
    ) -> Result<()> {
        self.pause_checked(rec, plan, confirmed, signature)
    }
}
impl Session {
    pub fn with_batch_receipts<T>(
        self: &Arc<Self>,
        f: impl FnOnce(&mut dyn BatchReceiptPage) -> Result<T>,
    ) -> Result<T> {
        self.with_page(PLANS, None, |page| f(&mut ReceiptView::new(page)?))
    }
    pub fn with_receipts<T>(
        self: &Arc<Self>,
        f: impl FnOnce(&mut dyn ReceiptPage) -> Result<T>,
    ) -> Result<T> {
        self.with_page(PLANS, None, |page| f(&mut ReceiptView::new(page)?))
    }
}
#[cfg(all(test, feature = "test-doubles"))]
#[path = "receipt_tests.rs"]
mod tests;

#[cfg(all(test, feature = "test-doubles"))]
mod batch_tests {
    use super::*;
    fn canonical(value: &Value) -> Value {
        let mut value = value.clone();
        let mut tokens = vec![];
        for call in value["calls"].as_array_mut().unwrap() {
            for key in ["session", "search_key"] {
                if let Some(raw) = call[2].get(key).cloned() {
                    let index = tokens.iter().position(|v| *v == raw).unwrap_or_else(|| {
                        tokens.push(raw);
                        tokens.len() - 1
                    });
                    call[2][key] = json!(format!("TOKEN{index}"));
                }
            }
        }
        value
    }
    #[test]
    fn r17d_formal_snapshot_and_verify_empty() {
        let cases: Value =
            serde_json::from_str(include_str!("../../../migration/r17/d/formal-cases.json"))
                .unwrap();
        let originals: Value = serde_json::from_str(include_str!(
            "../../../migration/r17/d/formal-original.json"
        ))
        .unwrap();
        let mut results = vec![];
        for case in array(&cases) {
            let root = tempfile::tempdir().unwrap();
            std::fs::write(
                root.path().join("verified.json"),
                br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000}}"#,
            )
            .unwrap();
            let (factory, clock, host) = crate::test_doubles::fixture(case["fixture"].clone());
            let s = Session::new(root.path().into(), factory, clock);
            let result = s.with_page(PLANS, Some("100001"), |page| {
                if case["kind"] == "snapshot" {
                    super::super::existing_editor::formal_snapshot_on(
                        page,
                        &json!({"advertiser_id":"100001","product_id":"100002","plan_id":"200001"}),
                    )
                } else {
                    ReceiptView::new(page)?.verify_empty_inner(&case["rec"], text(&case["plan"]))
                }
            });
            let reply = match result {
                Ok(value) => json!({"ok":true,"data":value}),
                Err(e) => json!({"ok":false,"error":e.message,"code":e.code,"kind":e.kind}),
            };
            let calls: Vec<_> = host
                .calls
                .lock()
                .unwrap()
                .iter()
                .filter(|c| c[0] == "evaluate" && c[2].get("op").is_some())
                .cloned()
                .collect();
            assert!(
                !calls.iter().any(|c| c[2]["op"] == "save"
                    || c[2]["op"] == "closeRoster" && c[2]["confirm"] == true)
            );
            if text(&case["name"]).starts_with("guard-") {
                assert_eq!(reply["ok"], false);
                assert_eq!(
                    reply["error"],
                    "专用编辑页的广告账户、计划 ID、编辑标题或保存控件无法核实。"
                );
                assert_eq!(calls.iter().filter(|c| c[2]["op"] == "select").count(), 2);
                let navs = host.calls.lock().unwrap();
                assert!(
                    navs.iter()
                        .filter(|c| c[0] == "navigate"
                            && c[1] == "worker"
                            && c[2] == format!("{QC}{PLANS}?aavid=100001"))
                        .count()
                        >= 3
                );
            }
            results
                .push(json!({"name":case["name"],"reply":reply,"calls":calls,"notifications":[]}));
            s.close();
        }
        if let Some(path) = std::env::var_os("R17D_FORMAL_OUTPUT") {
            std::fs::write(path, serde_json::to_vec_pretty(&results).unwrap()).unwrap();
        }
        for (actual, original) in results.iter().zip(array(&originals)) {
            assert_eq!(canonical(actual), canonical(original), "{}", actual["name"]);
        }
        assert_eq!(results.len(), array(&originals).len());
    }
}
