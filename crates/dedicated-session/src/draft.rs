//! Fixed-purpose draft lease. Batch publication is available only through a one-shot callback.
use super::{
    account_reader::Picker,
    business_page::Purpose,
    plan_reader::{array, err, regex, text},
    reader_page::ReaderPage,
    *,
};
use std::collections::BTreeSet;

pub(crate) fn issue(message: impl Into<String>) -> Error {
    let mut e = err(message);
    e.evidence = Box::new(json!({"product_issue":true}));
    e
}
pub(crate) fn session_error(message: impl Into<String>, code: &str) -> Error {
    Error::new(message, code, "qianchuan")
}
pub(crate) fn pystr(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        _ => v.to_string(),
    }
}
pub(crate) fn wanted(raw: &Value) -> Result<Vec<String>> {
    let Some(rows) = raw.as_array().filter(|r| !r.is_empty() && r.len() <= 30) else {
        return Err(err("请为当前商品勾选 1 至 30 个已授权抖音号。"));
    };
    let mut seen = BTreeSet::new();
    for v in rows {
        let Some(s) = v.as_str().filter(|s| {
            !s.is_empty() && s.chars().count() <= 80 && !s.chars().any(char::is_whitespace)
        }) else {
            return Err(err("所选的抖音号 ID 无效或重复。"));
        };
        if !seen.insert(s) {
            return Err(err("所选的抖音号 ID 无效或重复。"));
        }
    }
    Ok(rows.iter().map(|s| text(s).to_owned()).collect())
}
pub(crate) fn validate_accounts(rows: &Value, ids: &[String]) -> Result<Vec<Value>> {
    if ids
        .iter()
        .map(|s| aixkom_qianchuan_http::jobs::casefold(s))
        .collect::<BTreeSet<_>>()
        .len()
        != ids.len()
    {
        return Err(err("所选抖音号的公开 ID 重复。"));
    }
    let mut candidates = std::collections::BTreeMap::<String, Vec<&Value>>::new();
    for r in array(rows) {
        let s = text(&r["id"]);
        if s.is_empty()
            || s.chars().count() > 80
            || s.chars().any(char::is_whitespace)
            || s.contains("...")
        {
            return Err(err(
                "本款候选名单有无法识别的抖音号，无法核对所选号的唯一身份。",
            ));
        }
        candidates
            .entry(aixkom_qianchuan_http::jobs::casefold(s))
            .or_default()
            .push(r);
    }
    let mut verified = vec![];
    let mut problems = vec![];
    for handle in ids {
        let matches = candidates
            .get(&aixkom_qianchuan_http::jobs::casefold(handle))
            .map(Vec::as_slice)
            .unwrap_or_default();
        let reason = if matches.len() > 1 {
            "候选记录中该号出现多次，身份不唯一。"
        } else if matches.is_empty() || matches[0]["id"] != *handle {
            "本款候选名单中没有该公开抖音号。"
        } else if matches[0]["eligible"] != true {
            if truthy(&matches[0]["reason"]) {
                text(&matches[0]["reason"])
            } else if matches[0]["eligible"] == false {
                "官方显示本款不可选。"
            } else {
                "授权或可投资格待核实。"
            }
        } else {
            verified.push(matches[0].clone());
            continue;
        };
        problems.push(format!("{handle} · {reason}"));
    }
    if !problems.is_empty() {
        return Err(err(problems.join(" ")));
    }
    Ok(verified)
}
pub(crate) fn label(key: &str) -> &str {
    match key {
        "auto_accounts" => "联盟合作达人自动投",
        "auto_budget" => "开启智能防停投",
        "commission" => "含达人佣金出价",
        "smart_coupon" => "智能优惠券",
        "aigc_creative" => "AIGC动态创意",
        "budget" => "日预算",
        "roi" => "综合营销 ROI",
        "plan_name" => "计划名称",
        _ => "",
    }
}
pub(crate) fn options(payload: &Value) -> Result<Vec<(&'static str, bool)>> {
    let mut out = vec![];
    for key in ["commission", "smart_coupon", "aigc_creative"] {
        let v = &payload[key];
        if v.is_null() {
            continue;
        }
        let Some(b) = v.as_bool() else {
            return Err(err(format!(
                "「{}」仅支持开启、关闭或沿用官方设置。",
                label(key)
            )));
        };
        out.push((key, b));
    }
    Ok(out)
}
pub(crate) fn setting(v: &Value, name: &str) -> Result<String> {
    let raw = if truthy(v) {
        pystr(v).trim().to_owned()
    } else {
        String::new()
    };
    if !regex(r"^[0-9]{1,10}(?:\.[0-9]{1,2})?$").is_match(&raw)
        || raw.parse::<f64>().unwrap_or(0.0) <= 0.0
    {
        return Err(err(format!("{name}须是正数，最多两位小数。")));
    }
    Ok(raw)
}
/// Batch preview uses the exact same form primitives without opening a page.
pub fn batch_inputs(
    budget: &Value,
    roi: &Value,
    accounts: &Value,
) -> Result<(String, String, Vec<String>)> {
    Ok((
        setting(budget, "日预算")?,
        setting(roi, "综合营销 ROI")?,
        wanted(accounts)?,
    ))
}
pub fn saved_batch_form(inputs: &Value) -> Result<Value> {
    let products = inputs["product_ids"]
        .as_array()
        .filter(|v| !v.is_empty() && v.iter().all(|p| p.as_str().is_some_and(valid_id)))
        .ok_or_else(|| err("请选择有效的商品 ID。"))?;
    let mut ids = vec![];
    for p in products {
        if !ids.contains(p) {
            ids.push(p.clone());
        }
    }
    let mut form = json!({"product_ids":ids});
    for field in ["budget", "roi"] {
        if let Some(value) = inputs.get(field) {
            form[field] = json!(setting(value, "预算或 ROI")?);
        }
    }
    for field in ["include_videos", "pause_when_empty"] {
        if inputs[field].is_boolean() {
            form[field] = inputs[field].clone();
        }
    }
    Ok(form)
}
pub fn batch_proof_matches(request: &Value, proof: &Value) -> Result<bool> {
    let sorted = |v: &Value| {
        let mut a = array(v).iter().map(Value::to_string).collect::<Vec<_>>();
        a.sort();
        a
    };
    if !(proof["stage"] == "filled"
        && proof["product_id"] == request["product_id"]
        && proof["account_id"] == request["expected_account_id"]
        && proof["plan_name"] == request["plan_name"]
        && proof["budget_verified"] == true
        && proof["roi_verified"] == true
        && sorted(&proof["author_ids"]) == sorted(&request["account_ids"]))
    {
        return Ok(false);
    }
    for key in ["budget", "roi"] {
        if proof[key].is_boolean() || number(&proof[key]).is_none() {
            if ["NaN", "Infinity", "-Infinity"].contains(&text(&proof[key])) {
                return Ok(false);
            }
            return Err(err("[<class 'decimal.ConversionSyntax'>]"));
        }
        if number(&proof[key]) != number(&request[key]) {
            return Ok(false);
        }
    }
    let settings = &proof["settings"];
    if settings["auto_accounts"].as_bool() != Some(request["auto_accounts"] == true)
        || settings["auto_budget"] != false
    {
        return Ok(false);
    }
    if ["commission", "smart_coupon", "aigc_creative"]
        .iter()
        .any(|k| request.get(k).is_some() && settings[k] != request[k])
    {
        return Ok(false);
    }
    if !truthy(&request["include_videos"]) && !truthy(&request["pause_when_empty"]) {
        return Ok(true);
    }
    let results = &proof["video_results"];
    Ok(proof["all_videos_verified"] == true
        && proof["staged"] == true
        && sorted(&json!(
            array(results)
                .iter()
                .map(|r| r["account_id"].clone())
                .collect::<Vec<_>>()
        )) == sorted(&request["account_ids"])
        && array(results).iter().all(|r| {
            r["count"].as_u64().is_some()
                && r["added"].as_u64().is_some()
                && r["added"]
                    == if truthy(&request["include_videos"]) {
                        r["count"].clone()
                    } else {
                        json!(0)
                    }
        }))
}
// Decimal equality for finite DOM field values; no binary float rounding of the requested text.
pub(crate) fn number(v: &Value) -> Option<String> {
    let s = match v {
        Value::Bool(b) => {
            if *b {
                "1".into()
            } else {
                "0".into()
            }
        }
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.trim().to_owned(),
        _ => return None,
    };
    let c = regex(r"^([+-]?)([0-9]+)(?:\.([0-9]*))?(?:[eE]([+-]?[0-9]+))?$").captures(&s)?;
    let fraction = c.get(3).map_or("", |m| m.as_str());
    let exponent = c
        .get(4)
        .map_or(Some(0), |m| m.as_str().parse::<i32>().ok())?;
    let mut digits = format!("{}{}", &c[2], fraction)
        .trim_start_matches('0')
        .to_owned();
    if digits.is_empty() {
        return Some("0".into());
    }
    let mut scale = fraction.len() as i32 - exponent;
    while digits.ends_with('0') {
        digits.pop();
        scale -= 1;
    }
    Some(format!(
        "{}{}e{}",
        if &c[1] == "-" { "-" } else { "" },
        digits,
        -scale
    ))
}
pub(crate) fn authorization(labels: &Value) -> &'static str {
    let lines: BTreeSet<_> = array(labels)
        .iter()
        .map(|v| {
            regex(r"[\s，。；、：,:;]+")
                .replace_all(text(v), "")
                .into_owned()
        })
        .collect();
    if lines.iter().any(|s| {
        [
            "未授权则向达人发起托管授权",
            "自动申请托管授权并拉取",
            "自动申请达人授权",
        ]
        .iter()
        .any(|p| s.contains(p))
    }) {
        "may_request"
    } else if [
        "仅投放已授权达人",
        "仅自动拉取已授权抖音号",
        "仅拉取已授权达人",
    ]
    .iter()
    .any(|s| lines.contains(*s))
        && ["不自动申请授权", "不会自动申请授权", "不自动申请托管授权"]
            .iter()
            .any(|s| lines.contains(*s))
    {
        "existing_only"
    } else {
        "unknown"
    }
}
pub(crate) struct Draft<'a, 's> {
    pub page: &'a ReaderPage<'s>,
    pub pid: String,
    pub closed: BTreeSet<String>,
    pending_off: Option<String>,
    pub write: &'a dyn Fn() -> Result<()>,
}
type ParentStatus<'callback, 'page, 'session> =
    Option<&'callback mut dyn FnMut(&mut Draft<'page, 'session>) -> Result<Value>>;
