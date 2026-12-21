//! Additive editing on the existing Session's fixed business-editor lease.
//! A formal receipt always uses the independent disposable worker.
use super::{
    account_reader::Picker,
    draft::Draft,
    materials::Materials,
    plan_reader::{array, err, regex, text},
    reader_page::ReaderPage,
    *,
};
use std::collections::BTreeSet;
const KEYS: [&str; 5] = [
    "advertiser_id",
    "plan_id",
    "product_id",
    "source_account_id",
    "target_account_id",
];
pub trait Editor {
    fn has_open_editor(&self, request: &Value) -> bool;
    fn is_same_preview(&self, request: &Value, proof: &Value) -> bool;
    fn needs_add(&self, request: &Value) -> Result<bool>;
    fn prepare(&self, request: &Value) -> Result<Value>;
    fn confirm(
        &self,
        request: &Value,
        proof: &Value,
        before: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Value>;
    fn inspect_saved(&self, request: &Value, proof: &Value) -> Result<Value>;
}
pub fn identity(raw: &Value) -> Result<Value> {
    if !raw.is_object() {
        return Err(err("现有计划补号请求无效。"));
    }
    let mut out = json!({});
    for key in KEYS {
        let v = if key == "advertiser_id" && !truthy(&raw[key]) {
            if truthy(&raw["account_id"]) {
                &raw["account_id"]
            } else {
                &raw["expected_account_id"]
            }
        } else {
            &raw[key]
        };
        out[key] = json!(if truthy(v) {
            draft::pystr(v)
        } else {
            String::new()
        });
    }
    if KEYS[..3].iter().any(|k| !valid_id(text(&out[k]))) {
        return Err(err("请提供广告账户、计划和商品的完整 ID。"));
    }
    if KEYS[3..]
        .iter()
        .any(|k| !regex(r"^[\w.\-]{1,80}$").is_match(text(&out[k])))
        || out[KEYS[3]] == out[KEYS[4]]
    {
        return Err(err("原抖音号与待补抖音号须为两个不同的完整抖音号。"));
    }
    Ok(out)
}
pub fn edit_url(address: &str, ident: &Value) -> bool {
    let Ok(u) = Url::parse(address) else {
        return false;
    };
    if !trusted(address, "qianchuan")
        || ![
            PLANS,
            "/edit-ad/overall-product",
            "/overall-product/edit",
            PRODUCT,
        ]
        .contains(&u.path().trim_end_matches('/'))
    {
        return false;
    }
    let pairs: Vec<_> = u
        .query_pairs()
        .chain(url::form_urlencoded::parse(
            u.fragment()
                .unwrap_or_default()
                .trim_start_matches('?')
                .as_bytes(),
        ))
        .collect();
    if pairs.iter().any(|(k, v)| {
        regex("(?i)copy|clone|draft|template").is_match(k)
            || ["copy", "clone", "create", "new", "duplicate", "draft"]
                .contains(&v.to_lowercase().as_str())
    }) {
        return false;
    }
    let values = |keys: &[&str]| -> Vec<&str> {
        pairs
            .iter()
            .filter(|(k, _)| keys.contains(&k.as_ref()))
            .map(|(_, v)| v.as_ref())
            .collect()
    };
    values(&["aavid", "advertiser_id"]) == [text(&ident["advertiser_id"])]
        && values(&["adId", "ad_id", "planId", "plan_id"]) == [text(&ident["plan_id"])]
}
pub fn changes(before: &Value, ident: &Value, available: &Value) -> Result<(Value, Value)> {
    let (pid, src, dst) = (
        text(&ident["product_id"]),
        text(&ident["source_account_id"]),
        text(&ident["target_account_id"]),
    );
    if !before.is_object()
        || !["active", "paused"].contains(&text(&before["state"]))
        || !truthy(&before["settings"])
        || before["products"].get(pid).is_none()
    {
        return Err(err("未能核对原计划的投放状态、设置或指定商品。"));
    }
    if before["products"][pid].get(src).is_none() {
        return Err(err("指定原抖音号未在该商品的现有计划中核实。"));
    }
    let ids: BTreeSet<_> = array(available).iter().filter_map(Value::as_str).collect();
    if !available.is_array()
        || ids.len() != array(available).len()
        || ids.iter().any(|s| !valid_id(s))
    {
        return Err(err("目标号的主页作品身份或总数不完整。"));
    }
    let mut expected = before.clone();
    if expected["products"][pid].get(dst).is_none() {
        expected["products"][pid][dst] = json!({"videos":[],"images":[],"posts":[],"titles":[]});
    }
    let item = &mut expected["products"][pid][dst];
    let old: BTreeSet<_> = array(&item["videos"])
        .iter()
        .map(|s| text(s).to_owned())
        .collect();
    let added: Vec<_> = ids
        .iter()
        .filter(|s| !old.contains(**s))
        .map(|s| (*s).to_owned())
        .collect();
    item["videos"] = json!(
        old.into_iter()
            .chain(added.clone())
            .collect::<BTreeSet<_>>()
    );
    if ["videos", "images", "posts"]
        .iter()
        .map(|k| array(&item[k]).len())
        .sum::<usize>()
        > 500
    {
        return Err(err("追加后的单商品账号素材超过 500 条。"));
    }
    let total = expected["products"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.values())
        .flat_map(|m| m.as_object().into_iter().flat_map(|m| m.values()))
        .map(|row| {
            ["videos", "images", "posts"]
                .iter()
                .map(|k| array(&row[k]).len())
                .sum::<usize>()
        })
        .sum::<usize>();
    if total > 3000 {
        return Err(err("追加后计划素材超过 3000 条。"));
    }
    Ok((expected, json!(added)))
}
pub fn proof(request: &Value, p: &Value) -> Result<(Value, Value)> {
    let ident = identity(request)?;
    if !p.is_object() || KEYS.iter().any(|k| ident[k] != p[k]) {
        return Err(err("补号请求与原预览身份不一致。"));
    }
    let (after, added) = changes(&p["before"], &ident, &p["available_video_ids"])?;
    let present = p["before"]["products"][text(&ident["product_id"])]
        .get(text(&ident["target_account_id"]))
        .is_some();
    if after != p["after"]
        || added != p["added_video_ids"]
        || p["already_present"] != present
        || p["video_count"] != array(&p["available_video_ids"]).len()
        || p["no_changes"] != (present && array(&added).is_empty())
    {
        return Err(err("原预览的追加范围或作品证据不一致。"));
    }
    Ok((ident, after))
}
fn reply(status: &str, message: impl Into<String>, confirmed: bool) -> Value {
    json!({"status":status,"message":message.into(),"confirmed":confirmed})
}
fn transition(e: &Error) -> bool {
    e.kind.is_empty() && e.code == "page_loading"
}
struct Dom<'a, 's> {
    page: &'a ReaderPage<'s>,
    ident: Value,
    entered: bool,
    list_state: Value,
    write: &'a dyn Fn() -> Result<()>,
}
impl<'a, 's> Dom<'a, 's> {
    fn new(
        page: &'a ReaderPage<'s>,
        ident: &Value,
        mode: &str,
        write: &'a dyn Fn() -> Result<()>,
    ) -> Result<Self> {
        let mut d = Self {
            page,
            ident: ident.clone(),
            entered: false,
            list_state: json!([]),
            write,
        };
        if d.is_editor(true)? {
            if mode == "fresh_read" {
                return Err(err("已打开的未保存编辑页不能用作正式回执。"));
            }
        } else if ["enter", "fresh_read"].contains(&mode) {
            d.enter()?;
        } else {
            return Err(err("专用窗口中未找到当前计划的原编辑草稿。"));
        }
        Ok(d)
    }
    fn op(&self, op: &str, extra: Value, retry: bool) -> Result<Value> {
        let mut args = json!({"op":op,"account":self.ident["advertiser_id"],"plan":self.ident["plan_id"],"pid":self.ident["product_id"]});
        if let Some(extra) = extra.as_object() {
            args.as_object_mut().unwrap().extend(extra.clone());
        }
        let end = self.page.session.clock.mono() + 6.0;
        loop {
            match self
                .page
                .evaluate(include_str!("existing_editor.js"), args.clone())
            {
                Err(e)
                    if transition(&e)
                        && retry
                        && (e.executed == Some(false)
                            || [
                                "list",
                                "rowState",
                                "identity",
                                "signature",
                                "base",
                                "rosterOpen",
                                "read",
                            ]
                            .contains(&op)) =>
                {
                    if self.page.session.clock.mono() >= end {
                        let mut e = e;
                        e.message = "等待官方页面地址稳定超时，请重新核对该计划。".into();
                        e.code = "navigation_timeout".into();
                        return Err(e);
                    }
                    self.page.session.clock.sleep(0.2);
                }
                r => return r,
            }
        }
    }
    fn is_editor(&self, retry: bool) -> Result<bool> {
        let address = self.page.url()?;
        if !edit_url(&address, &self.ident) {
            return Ok(false);
        }
        let observed = self.op("identity", json!({}), retry)?;
        if !truthy(&observed) || self.page.url()? != address {
            return Ok(false);
        }
        let words = array(&observed["words"]);
        let buttons = array(&observed["buttons"]);
        let contains = |s: &str| words.contains(&json!(s)) || observed["title"] == s;
        let excluded = [
            "恢复上次草稿",
            "检测到未提交的草稿",
            "编辑ROI目标",
            "复制商品乘方计划",
            "新建商品乘方",
        ];
        if buttons
            .iter()
            .any(|s| ["发布计划", "创建计划", "复制计划并创建"].contains(&text(s)))
        {
            return Ok(false);
        }
        let named = [
            "编辑商品乘方",
            "编辑商品乘方计划",
            "修改商品乘方计划",
            "商品乘方计划编辑",
        ]
        .iter()
        .any(|s| contains(s))
            || words.contains(&json!("商品乘方"))
                && (words.contains(&json!("编辑计划")) || observed["title"] == "编辑计划");
        let mut plans = BTreeSet::new();
        for (i, word) in words.iter().enumerate() {
            let compact = text(word).replace(' ', "");
            if let Some(c) = regex(r"(?i)^计划ID[:：](\d+)$").captures(&compact) {
                plans.insert(c[1].to_owned());
            }
            if compact
                .trim_end_matches([':', '：'])
                .eq_ignore_ascii_case("计划id")
                && i + 1 < words.len()
                && valid_id(text(&words[i + 1]))
            {
                plans.insert(text(&words[i + 1]).to_owned());
            }
        }
        if named
            && plans == BTreeSet::from([text(&self.ident["plan_id"]).to_owned()])
            && buttons.iter().filter(|b| **b == "保存修改").count() == 1
            && !excluded.iter().any(|s| contains(s))
        {
            return Ok(true);
        }
        let u = Url::parse(&address).unwrap();
        let types: Vec<_> = u
            .query_pairs()
            .filter(|(k, _)| k == "type")
            .map(|(_, v)| v.into_owned())
            .collect();
        Ok(observed["formal"] == true
            && u.path().trim_end_matches('/') == PRODUCT
            && types == ["edit"]
            && buttons.iter().filter(|s| **s == "保存").count() == 1
            && !buttons.contains(&json!("保存修改"))
            && !excluded
                .iter()
                .filter(|s| **s != "编辑ROI目标")
                .any(|s| contains(s))
            && contains("商品乘方"))
    }
    fn guard(&self) -> Result<()> {
        if self.is_editor(true)? {
            Ok(())
        } else {
            Err(err(
                "专用编辑页的广告账户、计划 ID、编辑标题或保存控件无法核实。",
            ))
        }
    }
    fn act(&self, op: &str, extra: Value) -> Result<Value> {
        self.guard()?;
        if op == "save" || op == "closeRoster" && extra["confirm"] == true {
            (self.write)()?;
        }
        self.op(op, extra, true)
    }
    fn wait(
        &self,
        timeout: f64,
        message: &str,
        mut f: impl FnMut() -> Result<Value>,
    ) -> Result<Value> {
        let end = self.page.session.clock.mono() + timeout;
        while self.page.session.clock.mono() < end {
            let r = f()?;
            if truthy(&r) {
                return Ok(r);
            }
            self.page.session.clock.sleep(0.12);
        }
        Err(err(message))
    }
    fn list(&self, cmd: &str) -> Result<Value> {
        let address = self.page.url()?;
        let u = Url::parse(&address).map_err(|e| err(e.to_string()))?;
        if owner(&address) != self.ident["advertiser_id"]
            || u.path().trim_end_matches('/') != PLANS
            || regex(r"(?i)(?:^|&)(?:adId|planId|plan_id)=").is_match(u.query().unwrap_or_default())
        {
            return Err(err("请在专用窗口核对此账户的原计划列表。"));
        }
        self.op(cmd, json!({}), true)
    }
    fn enter(&mut self) -> Result<()> {
        let state = self.wait(6.0, "未能识别正式商品或计划视图。", || {
            let p = self.list("list")?;
            Ok(if truthy(&p["plan"]) || truthy(&p["product"]) {
                p
            } else {
                Value::Null
            })
        })?;
        if truthy(&state["product"]) {
            if !truthy(&self.list("planTab")?) {
                return Err(err("正式计划视图不可切换。"));
            }
            self.wait(6.0, "官方「计划视图」未打开。", || {
                Ok(self.list("list")?["plan"].clone())
            })?;
        }
        if !truthy(&self.list("list")?["row"]) {
            if !truthy(&self.list("find")?) {
                return Err(err("未能在专用官方计划列表搜索完整计划 ID。"));
            }
            self.wait(
                6.0,
                "该计划 ID 未出现在当前广告账户列表。",
                || Ok(self.list("list")?["row"].clone()),
            )?;
        }
        self.list_state = self.list("rowState")?;
        let clicked = match self.list("edit") {
            Err(e) if transition(&e) && e.executed.is_none() => true,
            r => truthy(&r?),
        };
        if !clicked {
            return Err(err("目标计划行的「编辑」入口或可编辑状态未能唯一核对。"));
        }
        let end = self.page.session.clock.mono() + 20.0;
        while self.page.session.clock.mono() < end {
            match self.is_editor(false) {
                Ok(true) => {
                    self.entered = true;
                    return Ok(());
                }
                Err(e) if !transition(&e) => return Err(e),
                _ => (),
            }
            self.page.session.clock.sleep(0.12);
        }
        Err(Error::new(
            "等待正式计划编辑页超时，尚未核实计划身份和保存控件。请重新核对回执。",
            "navigation_timeout",
            "",
        ))
    }
    fn core(b: &Value) -> Value {
        let mut values = json!({});
        for k in [
            "投放日预算",
            "综合营销ROI目标",
            "计划名称",
            "联盟合作达人自动投",
            "含达人佣金出价",
            "开启智能防停投",
        ] {
            if (k != "开启智能防停投" || b["formal"] != true)
                && let Some(v) = b["values"].get(k)
            {
                values[k] = v.clone();
            }
        }
        json!({"products":b["products"],"values":values})
    }
    fn base(&self) -> Result<Value> {
        let mut first = self.wait(
            15.0,
            "原计划的商品、设置或素材总数未完整公开，不能保存追加结果。",
            || self.act("base", json!({})),
        )?;
        let end = self.page.session.clock.mono() + 6.0;
        while self.page.session.clock.mono() < end {
            let second = self.act("base", json!({}))?;
            if truthy(&second) && Self::core(&second) == Self::core(&first) {
                return Ok(second);
            }
            if truthy(&second) {
                first = second;
            }
            self.page.session.clock.sleep(0.3);
        }
        Err(err("原计划内容尚未稳定，请重新核对。"))
    }
    fn main(&self, pid: &str) -> Result<Value> {
        let b = self.base()?;
        let ps: Vec<_> = array(&b["products"])
            .iter()
            .filter(|p| p["pid"] == pid)
            .collect();
        if ps.len() != 1 {
            return Err(err("原计划商品无法唯一核实。"));
        }
        Ok(ps[0].clone())
    }
    fn signature(&self) -> Result<Value> {
        self.page.check_cancelled()?;
        let hwnd =
            self.page
                .session
                .browser()?
                .call("editor_handle", self.page.slot, &Value::Null)?;
        Ok(json!([
            hwnd,
            self.ident["advertiser_id"],
            self.ident["plan_id"],
            self.act("signature", json!({}))?
        ]))
    }
    fn roster(
        &self,
        pid: &str,
        append: Option<&str>,
        previous: &BTreeSet<String>,
    ) -> Result<Vec<Value>> {
        if !truthy(&self.act("openRoster", json!({"pid":pid}))?) {
            return Err(err("未能打开该商品的抖音号管理窗。"));
        }
        let op = |cmd: &str| self.act(cmd, json!({"pid":pid}));
        let picker = Picker::with_operation(self.page, pid, &op);
        let read = || -> Result<Vec<Value>> {
            let p = picker.read()?;
            if p["accounts_complete"] != true {
                return Err(err(text(&p["message"])));
            }
            Ok(array(&p["accounts"]).to_vec())
        };
        let result = (|| {
            let rows = read()?;
            if let Some(target) = append {
                let originals: BTreeSet<_> = rows
                    .iter()
                    .filter(|r| r["selected"] == true)
                    .map(|r| text(&r["id"]).to_owned())
                    .collect();
                let target_row = rows.iter().find(|r| r["id"] == target);
                if originals != *previous
                    || !target_row.is_some_and(|r| r["selected"] != true && r["eligible"] == true)
                {
                    return Err(err("原勾选名单发生变化，或目标号的本商品授权未生效。"));
                }
                let mut current = picker.first()?;
                let mut seen = BTreeSet::new();
                while !array(&current["records"]).iter().any(|r| r["id"] == target) {
                    let handles: BTreeSet<_> = array(&current["records"])
                        .iter()
                        .map(|r| text(&r["id"]).to_owned())
                        .collect();
                    if handles.is_empty()
                        || !handles.is_disjoint(&seen)
                        || current["next"] != true
                        || !truthy(&op("nextAccounts")?)
                    {
                        return Err(err("未能重新定位该商品的目标抖音号。"));
                    }
                    seen.extend(handles);
                    current = self.wait(6.0, "抖音号分页没有刷新。", || {
                        let p = op("read")?;
                        Ok(
                            if !array(&p["records"]).is_empty()
                                && !seen.contains(text(&p["records"][0]["id"]))
                            {
                                p
                            } else {
                                Value::Null
                            },
                        )
                    })?;
                }
                if !truthy(&self.act(
                    "choose",
                    json!({"pid":pid,"handle":target,"previous":originals}),
                )?) {
                    return Err(err("目标号不可投或原勾选名单已变化。"));
                }
                self.wait(6.0, "目标抖音号的勾选状态尚未回显。", || {
                    let p = op("read")?;
                    Ok(json!(
                        p["selected"] == previous.len() + 1
                            && array(&p["records"]).iter().any(|r| r["id"] == target
                                && r["selected"] == true
                                && r["eligible"] == true)
                    ))
                })?;
                let after = read()?;
                let ids = |rs: &[Value]| {
                    rs.iter()
                        .map(|r| text(&r["id"]).to_owned())
                        .collect::<BTreeSet<_>>()
                };
                let selected: BTreeSet<_> = after
                    .iter()
                    .filter(|r| r["selected"] == true)
                    .map(|r| text(&r["id"]).to_owned())
                    .collect();
                if ids(&rows) != ids(&after)
                    || selected != originals.into_iter().chain([target.to_owned()]).collect()
                    || !after
                        .iter()
                        .any(|r| r["id"] == target && r["eligible"] == true)
                {
                    return Err(err("确认补号前，完整名单或该商品的授权与勾选结果已变化。"));
                }
            }
            if !truthy(&self.act("closeRoster", json!({"pid":pid,"confirm":append.is_some()}))?) {
                return Err(err("不能核对该商品账号选择器的确认控件。"));
            }
            self.wait(6.0, "账号选择器未关闭。", || {
                Ok(json!(!truthy(&self.act("rosterOpen", json!({}))?)))
            })?;
            Ok(rows.into_iter().filter(|r| r["selected"] == true).collect())
        })();
        if truthy(&self.act("rosterOpen", json!({}))?) {
            self.act("closeRoster", json!({"pid":pid,"confirm":false}))?;
        }
        result
    }
    fn with_material<T>(
        &self,
        pid: &str,
        author: &Value,
        authors: &[Value],
        f: impl FnOnce(&mut Materials<'_, '_, '_>) -> Result<T>,
    ) -> Result<T> {
        let mut carrier = Draft::new(self.page, pid, self.write);
        let guard = || self.guard();
        f(&mut Materials::in_editor(
            &mut carrier,
            author,
            authors,
            &guard,
        )?)
    }
    fn snapshot(&self) -> Result<Value> {
        let base = self.base()?;
        let values = &base["values"];
        let mut required = vec![
            "投放日预算",
            "综合营销ROI目标",
            "计划名称",
            "联盟合作达人自动投",
            "含达人佣金出价",
        ];
        if base["formal"] != true {
            required.push("开启智能防停投");
        }
        if required.iter().any(|k| values.get(k).is_none())
            || !truthy(&values["计划名称"]["value"])
            || ["投放日预算", "综合营销ROI目标"].iter().any(|k| {
                !regex(r"^[0-9]+(?:\.[0-9]+)?$").is_match(&draft::pystr(&values[k]["value"]))
            })
        {
            return Err(err(
                "原计划名称、日预算、ROI、达人联投、含佣及预算追加控件不能全部核实。",
            ));
        }
        let timing: Vec<_> = values
            .as_object()
            .into_iter()
            .flat_map(|m| m.iter())
            .filter(|(k, v)| {
                [
                    "从今日起长期投放",
                    "设置开始和结束日期",
                    "长期投放",
                    "长期",
                    "自定义时间",
                    "指定时间",
                    "设置结束日期",
                    "指定日期",
                ]
                .contains(&k.as_str())
                    && v["value"] == true
            })
            .map(|(k, _)| k.as_str())
            .collect();
        if timing.len() != 1 {
            return Err(err("不能识别原计划日期模式。"));
        }
        if !["从今日起长期投放", "长期投放", "长期"].contains(&timing[0])
            && ["请选择开始日期", "请选择结束日期"].iter().any(|k| {
                !regex(r"^\d{4}[-/]\d\d[-/]\d\d(?:\s+\d\d:\d\d(?::\d\d)?)?$")
                    .is_match(&draft::pystr(&values[k]["value"]))
            })
        {
            return Err(err("当前计划的起止日期不能完整核实。"));
        }
        let state = if truthy(&base["state"]) {
            &base["state"]
        } else if base["formal"] == true {
            &self.list_state
        } else {
            &Value::Null
        };
        let state = if array(state).len() == 1 {
            match text(&state[0]) {
                "投放中" | "计划投放中" => "active",
                "已暂停" | "计划暂停" | "暂停中" | "计划已暂停" => "paused",
                _ => "",
            }
        } else {
            ""
        };
        if state.is_empty() {
            return Err(err("原计划投放/暂停状态没有明确回显。"));
        }
        let mut products = json!({});
        for p in array(&base["products"]) {
            let pid = text(&p["pid"]);
            let authors = self.roster(pid, None, &BTreeSet::new())?;
            let mut materials = json!({});
            for author in &authors {
                materials[text(&author["id"])] =
                    self.with_material(pid, author, &authors, |m| m.assets())?;
            }
            let ms: Vec<_> = materials.as_object().unwrap().values().collect();
            if p["count"]
                != ms
                    .iter()
                    .map(|m| {
                        ["videos", "images", "posts"]
                            .iter()
                            .map(|k| array(&m[k]).len())
                            .sum::<usize>()
                    })
                    .sum::<usize>()
                || p["titles"] != ms.iter().map(|m| array(&m["titles"]).len()).sum::<usize>()
            {
                return Err(err("原计划各号素材分项与商品主表不一致。"));
            }
            products[pid] = materials;
        }
        if Self::core(&self.base()?) != Self::core(&base) {
            return Err(err("读取原计划时设置或商品已变化。"));
        }
        Ok(
            json!({"products":products,"settings":{"fields":values,"sections":base["sections"]},"state":state}),
        )
    }
    fn videos(
        &self,
        pid: &str,
        target: &str,
        add: bool,
        expected: Option<&BTreeSet<String>>,
    ) -> Result<Value> {
        let authors = self.roster(pid, None, &BTreeSet::new())?;
        let matches: Vec<_> = authors
            .iter()
            .filter(|a| a["id"] == target && a["eligible"] == true)
            .collect();
        if matches.len() != 1 {
            return Err(err("目标号在该商品下的授权不可核实。"));
        }
        self.with_material(pid, matches[0], &authors, |m| m.videos(add, expected))
    }
    fn save_button(&self) -> Result<Value> {
        if !truthy(&self.act("identity", json!({}))?["save_enabled"]) {
            return Err(err("当前已有计划的保存修改按钮不可用。"));
        }
        self.act("signature", json!({}))
    }
    fn save(&self, control: Value) -> Result<()> {
        if !truthy(&control)
            || self.save_button()? != control
            || !truthy(&self.act("save", json!({"signature":control}))?)
        {
            return Err(err("原计划保存控件或会话已发生变化。"));
        }
        Ok(())
    }
}
pub struct Existing<'a, 's> {
    page: &'a ReaderPage<'s>,
    write: &'a dyn Fn() -> Result<()>,
}
impl Existing<'_, '_> {
    fn formal<T>(&self, request: &Value, f: impl FnOnce(&Dom<'_, '_>) -> Result<T>) -> Result<T> {
        self.page
            .session
            .with_page(PLANS, Some(text(&request["advertiser_id"])), |page| {
                f(&Dom::new(page, request, "fresh_read", self.write)?)
            })
    }
}
impl Editor for Existing<'_, '_> {
    fn has_open_editor(&self, request: &Value) -> bool {
        identity(request)
            .and_then(|i| {
                Dom::new(self.page, &i, "current", self.write)?.main(text(&i["product_id"]))
            })
            .is_ok()
    }
    fn is_same_preview(&self, request: &Value, p: &Value) -> bool {
        (|| -> Result<bool> {
            let i = identity(request)?;
            if !p.is_object() || p["ready"] != true || KEYS.iter().any(|k| p[k] != i[k]) {
                return Ok(false);
            }
            let d = Dom::new(self.page, &i, "current", self.write)?;
            Ok(d.signature()? == p["editor"] && d.main(text(&i["product_id"])).is_ok())
        })()
        .unwrap_or(false)
    }
    fn needs_add(&self, request: &Value) -> Result<bool> {
        let i = identity(request)?;
        self.formal(&i, |d| {
            let s = d.snapshot()?;
            let target = &s["products"][text(&i["product_id"])][text(&i["target_account_id"])];
            if target.is_null() {
                return Ok(true);
            }
            let available = d.videos(
                text(&i["product_id"]),
                text(&i["target_account_id"]),
                false,
                None,
            )?;
            Ok(array(&available["video_ids"])
                .iter()
                .any(|v| !array(&target["videos"]).contains(v)))
        })
    }
    fn prepare(&self, request: &Value) -> Result<Value> {
        let i = identity(request)?;
        let mut p = i.clone();
        p.as_object_mut().unwrap().extend(json!({"ready":false,"no_changes":false,"already_present":false,"added_video_ids":[],"video_count":null}).as_object().unwrap().clone());
        let result = (|| {
            let d = Dom::new(self.page, &i, "enter", self.write)?;
            let s = d.act("identity", json!({}))?;
            if array(&s["words"])
                .iter()
                .any(|w| ["有未保存的修改", "草稿已恢复", "检测到未保存修改"].contains(&text(w)))
                || !(d.entered
                    || !truthy(&s["save_enabled"])
                    || array(&s["words"]).contains(&json!("无未保存修改")))
            {
                return Err(err(
                    "已打开的计划编辑页可能含其他未保存修改。请先完成或退出该页，再从计划列表核对。",
                ));
            }
            let signature = d.signature()?;
            let before = d.snapshot()?;
            let (pid, src, dst) = (
                text(&i["product_id"]),
                text(&i["source_account_id"]),
                text(&i["target_account_id"]),
            );
            if !["active", "paused"].contains(&text(&before["state"]))
                || before["products"][pid].get(src).is_none()
            {
                return Err(err("当前计划投放状态或该商品的原抖音号与请求不同。"));
            }
            let actors = before["products"][pid].as_object().unwrap();
            let present = actors.contains_key(dst);
            p["before"] = before.clone();
            p["already_present"] = json!(present);
            p["editor"] = signature.clone();
            if !present {
                d.roster(pid, Some(dst), &actors.keys().cloned().collect())?;
            }
            if d.snapshot()? != changes(&before, &i, &json!([]))?.0 {
                return Err(err("补号后页面自动改变了其它计划设置，不能保存。"));
            }
            let available = d.videos(pid, dst, false, None)?["video_ids"].clone();
            let (after, added) = changes(&before, &i, &available)?;
            let ids: BTreeSet<_> = array(&available)
                .iter()
                .map(|v| text(v).to_owned())
                .collect();
            p["after"] = after.clone();
            p["available_video_ids"] = json!(ids);
            p["video_count"] = json!(array(&available).len());
            p["added_video_ids"] = added.clone();
            p["no_changes"] = json!(present && array(&added).is_empty());
            if !array(&added).is_empty()
                && d.videos(pid, dst, true, Some(&ids))?["selected_ids"]
                    != after["products"][pid][dst]["videos"]
            {
                return Err(err("新增作品并集回读失败。"));
            }
            if d.signature()? != signature || d.snapshot()? != after {
                return Err(err(
                    "编辑页再次回读时，商品、各号素材或计划原设置与预览不一致。",
                ));
            }
            if p["no_changes"] == true {
                p["message"] = json!("该计划已包含目标抖音号及全部可选同商品主页视频。");
            } else {
                p["ready"] = json!(true);
                p["message"] = json!(format!(
                    "已核对未保存的修改。{}",
                    if array(&available).is_empty() {
                        "目标号没有可选同商品视频，只追加抖音号。".into()
                    } else {
                        format!("本次追加 {} 个作品。", array(&added).len())
                    }
                ));
            }
            Ok(())
        })();
        if let Err(e) = result {
            if e.evidence["write_denied"] == true {
                return Err(e);
            }
            p["ready"] = json!(false);
            p["no_changes"] = json!(false);
            p["message"] = json!(format!("{} 请检查未保存的编辑页。", e.message));
        }
        Ok(p)
    }
    fn confirm(
        &self,
        request: &Value,
        p: &Value,
        before: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Value> {
        let prepared = (|| {
            let (i, expected) = proof(request, p)?;
            if p["no_changes"] == true {
                return Ok(None);
            }
            if p["ready"] != true {
                return Err(err("当前预览不能保存，请重新核对。"));
            }
            let d = Dom::new(self.page, &i, "current", self.write)?;
            if d.signature()? != p["editor"] || d.snapshot()? != expected {
                return Err(err("未保存编辑页已切换，或当前数据与预览不符。"));
            }
            let mut available = array(
                &d.videos(
                    text(&i["product_id"]),
                    text(&i["target_account_id"]),
                    false,
                    None,
                )?["video_ids"],
            )
            .to_vec();
            available.sort_by(|a, b| text(a).cmp(text(b)));
            if json!(available) != p["available_video_ids"] {
                return Err(err("目标号现在可选的作品 ID 已变化，请重新准备。"));
            }
            if d.signature()? != p["editor"] || d.snapshot()? != expected {
                return Err(err("保存前最终回读与原预览不符。"));
            }
            let control = d.save_button()?;
            Ok(Some((d, control)))
        })();
        match prepared {
            Err(e) => Ok(reply("changed", e.message, false)),
            Ok(None) => self.inspect_saved(request, p),
            Ok(Some((d, control))) => {
                (self.write)()?;
                before()?;
                if d.save(control).is_err() {
                    return Ok(reply(
                        "review",
                        "已尝试保存，后台回执未明确，请从计划列表重新核对。",
                        false,
                    ));
                }
                self.inspect_saved(request, p)
            }
        }
    }
    fn inspect_saved(&self, request: &Value, p: &Value) -> Result<Value> {
        let result = (|| {
            let (i, expected) = proof(request, p)?;
            if self.formal(&i, |d| d.snapshot())? == expected {
                Ok(reply(
                    if p["no_changes"] == true {
                        "already_present"
                    } else {
                        "saved"
                    },
                    "已从正式计划列表重新打开该计划，核对了原设置、账号和逐条作品 ID。",
                    true,
                ))
            } else {
                Ok(reply(
                    "review",
                    "重新打开的正式计划与目标快照不一致，保存结果待核对。",
                    false,
                ))
            }
        })();
        Ok(result.unwrap_or_else(|e: Error| reply("review", e.message, false)))
    }
}
impl Session {
    pub fn with_existing_editor<T>(
        self: &Arc<Self>,
        expected: Option<&str>,
        write: &dyn Fn() -> Result<()>,
        f: impl FnOnce(&dyn Editor) -> Result<T>,
    ) -> Result<T> {
        self.with_existing_page(expected, |page| f(&Existing { page, write }))
    }
}
#[cfg(all(test, feature = "test-doubles"))]
#[path = "existing_editor_tests.rs"]
mod tests;

pub(crate) fn formal_snapshot_on(page: &ReaderPage<'_>, ident: &Value) -> Result<Value> {
    let readonly = || Err(err("正式只读回读禁止修改计划。"));
    Dom::new(page, ident, "fresh_read", &readonly)?.snapshot()
}

#[cfg(all(test, feature = "test-doubles"))]
mod batch_formal_tests {
    use super::*;
    #[test]
    fn formal_worker_preserves_guard_never_requests_write_and_rejects_forced_writes_before_click() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let cases: Value =
            serde_json::from_str(include_str!("../../../migration/r17/d/formal-cases.json"))
                .unwrap();
        let case = array(&cases)
            .iter()
            .find(|c| c["name"] == "snapshot-worker")
            .unwrap();
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("verified.json"),
            br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000}}"#,
        )
        .unwrap();
        let (factory, clock, host) = crate::test_doubles::fixture(case["fixture"].clone());
        let s = Session::new(root.path().into(), factory, clock);
        let writes = AtomicUsize::new(0);
        let readonly = || {
            writes.fetch_add(1, Ordering::SeqCst);
            Err(err("正式只读回读禁止修改计划。"))
        };
        s.with_page(PLANS, Some("100001"), |page| {
            assert_eq!(page.slot, "worker");
            let ident = json!({"advertiser_id":"100001","product_id":"100002","plan_id":"200001"});
            let snapshot = Dom::new(page, &ident, "fresh_read", &readonly)?.snapshot()?;
            assert_eq!(writes.load(Ordering::SeqCst), 0);
            assert_eq!(
                snapshot["products"]["100002"]["sample_a"]["videos"],
                json!([])
            );
            let dom = Dom::new(page, &ident, "current", &readonly)?;
            for (op, args) in [
                ("save", json!({})),
                ("closeRoster", json!({"pid":"100002","confirm":true})),
            ] {
                assert_eq!(
                    dom.act(op, args).unwrap_err().message,
                    "正式只读回读禁止修改计划。"
                );
            }
            assert_eq!(writes.load(Ordering::SeqCst), 2);
            Ok(())
        })
        .unwrap();
        let calls = host.calls.lock().unwrap();
        assert!(!calls.iter().any(|c| c[0] == "evaluate"
            && (c[2]["op"] == "save" || c[2]["op"] == "closeRoster" && c[2]["confirm"] == true)));
        assert!(
            calls
                .iter()
                .any(|c| c[0] == "evaluate" && c[1] == "worker" && c[2]["op"] == "identity")
        );
        drop(calls);
        s.close();
    }
}