impl<'a, 's> Draft<'a, 's> {
    pub(crate) fn new(
        page: &'a ReaderPage<'s>,
        pid: &str,
        write: &'a dyn Fn() -> Result<()>,
    ) -> Self {
        Self {
            page,
            pid: pid.into(),
            closed: BTreeSet::new(),
            pending_off: None,
            write,
        }
    }
    pub fn guard(&self) -> Result<()> {
        let address = self.page.url()?;
        if !Url::parse(&address).is_ok_and(|u| {
            trusted(&address, "qianchuan")
                && u.path().trim_end_matches('/') == PRODUCT
                && owner(&address) == self.page.account
                && u.fragment().is_none_or(str::is_empty)
                && u.query_pairs().all(|(k, _)| k == "aavid")
        }) {
            return Err(err("专用草稿的商品乘方新建路径或广告账户已改变。"));
        }
        Ok(())
    }
    pub fn read_error(&self, message: impl Into<String>) -> Error {
        let mut e = session_error(message, "draft_read_unverified");
        e.evidence = Box::new(json!({"account_id":self.page.account,"product_id":self.pid}));
        e
    }
    pub(crate) fn require_write(&self) -> Result<()> {
        (self.write)().map_err(|mut e| {
            e.evidence = Box::new(json!({"write_denied":true}));
            e
        })
    }
    pub fn op(&mut self, op: &str, kw: Value) -> Result<Value> {
        self.guard()?;
        if ["publish", "delivery_confirm"].contains(&op) {
            self.require_write()?;
        }
        let key = text(&kw["key"]);
        let off = match key {
            "auto_accounts" => Some(("confirm_auto_off", "auto_off")),
            "smart_coupon" => Some(("confirm_coupon_off", "coupon_off")),
            _ => None,
        };
        let confirm = ["confirm_auto_off", "confirm_coupon_off"].contains(&op);
        if confirm && !off.is_some_and(|(o, _)| o == op && self.pending_off.as_deref() == Some(key))
        {
            return Ok(json!({"ok":false}));
        }
        // Approved difference: these confirmation buttons cannot be proven to be draft-local.
        if confirm {
            self.require_write()?;
        }
        if op == "switch"
            && let Err(denied) = self.require_write()
        {
            // A matching switch is a read-only no-op. Never click a differing switch
            // and then discover the policy only after its confirmation dialog opens.
            let state = self.op("switch_state", json!({"key":key}))?;
            if state["value"] != kw["val"] {
                return Err(denied);
            }
        }
        let mut args =
            json!({"op":op,"pid":self.pid,"account":self.page.account,"closed":self.closed});
        if let Some(kw) = kw.as_object() {
            args.as_object_mut().unwrap().extend(kw.clone());
        }
        let r = self.page.evaluate(include_str!("draft.js"), args)?;
        if !r.is_object() || truthy(&r["error"]) {
            let message = if r.is_object() {
                text(&r["error"])
            } else {
                "专用表单未返回可核实的控件。"
            };
            return Err(match text(&r["code"]) {
                "author_grant_required" => issue(message),
                "draft_read_unverified" => self.read_error(message),
                code => session_error(message, code),
            });
        }
        if op == "switch" {
            self.pending_off = if off.is_some()
                && kw["val"] == false
                && truthy(&r["ok"])
                && truthy(&r["changed"])
                && r["previous"] == true
            {
                Some(key.into())
            } else {
                None
            };
        }
        if truthy(&r["ok"]) && confirm {
            self.closed.insert(off.unwrap().1.into());
            self.pending_off = None;
        } else if truthy(&r["ok"]) && ["accept", "cancel"].contains(&op) {
            self.closed.insert("authors".into());
        }
        Ok(r)
    }
    pub(crate) fn wait_main(
        &mut self,
        step: &str,
        key: Option<&str>,
        desired: Option<bool>,
        confirm_off: bool,
        owned: &[&str],
    ) -> Result<()> {
        self.wait_main_parent(step, key, desired, confirm_off, owned, None)
    }
    pub(crate) fn wait_main_parent(
        &mut self,
        step: &str,
        key: Option<&str>,
        desired: Option<bool>,
        confirm_off: bool,
        owned: &[&str],
        mut parent_status: ParentStatus<'_, 'a, 's>,
    ) -> Result<()> {
        let end = self.page.session.clock.mono() + 7.0;
        let mut clear = None;
        let mut acknowledged = false;
        let mut parent = Value::Null;
        let mut state = Value::Null;
        let mut observed = Value::Null;
        while self.page.session.clock.mono() < end {
            state = if let Some(f) = parent_status.as_mut() {
                parent = f(self)?;
                self.op(
                    "materials_ready",
                    json!({"parent_verified":parent["ready"]==true}),
                )?
            } else {
                self.op("main_ready", json!({}))?
            };
            let overlay = text(&state["overlay"]);
            if truthy(&state["commit_dialog"]) {
                return Err(session_error(
                    format!("{step}：发现发布或保存确认弹窗，草稿处理已停止。"),
                    "",
                ));
            }
            let confirm = match key {
                Some("auto_accounts") => Some("confirm_auto_off"),
                Some("smart_coupon") => Some("confirm_coupon_off"),
                _ => None,
            };
            if confirm_off
                && desired == Some(false)
                && let Some(confirm) = confirm
                && state["prompt_key"].as_str() == key
                && !acknowledged
            {
                if !truthy(&self.op(confirm, json!({"key":key,"previous":true,"val":false}))?["ok"])
                {
                    return Err(session_error(
                        format!("{step}：未能匹配「{overlay}」的唯一确认按钮。"),
                        "",
                    ));
                }
                acknowledged = true;
            } else if truthy(&state["ok"]) {
                let matches = if let Some(key) = key {
                    match self.op("switch_state", json!({"key":key})) {
                        Ok(v) => {
                            observed = v["value"].clone();
                            observed.as_bool() == desired
                        }
                        Err(e) if e.code == "draft_overlay" => false,
                        Err(e) => return Err(e),
                    }
                } else {
                    true
                };
                if matches {
                    let at = *clear.get_or_insert(self.page.session.clock.mono());
                    if self.page.session.clock.mono() - at
                        >= if confirm_off && !acknowledged {
                            0.5
                        } else {
                            0.15
                        }
                    {
                        self.pending_off = None;
                        return Ok(());
                    }
                } else {
                    clear = None;
                }
            }
            if !truthy(&state["ok"]) {
                clear = None;
            }
            self.page.session.clock.sleep(0.08);
        }
        let overlay = text(&state["overlay"]);
        if parent_status.is_some() {
            if truthy(&state["foreign_overlay"]) {
                return Err(session_error(
                    format!(
                        "{step}：仍有其他弹窗「{}」。",
                        if truthy(&state["blocker"]) {
                            text(&state["blocker"])
                        } else {
                            overlay
                        }
                    ),
                    "",
                ));
            }
            let reason = if truthy(&state["library_open"]) {
                "主页视频库尚未关闭。"
            } else if truthy(&parent["reason"]) {
                text(&parent["reason"])
            } else {
                "尚未返回本商品和当前抖音号的自选素材面板。"
            };
            return Err(issue(format!("{step}：{reason}")));
        }
        let reason = if !overlay.is_empty() {
            format!("面板「{overlay}」仍未退出。")
        } else if key.is_some() {
            "官方开关未回显本次设置。".into()
        } else {
            "商品主表尚未恢复。".into()
        };
        let message = format!("{step}：{reason}");
        if owned.contains(&overlay)
            || overlay.is_empty()
                && key.is_some()
                && observed.is_boolean()
                && observed.as_bool() != desired
        {
            Err(issue(message))
        } else if overlay.is_empty() {
            Err(self.read_error(message))
        } else {
            Err(session_error(message, ""))
        }
    }
    fn picker(&self) -> Result<Picker<'_, 's>> {
        let p = Picker::new(self.page, &self.pid);
        p.open_mode(true)?;
        Ok(p)
    }
    fn roster(&mut self, ids: &[String]) -> Result<(Vec<Value>, &'static str)> {
        let picker = Picker::new(self.page, &self.pid);
        picker.open_mode(true)?;
        let labels = self.op("scope", json!({}))?["labels"].clone();
        let scope = array(&labels)
            .iter()
            .position(|v| v == "手动选择抖音号")
            .map_or("unknown", |n| authorization(&json!(&array(&labels)[..n])));
        let observed = picker.read()?;
        if !truthy(&observed["accounts_complete"]) {
            return Err(session_error(
                text(&observed["message"]),
                "author_picker_unverified",
            ));
        }
        let rows = array(&observed["accounts"]);
        let actors = validate_accounts(&observed["accounts"], ids).map_err(|e| issue(e.message))?;
        let mut current: BTreeSet<String> = rows
            .iter()
            .filter(|r| r["selected"] == true)
            .map(|r| text(&r["id"]).into())
            .collect();
        let wanted: BTreeSet<String> = ids.iter().cloned().collect();
        if !current.is_subset(&wanted) {
            return Err(issue(
                "该未提交草稿已有本次未勾选的抖音号。请核对草稿所属商品和当前选号。",
            ));
        }
        let missing: BTreeSet<_> = wanted.difference(&current).cloned().collect();
        let mut page = picker.first()?;
        if array(&page["records"]).is_empty()
            || page["records"][0]["id"] != rows.first().unwrap_or(&Value::Null)["id"]
        {
            return Err(session_error(
                "专用选号面板未回读原名单的第一页。",
                "author_picker_unverified",
            ));
        }
        let mut seen = BTreeSet::new();
        for _ in 1..=rows.len() + 1 {
            let entries = array(&page["records"]);
            if page["total"].as_u64() != Some(rows.len() as u64)
                || page["selected"].as_u64() != Some(current.len() as u64)
                || entries.is_empty()
                || entries.iter().any(|r| seen.contains(text(&r["id"])))
            {
                return Err(session_error(
                    "勾选期间官方分页或已选账号发生变化。",
                    "author_picker_unverified",
                ));
            }
            let handles: BTreeSet<String> = entries.iter().map(|r| text(&r["id"]).into()).collect();
            for r in entries {
                let handle = text(&r["id"]);
                if r["selected"].as_bool() != Some(current.contains(handle))
                    || wanted.contains(handle) && r["eligible"] != true
                {
                    return Err(issue("本款抖音号授权或勾选状态发生变化。"));
                }
                if missing.contains(handle) {
                    if !truthy(
                        &self.op("choose", json!({"handle":handle,"previous":current}))?["ok"],
                    ) {
                        return Err(err("未能选择本商品的目标授权号。"));
                    }
                    current.insert(handle.into());
                    let end = self.page.session.clock.mono() + 7.0;
                    loop {
                        let x = picker.op("read")?;
                        let selected: BTreeSet<String> = array(&x["records"])
                            .iter()
                            .filter(|v| v["selected"] == true)
                            .map(|v| text(&v["id"]).into())
                            .collect();
                        if truthy(&x)
                            && x["selected"].as_u64() == Some(current.len() as u64)
                            && selected == current.intersection(&handles).cloned().collect()
                        {
                            break;
                        }
                        if self.page.session.clock.mono() >= end {
                            return Err(session_error("目标抖音号未按完整 ID 回显勾选结果。", ""));
                        }
                        self.page.session.clock.sleep(0.15);
                    }
                }
            }
            seen.extend(handles);
            if page["next"] != true {
                break;
            }
            page = picker.next(&page)?;
        }
        if seen != rows.iter().map(|r| text(&r["id"]).to_owned()).collect() || current != wanted {
            return Err(issue("本款候选或已选号与本轮逐页核对的名单不一致。"));
        }
        if !truthy(&self.op("accept", json!({}))?["ok"]) {
            return Err(err("当前商品的完整抖音号名单未核实。"));
        }
        self.wait_main(
            "确认本款所选抖音号后",
            None,
            None,
            false,
            &["为商品添加抖音号", "选品抽屉"],
        )?;
        Ok((
            actors
                .into_iter()
                .map(|mut a| {
                    a["selected"] = json!(true);
                    a
                })
                .collect(),
            scope,
        ))
    }
    pub(crate) fn verify_roster(&mut self, ids: &[String]) -> Result<()> {
        let raw = self.picker()?.read()?;
        let selected: BTreeSet<_> = array(&raw["accounts"])
            .iter()
            .filter(|v| v["selected"] == true)
            .map(|v| text(&v["id"]).to_owned())
            .collect();
        let okay = truthy(&raw["accounts_complete"]) && selected == ids.iter().cloned().collect();
        if !truthy(&self.op("cancel", json!({}))?["ok"]) {
            return Err(err("无法关闭已回读的专用账号选择器。"));
        }
        self.wait_main(
            "核对本款所选号并关闭面板后",
            None,
            None,
            false,
            &["为商品添加抖音号", "选品抽屉"],
        )?;
        if !okay {
            return Err(if truthy(&raw["accounts_complete"]) {
                issue("重新打开草稿后，该商品的已选抖音号与本次请求不一致。")
            } else {
                session_error(
                    "重新打开草稿后，可选抖音号名单尚未读全。",
                    "author_picker_unverified",
                )
            });
        }
        validate_accounts(&raw["accounts"], ids).map_err(|e| issue(e.message))?;
        Ok(())
    }
    fn set_switch(&mut self, key: &str, desired: bool) -> Result<Value> {
        let changed = self.op("switch", json!({"key":key,"val":desired}))?;
        if truthy(&changed["changed"]) {
            self.wait_main(
                &format!("设置「{}」后", label(key)),
                Some(key),
                Some(desired),
                ["auto_accounts", "smart_coupon"].contains(&key)
                    && !desired
                    && changed["previous"] == true,
                &[],
            )?;
        }
        Ok(changed)
    }
    fn ready(&mut self, request: &Value, proof: &Value) -> Result<Value> {
        if proof["account_id"] != self.page.account
            || request["expected_account_id"] != self.page.account
        {
            return Err(session_error(
                "草稿回读所属广告账户与本次请求不一致。",
                "account_mismatch",
            ));
        }
        if proof["product_id"] != self.pid || request["product_id"] != self.pid {
            return Err(session_error(
                "草稿回读所属商品与本次请求不一致。",
                "draft_identity_mismatch",
            ));
        }
        if !truthy(&proof["staged"]) {
            let message = if proof["stage"] == "filled" {
                "草稿名称、逐号自选素材数及主表总数尚未完整回读。"
            } else {
                text(&proof["message"])
            };
            return Err(if proof["read_incomplete"] == true {
                self.read_error(message)
            } else {
                issue(message)
            });
        }
        let ids = wanted(&request["account_ids"])?;
        self.verify_roster(&ids)?;
        let reports = array(&proof["video_results"]);
        if reports.len() != ids.len()
            || reports
                .iter()
                .map(|r| text(&r["account_id"]).to_owned())
                .collect::<BTreeSet<_>>()
                != ids.iter().cloned().collect()
        {
            return Err(err("缺少所选抖音号的逐号素材回执。"));
        }
        if truthy(&request["include_videos"])
            || truthy(&request["pause_when_empty"])
            || truthy(&request["check_video_availability"])
        {
            if !truthy(&proof["all_videos_verified"]) {
                return Err(self.read_error("所选抖音号的主页视频尚未完整回读。"));
            }
            let actors = array(&proof["accounts"]);
            let mut global = BTreeSet::new();
            for a in actors {
                let before = reports
                    .iter()
                    .find(|r| r["account_id"] == a["id"])
                    .ok_or_else(|| err("缺少所选抖音号的逐号素材回执。"))?;
                let (Some(selected), Some(available)) = (
                    before["selected_ids"].as_array(),
                    before["video_ids"].as_array(),
                ) else {
                    return Err(self.read_error("缺少可逐条复核的作品 ID。"));
                };
                let selected_set: BTreeSet<String> =
                    selected.iter().map(|v| text(v).into()).collect();
                let available_set: BTreeSet<String> =
                    available.iter().map(|v| text(v).into()).collect();
                if selected_set.len() != selected.len()
                    || available_set.len() != available.len()
                    || selected
                        .iter()
                        .chain(available)
                        .any(|v| !v.as_str().is_some_and(valid_id))
                    || before["added"].as_u64() != Some(selected.len() as u64)
                    || before["count"].as_u64() != Some(available.len() as u64)
                    || selected_set
                        != if truthy(&request["include_videos"]) {
                            available_set.clone()
                        } else {
                            BTreeSet::new()
                        }
                    || !global.is_disjoint(&selected_set)
                {
                    return Err(issue("本款逐号作品 ID、数量或归属有冲突。"));
                }
                global.extend(selected_set.clone());
                let fresh = super::materials::Materials::new(self, a, actors)?
                    .videos(false, Some(&available_set))?;
                if array(&fresh["selected_ids"])
                    .iter()
                    .map(|v| text(v).to_owned())
                    .collect::<BTreeSet<_>>()
                    != selected_set
                    || array(&fresh["video_ids"])
                        .iter()
                        .map(|v| text(v).to_owned())
                        .collect::<BTreeSet<_>>()
                        != available_set
                {
                    return Err(issue("发布前重新读取的本款可选或已选作品与草稿不一致。"));
                }
            }
        }
        let exact = self.op("ready", json!({}))?;
        let settings = &proof["settings"];
        let mut switches = vec![
            ("auto_accounts", request["auto_accounts"] == true),
            ("auto_budget", false),
        ];
        switches.extend(options(request)?);
        for (key, wanted) in switches {
            let message = format!("发布前未能回读「{}」设置。", label(key));
            if exact[key].is_null() || settings[key].is_null() {
                return Err(self.read_error(message));
            }
            if exact[key].as_bool() != Some(wanted) || settings[key].as_bool() != Some(wanted) {
                return Err(issue(message));
            }
        }
        if exact["timing"].is_null() {
            return Err(self.read_error("发布前尚未回读投放时间设置。"));
        }
        if !truthy(&exact["smart_assets_required"])
            || exact["timing"] != "long"
            || request
                .get("timing")
                .is_some_and(|v| !["long", "long_term"].contains(&text(v)))
            || truthy(&request["auto_accounts"])
                && settings["auto_authorization_scope"] != "existing_only"
        {
            return Err(issue(
                "智能优选素材、长期投放或已有授权范围未在专用草稿中确认。",
            ));
        }
        if exact["plan_name"].is_null()
            || exact["material_count"].is_null()
            || ["budget", "roi"]
                .iter()
                .any(|k| number(&exact[k]).is_none())
        {
            return Err(self.read_error("发布前计划名称、预算、ROI 或主表素材数尚未完整回读。"));
        }
        let total: i64 = reports.iter().filter_map(|r| r["added"].as_i64()).sum();
        if !truthy(&request["plan_name"])
            || exact["plan_name"] != request["plan_name"]
            || ["budget", "roi"]
                .iter()
                .any(|k| number(&exact[k]) != number(&request[k]))
            || exact["material_count"].as_i64() != Some(total)
        {
            return Err(issue(
                "发布前计划名称、预算、ROI 或主表素材数与请求不一致。",
            ));
        }
        Ok(exact)
    }
    pub(crate) fn prepare(&mut self, p: &Value) -> Result<Value> {
        self.guard()?;
        let ids = wanted(if truthy(&p["account_ids"]) {
            &p["account_ids"]
        } else {
            &p["author_ids"]
        })?;
        let mut fields = vec![
            ("budget", setting(&p["budget"], "投放日预算")?),
            ("roi", setting(&p["roi"], "综合营销 ROI")?),
        ];
        let name = if truthy(&p["plan_name"]) {
            p["plan_name"].clone()
        } else {
            json!("")
        };
        if !name.as_str().is_some_and(|s| {
            s.trim() == s && s.encode_utf16().count() <= 50 && !s.chars().any(|c| (c as u32) < 32)
        }) {
            return Err(err("计划名称无效。"));
        }
        if truthy(&name) {
            fields.push(("plan_name", text(&name).into()));
        }
        let auto = p["auto_accounts"] == true;
        let mut switches = vec![("auto_accounts", auto), ("auto_budget", false)];
        switches.extend(options(p)?);
        let (actors, scope) = self.roster(&ids)?;
        let mut issues = vec![];
        let mut locked = vec![];
        let mut filled = vec!["商品 ID", "抖音号"];
        for &(key, desired) in &switches {
            if key == "auto_accounts" && auto && scope != "existing_only" {
                issues.push("达人联投未明确仅使用已有授权。".into());
                continue;
            }
            let changed = self.set_switch(key, desired)?;
            if truthy(&changed["disabled"])
                && ["commission", "smart_coupon", "aigc_creative"].contains(&key)
            {
                locked.push((key, desired));
            } else if !truthy(&changed["ok"]) {
                issues.push(format!("无法唯一核实「{}」开关。", label(key)));
            }
        }
        for (key, value) in &fields {
            if !truthy(&self.op("field", json!({"key":key,"val":value}))?["ok"]) {
                issues.push(format!("专用草稿缺少可编辑的{}控件。", label(key)));
            }
        }
        self.verify_roster(&ids)?;
        for (key, desired) in locked {
            let changed = self.set_switch(key, desired)?;
            if truthy(&changed["disabled"]) {
                return Err(issue(format!(
                    "千川已将本款所选抖音号的「{}」锁定为{}，本次要求{}。",
                    label(key),
                    if truthy(&changed["previous"]) {
                        "开启"
                    } else {
                        "关闭"
                    },
                    if desired { "开启" } else { "关闭" }
                )));
            }
            if !truthy(&changed["ok"]) {
                issues.push(format!("无法唯一核实「{}」开关。", label(key)));
            }
        }
        let add = p["include_videos"] == true;
        let inspect =
            add || truthy(&p["check_video_availability"]) || truthy(&p["pause_when_empty"]);
        let mut results = vec![];
        if inspect {
            for a in &actors {
                match super::materials::Materials::new(self, a, &actors)?.videos(add, None) {
                    Ok(v) => results.push(v),
                    Err(e) if e.evidence["local_material_error"] == true => {
                        issues.push(e.message.clone());
                        results.push(json!({"account_id":a["id"],"count":null,"added":null,"status":"unchecked","message":e.message}));
                    }
                    Err(e) => return Err(e),
                }
            }
        } else {
            results=actors.iter().map(|a|json!({"account_id":a["id"],"count":null,"added":0,"status":"not_requested"})).collect();
        }
        let observed = self.op("settings", json!({}))?;
        let checks: Vec<_> = fields
            .iter()
            .map(|(k, v)| {
                (
                    *k,
                    if *k == "plan_name" {
                        observed[k] == *v
                    } else {
                        number(&observed[k]) == number(&json!(v))
                    },
                )
            })
            .collect();
        filled.extend(checks.iter().filter(|(_, ok)| *ok).map(|(k, _)| label(k)));
        let mut settings = json!({});
        for k in [
            "auto_accounts",
            "auto_budget",
            "commission",
            "smart_coupon",
            "aigc_creative",
            "timing",
            "smart_assets_required",
        ] {
            settings[k] = observed[k].clone();
        }
        settings["auto_authorization_scope"] = json!(scope);
        let mut videos_ok = inspect
            && results.len() == actors.len()
            && results.iter().zip(&actors).all(|(r, a)| {
                r["account_id"] == a["id"]
                    && r["count"].as_u64().is_some()
                    && r["added"].as_u64().is_some()
                    && r["added"] == if add { r["count"].clone() } else { json!(0) }
            });
        if auto
            && truthy(&p["pause_when_empty"])
            && !results
                .iter()
                .any(|r| r["count"].as_i64().is_some_and(|n| n > 0))
        {
            videos_ok = false;
            issues.push("达人联投的扩展账号尚未核对，无法登记无素材暂停。".into());
        }
        let complete = issues.is_empty()
            && checks.iter().all(|(_, ok)| *ok)
            && switches
                .iter()
                .all(|(k, v)| observed[k].as_bool() == Some(*v))
            && (!inspect || videos_ok);
        let total: i64 = results.iter().filter_map(|r| r["added"].as_i64()).sum();
        let staged =
            complete && truthy(&name) && observed["material_count"].as_i64() == Some(total);
        let incomplete = fields.iter().any(|(k, _)| observed[k].is_null())
            || switches.iter().any(|(k, _)| observed[k].is_null())
            || observed["material_count"].is_null()
            || ["budget", "roi"]
                .iter()
                .any(|k| number(&observed[k]).is_none())
            || truthy(&name) && !truthy(&observed["plan_name"])
            || inspect
                && results
                    .iter()
                    .any(|r| r["count"].as_i64().is_none() || r["added"].as_i64().is_none());
        if !complete && issues.is_empty() {
            issues.push("专用草稿未回显本次请求的全部设置。".into());
        }
        Ok(
            json!({"stage":if complete{"filled"}else{"manual"},"staged":staged,"read_incomplete":incomplete,"product_id":self.pid,"account_id":self.page.account,"budget":observed["budget"],"roi":observed["roi"],"plan_name":observed["plan_name"],"budget_verified":checks[0].1,"roi_verified":checks[1].1,"include_videos":add,"accounts":actors,"author_ids":ids,"selected_accounts":ids,"mall_badged_author_ids":actors.iter().filter(|a|truthy(&a["mall"])).map(|a|a["id"].clone()).collect::<Vec<_>>(),"settings":settings,"filled":filled,"video_results":results,"video_matches":results,"all_videos_verified":videos_ok,"videos_complete":videos_ok,"video_scope":"selected_author_ids","message":if issues.is_empty(){"已在工具箱专用草稿逐项回读。".into()}else{issues.join(" ")}}),
        )
    }

    fn success_ids(&self, request: &Value) -> Result<BTreeSet<String>> {
        let address = self.page.url()?;
        let Ok(url) = Url::parse(&address) else {
            return Ok(BTreeSet::new());
        };
        let path = url.path().trim_end_matches('/');
        let owners: Vec<_> = url.query_pairs().filter(|(k, _)| k == "aavid").collect();
        if !trusted(&address, "qianchuan")
            || owner(&address) != self.page.account
            || owners.len() != 1
            || owners[0].1 != self.page.account
            || ![PRODUCT, PLANS].contains(&path)
            || url.fragment().is_some_and(|s| {
                !s.is_empty() && (path != PLANS || s != "?overallPromViewTab=plan")
            })
        {
            return Ok(BTreeSet::new());
        }
        let messages = self.page.evaluate(
            include_str!("receipts.js"),
            json!({"op":"draft_success","account":self.page.account}),
        )?;
        if self.page.url()? != address {
            return Ok(BTreeSet::new());
        }
        Ok(array(&messages)
            .iter()
            .filter_map(|words| super::receipt_view::success_id(words, request))
            .collect())
    }

    fn publish_once(
        &mut self,
        request: &Value,
        exact: &Value,
        before: &BTreeSet<String>,
        token: &str,
        note: &dyn Fn(&str) -> Result<()>,
    ) -> Result<Option<String>> {
        let allowed = request["accept_delivery_conflicts"] == true;
        let document = self.page.url()?;
        if !truthy(
            &self.op(
                "publish",
                json!({"exact":exact,"attempt":token,"allowed":allowed}),
            )?["issued"],
        ) {
            return Err(err("专用草稿未能回读发布响应。"));
        }
        note("primary_dispatched")?;
        match self.delivery_receipt(request, before, &document, token, allowed, note) {
            // NativeHost tags document transitions; a lost response never re-enters publish.
            Err(e) if e.executed.is_some() => {
                note("receipt_navigation")?;
                Ok(None)
            }
            result => result,
        }
    }

    fn delivery_receipt(
        &mut self,
        request: &Value,
        before: &BTreeSet<String>,
        document: &str,
        token: &str,
        allowed: bool,
        note: &dyn Fn(&str) -> Result<()>,
    ) -> Result<Option<String>> {
        let clock = &self.page.session.clock;
        let mut deadline = clock.mono() + 5.0;
        let mut action = "";
        let mut cancelled_at = None;
        while clock.mono() < deadline {
            let observed = self.success_ids(request)?;
            let fresh: Vec<_> = observed.difference(before).cloned().collect();
            if !fresh.is_empty() {
                note(if fresh.len() == 1 {
                    "receipt_verified"
                } else {
                    "receipt_multiple"
                })?;
                return Ok(if fresh.len() == 1 {
                    Some(fresh[0].clone())
                } else {
                    None
                });
            }
            if self.page.url()? == document && action != "confirmed" {
                let op = if action == "cancelled" {
                    "delivery_cancelled"
                } else {
                    "delivery_probe"
                };
                // Original catches SessionError only for probing, not the mutating action.
                let probe = self.op(op, json!({"attempt":token}));
                let state = probe.as_ref().map_or("unknown", |v| text(&v["state"]));
                if action == "cancelled" {
                    if state == "cancelled" {
                        if let Some(at) = cancelled_at {
                            if clock.mono() - at >= 0.2
                                && self
                                    .success_ids(request)?
                                    .difference(before)
                                    .next()
                                    .is_none()
                                && self.page.url()? == document
                            {
                                note("conflict_cancelled")?;
                                let mut e = err(
                                    "千川提示发布可能删除互斥的全域计划，并终止不可恢复的小店随心推订单。已取消本次确认并回读原草稿。",
                                );
                                e.evidence = Box::new(json!({"delivery_conflict_cancelled":true}));
                                return Err(e);
                            }
                        } else {
                            cancelled_at = Some(clock.mono());
                        }
                    } else {
                        cancelled_at = None;
                    }
                } else if state == "conflict" {
                    note("conflict_detected")?;
                    let selected = if allowed {
                        "delivery_confirm"
                    } else {
                        "delivery_cancel"
                    };
                    if self.op(selected, json!({"attempt":token,"allowed":allowed}))?["state"]
                        != "dispatched"
                    {
                        note("confirmation_unverified")?;
                        return Ok(None);
                    }
                    action = if allowed { "confirmed" } else { "cancelled" };
                    if allowed {
                        note("conflict_confirmed")?;
                    }
                    deadline = clock.mono() + 5.0;
                }
            }
            clock.sleep(0.12);
        }
        note(if action == "confirmed" {
            "receipt_timeout"
        } else {
            "confirmation_unverified"
        })?;
        Ok(None)
    }
}
impl Session {
    pub fn verify_saved_batch_owner(self: &Arc<Self>, owner: &str) -> Result<String> {
        self.with_page(PLANS, Some(owner), |page| Ok(page.account.clone()))
    }
    /// The caller commits its claim before invoking submit. No editor operation may
    /// run in that transaction. Both preparation and submission use this same lease.
    pub fn with_batch_draft<T>(
        self: &Arc<Self>,
        request: &Value,
        token: &str,
        write: &dyn Fn() -> Result<()>,
        note: &dyn Fn(&str) -> Result<()>,
        f: impl FnOnce(&Value, &mut dyn FnMut() -> Result<Option<String>>) -> Result<T>,
    ) -> Result<T> {
        // The host additionally checks before opening Store/run/attempt/claim.
        write()?;
        if !regex(r"^[0-9a-f]{32}$").is_match(token) {
            return Err(err("本次发布标记无效，请重新核对草稿。"));
        }
        let pid = text(&request["product_id"]);
        self.with_business(
            Purpose::Draft,
            pid,
            request["expected_account_id"].as_str(),
            |page| {
                let mut draft = Draft::new(page, pid, write);
                let proof = draft.prepare(request)?;
                let exact = draft.ready(request, &proof)?;
                let before = draft.success_ids(request)?;
                let mut invoked = false;
                let mut submit = || {
                    if invoked {
                        return Err(err("本款已经请求发布，请核对回执。"));
                    }
                    invoked = true;
                    draft.publish_once(request, &exact, &before, token, note)
                };
                f(&proof, &mut submit)
            },
        )
    }
    pub fn verify_form(
        self: &Arc<Self>,
        request: &Value,
        proof: &Value,
        write: &dyn Fn() -> Result<()>,
    ) -> Result<Value> {
        let pid = text(&request["product_id"]);
        self.with_business(
            Purpose::Draft,
            pid,
            request["expected_account_id"].as_str(),
            |page| Draft::new(page, pid, write).ready(request, proof),
        )
    }
    pub fn prepare_form(
        self: &Arc<Self>,
        payload: &Value,
        write: &dyn Fn() -> Result<()>,
    ) -> Result<Value> {
        if !payload.is_object() {
            return Err(err("商品乘方辅助填写参数无效。"));
        }
        let pid = if truthy(&payload["product_id"]) {
            pystr(&payload["product_id"])
        } else {
            String::new()
        };
        if !valid_id(&pid) {
            return Err(err("请先选择一个有完整商品 ID 的在售商品。"));
        }
        let phase = if truthy(&payload["phase"]) {
            text(&payload["phase"])
        } else {
            "accounts"
        };
        if !["accounts", "apply"].contains(&phase) {
            return Err(err("未知的草稿操作。"));
        }
        self.with_business(
            Purpose::Draft,
            &pid,
            payload["expected_account_id"].as_str(),
            |page| {
                let mut draft = Draft::new(page, &pid, write);
                draft.guard()?;
                if phase == "accounts" {
                    let mut r = draft.picker()?.read()?;
                    r["stage"] = json!("accounts");
                    r["staged"] = json!(false);
                    r["filled"] = json!(["商品 ID"]);
                    Ok(r)
                } else {
                    draft.prepare(payload)
                }
            },
        )
    }
}

#[cfg(all(test, feature = "test-doubles"))]
#[path = "draft_tests.rs"]
mod tests;

#[cfg(all(test, feature = "test-doubles"))]
mod batch_tests {
    use super::*;
    fn fixture(
        ops: Value,
    ) -> (
        tempfile::TempDir,
        Arc<Session>,
        Arc<crate::test_doubles::Fake>,
    ) {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("verified.json"),
            br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000}}"#,
        )
        .unwrap();
        let (factory, clock, host) = crate::test_doubles::fixture(json!({"ops":ops}));
        let session = Session::new(root.path().into(), factory, clock);
        (root, session, host)
    }
    fn count(host: &crate::test_doubles::Fake, op: &str) -> usize {
        host.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r[0] == "evaluate" && r[2]["op"] == op)
            .count()
    }
    #[test]
    fn r17d_original_publish_probe() {
        let path = std::env::var_os("R17D_PUBLISH_CASES").map(std::path::PathBuf::from);
        let cases: Value =
            serde_json::from_str(include_str!("../../../migration/r17/d/publish-cases.json"))
                .unwrap();
        let expected: Value = serde_json::from_str(include_str!(
            "../../../migration/r17/d/publish-results.json"
        ))
        .unwrap();
        let mut results = vec![];
        for case in array(&cases) {
            let (_root, s, host) = fixture(case["ops"].clone());
            let notes = Mutex::new(vec![]);
            let result = s.with_business(Purpose::Draft, "100002", None, |page| {
                Draft::new(page, "100002", &|| Ok(())).publish_once(
                    &case["request"],
                    &case["exact"],
                    &array(&case["before"])
                        .iter()
                        .map(|v| text(v).to_owned())
                        .collect(),
                    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    &|code| {
                        notes.lock().unwrap().push(code.to_owned());
                        Ok(())
                    },
                )
            });
            let reply = match result {
                Ok(plan) => json!({"ok":true,"plan":plan}),
                Err(e) => {
                    json!({"ok":false,"error":e.message,"not_submitted":e.evidence["delivery_conflict_cancelled"]==true})
                }
            };
            let calls: Vec<_> = host
                .calls
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r[0] == "evaluate" && r[2].get("op").is_some())
                .map(|r| {
                    let mut args = r[2].clone();
                    for key in ["pid", "account", "closed"] {
                        args.as_object_mut().unwrap().remove(key);
                    }
                    args
                })
                .collect();
            s.close();
            results.push(json!({"name":case["name"],"reply":reply,"events":*notes.lock().unwrap(),"calls":calls}));
        }
        for (actual, reference) in results.iter().zip(array(&expected["cases"])) {
            assert_eq!(actual, &reference["original"], "{}", actual["name"]);
        }
        assert_eq!(results.len(), array(&expected["cases"]).len());
        if let Some(path) = path {
            std::fs::write(
                path.with_extension("rust.json"),
                serde_json::to_vec_pretty(&results).unwrap(),
            )
            .unwrap();
        }
    }
    #[test]
    fn batch_write_denied_before_host_factory_and_before_each_mutating_button() {
        let (_root, s, host) = fixture(json!({}));
        let deny = || Err(err("当前版本未开启千川写入操作。"));
        let result = s.with_batch_draft(
            &json!({}),
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            &deny,
            &|_| Ok(()),
            |_, _| -> Result<()> { panic!("no claim callback") },
        );
        assert_eq!(result.unwrap_err().message, "当前版本未开启千川写入操作。");
        assert!(host.calls.lock().unwrap().is_empty());
        s.with_business(Purpose::Draft, "100002", None, |page| {
            let mut draft = Draft::new(page, "100002", &deny);
            for op in ["publish", "delivery_confirm"] {
                assert_eq!(
                    draft.op(op, json!({})).unwrap_err().message,
                    "当前版本未开启千川写入操作。"
                );
                assert_eq!(count(&host, op), 0);
            }
            Ok(())
        })
        .unwrap();
        s.close();
    }
    #[test]
    fn batch_cancel_requires_stable_original_draft_and_timeout_never_retries() {
        for (allowed, stable) in [(false, true), (false, false), (true, false)] {
            let (_root, s, host) = fixture(json!({
                "draft:publish":[{"issued":true}],"unknown:draft_success":[[]],
                "draft:delivery_probe":[{"state":"conflict"}],
                "draft:delivery_cancel":[{"state":"dispatched"}],
                "draft:delivery_confirm":[{"state":"dispatched"}],
                "draft:delivery_cancelled":[{"state":if stable {"cancelled"}else{"unknown"}}]
            }));
            let notes = Mutex::new(Vec::<String>::new());
            let result = s.with_business(Purpose::Draft, "100002", None, |page| {
                Draft::new(page, "100002", &|| Ok(())).publish_once(
                    &json!({"plan_name":"synthetic","product_id":"100002","accept_delivery_conflicts":allowed}),
                    &json!({}), &BTreeSet::new(), "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    &|code| {notes.lock().unwrap().push(code.into());Ok(())})
            });
            assert_eq!(count(&host, "publish"), 1);
            assert_eq!(count(&host, "delivery_confirm"), usize::from(allowed));
            assert_eq!(count(&host, "delivery_cancel"), usize::from(!allowed));
            if stable {
                assert_eq!(
                    result.unwrap_err().evidence["delivery_conflict_cancelled"],
                    true
                );
                assert_eq!(
                    *notes.lock().unwrap(),
                    [
                        "primary_dispatched",
                        "conflict_detected",
                        "conflict_cancelled"
                    ]
                );
            } else {
                assert_eq!(result.unwrap(), None);
                assert_eq!(
                    notes.lock().unwrap().last().unwrap(),
                    if allowed {
                        "receipt_timeout"
                    } else {
                        "confirmation_unverified"
                    }
                );
            }
            s.close();
        }
    }
    #[test]
    fn batch_success_requires_labelled_unique_new_id_and_revocation_prevents_publish() {
        let request = json!({"plan_name":"synthetic","product_id":"100002"});
        let words = json!([
            "发布成功",
            "计划名称：synthetic",
            "商品 ID：100002",
            "计划 ID：300001"
        ]);
        assert_eq!(
            super::super::receipt_view::success_id(&words, &request),
            Some("300001".into())
        );
        for (key, value) in [("plan_name", "other"), ("product_id", "100003")] {
            let mut wrong = request.clone();
            wrong[key] = json!(value);
            assert_eq!(super::super::receipt_view::success_id(&words, &wrong), None);
        }
        let (_root, s, host) =
            fixture(json!({"draft:publish":[{"issued":true}],"unknown:draft_success":[[words]]}));
        let outcome = s.with_business(Purpose::Draft, "100002", None, |page| {
            let mut d = Draft::new(page, "100002", &|| Ok(()));
            let result = d.publish_once(
                &request,
                &json!({}),
                &BTreeSet::new(),
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                &|_| Ok(()),
            )?;
            assert_eq!(result.as_deref(), Some("300001"));
            s.close();
            assert!(d.op("publish", json!({})).is_err());
            Ok(())
        });
        assert_eq!(outcome.unwrap_err().code, "login_verification");
        assert_eq!(count(&host, "publish"), 1);
    }
    fn native_parameters() -> std::result::Result<(std::path::PathBuf, u16, u16), String> {
        let root = std::env::var_os("R17D_NATIVE_ROOT")
            .map(std::path::PathBuf::from)
            .ok_or("private root required")?;
        let port = |name: &str| {
            std::env::var(name)
                .ok()
                .and_then(|v| v.parse::<u16>().ok())
                .filter(|p| *p > 0)
                .ok_or_else(|| format!("matching offline {name} required"))
        };
        let proxy = port("R15A_AUDIT_PROXY_PORT")?;
        let fixture = port("R15A_FIXTURE_PORT")?;
        Ok((root, proxy, fixture))
    }
    fn native_check(host: &dyn Host, slot: &str) -> Result<Value> {
        let v=host.call("evaluate",slot,&json!({"function":"()=>({tauri:typeof window.__TAURI_INTERNALS__,bridge:typeof window.__TAURI__,bridge_call:typeof window.bridge_call,pywebview:typeof window.pywebview,notices:window.__r17dNotices||0})","args":null}))?;
        for key in ["tauri", "bridge", "bridge_call", "pywebview"] {
            assert_eq!(v[key], "undefined", "{slot} {key}");
        }
        assert_eq!(v["notices"], 0);
        Ok(v)
    }
    fn native_denied(host: &dyn Host, slot: &str) -> Result<Value> {
        let target = "about:blank#r17d-external-denied";
        assert!(!crate::native::allowed(target));
        let address = host.call("url", slot, &Value::Null)?;
        let before = host.call("audit", slot, &Value::Null)?;
        host.call("evaluate",slot,&json!({"function":"url=>{setTimeout(()=>location.assign(url),0);return true}","args":target}))?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let after = loop {
            let a = host.call("audit", slot, &Value::Null)?;
            if a["events"]["navigation_denied"].as_u64().unwrap_or(0)
                > before["events"]["navigation_denied"].as_u64().unwrap_or(0)
            {
                break a;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert_eq!(host.call("url", slot, &Value::Null)?, address);
        assert_eq!(after["visible"], false);
        Ok(
            json!({"denied_before":before["events"]["navigation_denied"],"denied_after":after["events"]["navigation_denied"],"address_unchanged":true,"ipc":native_check(host,slot)?}),
        )
    }
    #[test]
    fn r17d_native_batch_probe() {
        if std::env::var("R17D_NATIVE_RUN").ok().as_deref() != Some("1") {
            // Default feature runs test the preflight, without constructing a host.
            assert!(native_parameters().is_err());
            return;
        }
        let (root, proxy, fixture) = native_parameters().expect("forced offline probe parameters");
        let evidence=crate::offline::probe_with(&root,proxy,fixture,|s|{
            s.finish("qianchuan")?;let host=s.browser()?;let allow=||Ok(());
            let initial=s.with_business(Purpose::Draft,"100002",Some("100001"),|page|native_check(host.as_ref(),page.slot))?;
            let request=json!({"phase":"apply","product_id":"100002","expected_account_id":"100001","plan_name":"合成计划","account_ids":["sample_a"],"budget":"100","roi":"2","auto_accounts":false,"include_videos":false,"pause_when_empty":true,"commission":false,"smart_coupon":false,"accept_delivery_conflicts":false});
            let notes=Mutex::new(vec![]);let mut callbacks=0;
            let publication=s.with_batch_draft(&request,"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",&allow,&|code|{notes.lock().unwrap().push(code.to_owned());Ok(())},|proof,submit|{
                assert!(batch_proof_matches(&request,proof)?);callbacks+=1;
                let prepared=native_check(host.as_ref(),"business-draft")?;let official=submit()?;assert_eq!(official.as_deref(),Some("200002"));assert!(submit().is_err());
                let after=native_check(host.as_ref(),"business-draft")?;let denied=native_denied(host.as_ref(),"business-draft")?;
                Ok(json!({"proof":proof,"official_id":official,"prepared":prepared,"after":after,"denied":denied}))
            })?;assert_eq!(callbacks,1);
            let editor=s.with_business(Purpose::Editor,"100002",Some("100001"),|page|{let initial=native_check(host.as_ref(),page.slot)?;let denied=native_denied(host.as_ref(),page.slot)?;Ok(json!({"initial":initial,"denied":denied}))})?;
            let rec=json!({"account":"100001","product":"100002","name":"合成计划","plan":"200002","authors":["sample_a"],"named":true,"created":s.clock.wall(),"official_id":"200002"});
            let receipts=s.with_batch_receipts(|view|{
                let found=view.locate(&rec)?;assert_eq!(found["id"],"200002");
                let fresh=view.verify_empty(&rec,"200002")?;assert_eq!(fresh["id"],"200002");assert_eq!(fresh["submission_verified"],true);
                let before=native_check(host.as_ref(),"worker")?;view.pause_verified(&rec,"200002",false,fresh.get("signature"))?;let paused=view.locate(&rec)?;assert_eq!(paused["state"],"paused");
                let after=native_check(host.as_ref(),"worker")?;let denied=native_denied(host.as_ref(),"worker")?;Ok(json!({"found":found,"fresh":fresh,"paused":paused,"before":before,"after":after,"denied":denied}))
            })?;
            let notices=std::fs::read_to_string(root.join("r15a-notices.jsonl")).unwrap_or_default();assert!(notices.is_empty());
            Ok(json!({"initial":initial,"publication":publication,"editor":editor,"receipts":receipts,"events":*notes.lock().unwrap(),"callbacks":callbacks,"notifications":0}))
        }).unwrap();
        println!("{evidence}");
    }
}
