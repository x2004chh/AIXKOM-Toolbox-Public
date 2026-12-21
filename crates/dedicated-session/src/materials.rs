//! Product-scoped material inspection and verified union; uses the same draft lease.
use super::{
    draft::{Draft, issue, session_error},
    plan_reader::{array, err, regex, text},
    video::{self, CAP, Page, Picker, Row},
    *,
};
use std::collections::BTreeSet;
fn local(mut e: Error) -> Error {
    if e.code.is_empty()
        && e.kind.is_empty()
        && e.evidence["product_issue"] != true
        && e.evidence["write_denied"] != true
    {
        e.evidence = Box::new(json!({"local_material_error":true}));
    }
    e
}
fn count(lines: &[Value], pattern: &str) -> Result<usize> {
    let re = regex(&format!("^(?:{pattern})$"));
    let counts: Vec<_> = lines
        .iter()
        .filter_map(|l| {
            re.captures(text(l))
                .and_then(|c| c[1].parse::<usize>().ok())
        })
        .collect();
    if counts.len() != 1 {
        return Err(err(format!(
            "素材面板未完整提供{}计数。",
            pattern.split('(').next().unwrap()
        )));
    }
    Ok(counts[0])
}
pub(crate) fn assets_from(raw: &Value) -> Result<Value> {
    if !truthy(raw) {
        return Err(err("未能定位当前抖音号的素材区域和标题分界。"));
    }
    let body = array(&raw["body"]);
    let titles = array(&raw["titles"]);
    let mut result = json!({});
    for (key, label) in [("videos", "视频"), ("images", "图片"), ("posts", "图文")] {
        let re = regex(&format!(r"^{label}\s*[（(]([0-9]+)[）)]$"));
        let counts: Vec<_> = body
            .iter()
            .filter_map(|l| {
                re.captures(text(l))
                    .and_then(|c| c[1].parse::<usize>().ok())
            })
            .collect();
        if counts.is_empty() && key != "videos" {
            result[key] = json!([]);
            continue;
        }
        if counts.len() != 1 {
            return Err(err(format!("未能核对原有{label}数。")));
        }
        let mut found = if key == "videos" {
            video::ids_in(
                &body.iter().map(text).collect::<Vec<_>>().join("\n"),
                &raw["links"],
            )
        } else {
            let re = regex(&format!(
                r"(?i)^{label}\s*ID\s*[:：]\s*([1-9][0-9]{{5,19}})$"
            ));
            body.iter()
                .filter_map(|l| re.captures(text(l)).map(|c| c[1].to_owned()))
                .collect()
        };
        if key == "videos" {
            found.extend(array(&raw["video_ids"]).iter().map(|v| text(v).to_owned()));
        }
        if found.len() != counts[0] {
            return Err(err(format!("原有{label}数量与逐条 ID 不一致。")));
        }
        result[key] = json!(found);
    }
    if ["videos", "images", "posts"]
        .iter()
        .map(|k| array(&result[k]).len())
        .sum::<usize>()
        != count(body, r"已添加[:：]\s*(\d+)")?
    {
        return Err(err("当前抖音号的自选素材分项与总数不一致。"));
    }
    let re = regex(r"^(?:素材标题|标题文案)[:：]\s*(.+)$");
    let mut names: Vec<_> = titles
        .iter()
        .filter_map(|l| re.captures(text(l)).map(|c| c[1].to_owned()))
        .collect();
    names.sort();
    if names.len() != count(titles, r"已添加[:：]\s*(\d+)/30")? {
        return Err(err("已有素材标题未能逐条核对。"));
    }
    result["titles"] = json!(names);
    Ok(result)
}
pub(crate) struct Materials<'a, 'p, 's> {
    draft: &'a mut Draft<'p, 's>,
    author: Value,
    authors: Value,
    document: String,
    token: String,
    owns_material: bool,
    owns_library: bool,
    waiting_parent: bool,
    editor_guard: Option<&'a dyn Fn() -> Result<()>>,
}
impl<'a, 'p, 's> Materials<'a, 'p, 's> {
    pub fn new(draft: &'a mut Draft<'p, 's>, author: &Value, authors: &[Value]) -> Result<Self> {
        if !truthy(&author["id"]) || authors.iter().filter(|a| a["id"] == author["id"]).count() != 1
        {
            return Err(err("目标账号未在本商品的已选账号中唯一核实。"));
        }
        let address = draft.page.url()?;
        let u = Url::parse(&address)
            .map_err(|_| err("专用草稿的商品乘方新建路径或广告账户已改变。"))?;
        let document = format!(
            "{}{}{}",
            u.path(),
            u.query().map_or(String::new(), |s| format!("?{s}")),
            u.fragment().map_or(String::new(), |s| format!("#{s}"))
        );
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Ok(Self {
            draft,
            author: author.clone(),
            authors: json!(authors),
            document,
            token: format!(
                "{:032x}",
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ),
            owns_material: false,
            owns_library: false,
            waiting_parent: false,
            editor_guard: None,
        })
    }
    pub(crate) fn in_editor(
        draft: &'a mut Draft<'p, 's>,
        author: &Value,
        authors: &[Value],
        guard: &'a dyn Fn() -> Result<()>,
    ) -> Result<Self> {
        let mut material = Self::new(draft, author, authors)?;
        material.editor_guard = Some(guard);
        Ok(material)
    }
    fn guard(&mut self, status: bool) -> Result<()> {
        if let Some(guard) = self.editor_guard {
            guard()
        } else {
            self.draft
                .op(if status { "guard" } else { "materials_guard" }, json!({}))
                .map(|_| ())
        }
    }
    fn op_args(&self, op: &str, extra: Value) -> Value {
        let mut a = json!({"op":op,"pid":self.draft.pid,"aid":self.author["id"],"authors":self.authors,"document":self.document,"session":self.token});
        if let Some(extra) = extra.as_object() {
            a.as_object_mut().unwrap().extend(extra.clone());
        }
        a
    }
    fn op(&mut self, op: &str, extra: Value) -> Result<Value> {
        self.guard(op == "status")?;
        // Confirming the selector is conservatively treated as a platform write.
        // Read-only inspection closes with cancel and never encounters this gate.
        if ["closeV", "closeM"].contains(&op) && extra["confirm"] == true {
            self.draft.require_write()?;
        }
        self.draft
            .page
            .evaluate(include_str!("materials.js"), self.op_args(op, extra))
    }
    fn now(&self) -> f64 {
        self.draft.page.session.clock.mono()
    }
    fn sleep(&self, seconds: f64) {
        self.draft.page.session.clock.sleep(seconds);
    }
    fn wait(
        &mut self,
        message: &str,
        mut f: impl FnMut(&mut Self) -> Result<Value>,
    ) -> Result<Value> {
        let end = self.now() + 6.0;
        while self.now() < end {
            let r = f(self)?;
            if truthy(&r) {
                return Ok(r);
            }
            self.sleep(0.12);
        }
        Err(err(message))
    }
    fn open(&mut self) -> Result<()> {
        let until = self.now() + 0.9;
        while truthy(&self.op("status", json!({"opening_check":true}))?["leaving"])
            && self.now() < until
        {
            self.sleep(0.1);
        }
        if !truthy(&self.op("open", json!({}))?) {
            if self.editor_guard.is_none()
                && self.op("availability", json!({}))? == json!({"enabled":false})
            {
                let until = self.now() + 2.0;
                while self.now() < until
                    && self.op("availability", json!({}))? == json!({"enabled":false})
                {
                    self.sleep(0.12);
                }
                if self.op("availability", json!({}))? == json!({"enabled":false}) {
                    return Err(issue(
                        "千川已禁用本款的「添加自选素材」按钮，无法核实所选抖音号的主页视频。",
                    ));
                }
                if !truthy(&self.op("open", json!({}))?) {
                    return Err(err("本款「添加自选素材」入口在核对期间发生变化。"));
                }
            } else {
                return Err(err("未找到本商品独立的「添加自选素材」入口。"));
            }
        }
        self.owns_material = true;
        self.await_material()?;
        let info = self.wait(
            "素材面板账号名与商品账号名单不一致。",
            |m| m.op("account", json!({})),
        )?;
        if !truthy(&info["owns"]) {
            if !truthy(&self.op("switch", json!({}))?) {
                return Err(err("未找到目标号的可切换标签。"));
            }
            self.wait("目标抖音号的选中身份没有回显。", |m| {
                let p = m.op("account", json!({}))?;
                Ok(json!(truthy(&p) && truthy(&p["owns"])))
            })?;
        }
        Ok(())
    }
    fn await_material(&mut self) -> Result<()> {
        let mut deadline = self.now() + 7.0;
        let mut retry = None;
        while self.now() < deadline {
            let state = self.op("status", json!({"opening_check":true}))?;
            if truthy(&state["material"]) {
                return Ok(());
            }
            if !truthy(&state["retryable"]) {
                retry = None;
            } else if retry.is_none() {
                retry = Some(self.now() + 0.5);
            } else if self.now() >= retry.unwrap()
                && truthy(&self.op("open", json!({"retry":true}))?)
            {
                deadline = self.now() + 7.0;
                retry = None;
            }
            self.sleep(0.12);
        }
        self.owns_material = false;
        if self.editor_guard.is_none() {
            self.guard(false)?;
        }
        let state = self.op("status", json!({"opening_check":true}))?;
        if truthy(&state["material"]) {
            self.owns_material = true;
            return Ok(());
        }
        if self.editor_guard.is_none()
            && truthy(&state["bound"])
            && !truthy(&state["unknown_shell"])
            && !truthy(&state["library"])
        {
            return Err(issue(format!(
                "已点击本款「添加自选素材」，{}",
                if truthy(&state["loading"]) {
                    "千川仍在加载本款素材。"
                } else {
                    "千川未回显本款独立的自选素材面板。"
                }
            )));
        }
        Err(err("打开自选素材后，未能核实所属商品入口及面板。"))
    }
    fn close(&mut self, library: bool, confirm: bool) -> Result<()> {
        let key = if library { "library" } else { "material" };
        if !truthy(&self.op("status", json!({}))?[key]) {
            return Ok(());
        }
        if !truthy(&self.op(
            if library { "closeV" } else { "closeM" },
            json!({"confirm":confirm}),
        )?) {
            return Err(err(format!(
                "未找到素材选择器中的唯一{}。",
                if confirm { "确定" } else { "取消" }
            )));
        }
        if library {
            self.owns_library = false;
            self.waiting_parent = true;
        } else {
            self.owns_material = false;
        }
        if self.editor_guard.is_none() {
            self.draft.closed.insert(if library {
                "library".into()
            } else {
                "material".into()
            });
            if library {
                let args = self.op_args("status", json!({"verify_return":true}));
                let mut status = |d: &mut Draft<'p, 's>| {
                    d.op("guard", json!({}))?;
                    d.page.evaluate(include_str!("materials.js"), args.clone())
                };
                self.draft.wait_main_parent(
                    "关闭本款主页视频库后",
                    None,
                    None,
                    false,
                    &["添加自选素材", "我的视频"],
                    Some(&mut status),
                )?;
            } else {
                self.draft.wait_main(
                    "关闭本款素材面板后",
                    None,
                    None,
                    false,
                    &["添加自选素材", "我的视频"],
                )?;
            }
        }
        self.wait("未能从素材选择器返回。", |m| {
            Ok(json!(!truthy(&m.op("status", json!({}))?[key])))
        })?;
        if library {
            self.waiting_parent = false;
        }
        Ok(())
    }
    fn cancel(&mut self) -> Result<()> {
        if self.waiting_parent {
            return Ok(());
        }
        if self.owns_library {
            self.close(true, false)?;
        }
        if self.owns_material {
            self.close(false, false)?;
        }
        Ok(())
    }
    pub(crate) fn assets(&mut self) -> Result<Value> {
        let result = (|| {
            self.open()?;
            assets_from(&self.op("assets", json!({}))?)
        })();
        self.cancel()?;
        result
    }
    fn await_library(&mut self) -> Result<()> {
        let mut deadline = self.now() + 6.0;
        let mut furthest = -1i64;
        let mut advanced = Value::Null;
        while self.now() < deadline {
            if truthy(&self.op("page", json!({}))?) {
                return Ok(());
            }
            let state = self.op("library_status", json!({}))?;
            if state["shared_error"] == true {
                let mut e = err(if truthy(&state["message"]) {
                    text(&state["message"])
                } else {
                    "千川素材库提示账户、权限或服务异常，本批已停止。"
                });
                e.evidence = Box::new(json!({"runtime_error":true}));
                return Err(e);
            }
            if state["owned"] == true && state["shared_error"] == false {
                let seen = &state["seen"];
                if let Some(seen) = seen.as_i64()
                    && furthest < seen
                    && seen <= CAP as i64
                {
                    furthest = seen;
                    deadline = self.now() + 6.0;
                }
                if (seen.is_null() || *seen != advanced)
                    && truthy(&self.op("load_more", json!({}))?)
                {
                    advanced = seen.clone();
                }
            }
            self.sleep(0.12);
        }
        let state = self.op("library_status", json!({}))?;
        if state["owned"] == true
            && state["shared_error"] == false
            && ["loading", "unfinished"].contains(&text(&state["read_state"]))
        {
            let mut e = err("主页素材分页仍在加载，或尚未读取到列表末尾。");
            e.evidence = Box::new(json!({"material_pending":true}));
            return Err(e);
        }
        Err(err("主页素材来源、筛选、分页或空态未核实。"))
    }
    fn library_videos(
        &mut self,
        before: &Value,
        add: bool,
        expected: Option<&BTreeSet<String>>,
    ) -> Result<(Vec<String>, BTreeSet<String>, bool)> {
        self.wait("「我的视频」选择器没有打开。", |m| {
            Ok(m.op("status", json!({}))?["library"].clone())
        })?;
        self.await_library()?;
        let page = self.sample()?;
        let available = if truthy(&page.value["empty"]) {
            self.sleep(0.2);
            if expected.is_some_and(|s| !s.is_empty()) || !truthy(&self.sample()?.value["empty"]) {
                return Err(err("素材库空态已变化。"));
            }
            vec![]
        } else {
            video::read_all(self, expected, false)?
        };
        let mut intended: BTreeSet<String> = array(&before["videos"])
            .iter()
            .map(|v| text(v).into())
            .collect();
        if add {
            intended.extend(available.clone());
        }
        if intended.len() + array(&before["images"]).len() + array(&before["posts"]).len() > CAP {
            return Err(err("目标号追加后超过 500 条素材，未确认。"));
        }
        let changed = add
            && available
                .iter()
                .any(|v| !array(&before["videos"]).contains(&json!(v)));
        if changed {
            video::read_all(self, Some(&available.iter().cloned().collect()), true)?;
            if self.sample()?.value["selected"].as_u64() != Some(available.len() as u64) {
                return Err(err("视频逐条勾选数与选择器总数不符。"));
            }
        }
        Ok((available, intended, changed))
    }
    pub fn videos(&mut self, add: bool, expected: Option<&BTreeSet<String>>) -> Result<Value> {
        let mut cancel_owned = true;
        let result = (|| {
            self.open()?;
            let before = assets_from(&self.op("assets", json!({}))?)?;
            if !truthy(&self.op("openV", json!({}))?) {
                return Err(err("未能打开该抖音号的主页视频库。"));
            }
            self.owns_library = true;
            cancel_owned = false;
            let (available, intended, changed) = match self.library_videos(&before, add, expected) {
                Ok(v) => v,
                Err(e)
                    if e.kind.is_empty()
                        && e.code.is_empty()
                        && e.evidence["product_issue"] != true
                        && e.evidence["runtime_error"] != true
                        && e.evidence["write_denied"] != true =>
                {
                    let state = self.op("library_status", json!({}))?;
                    let pending = e.evidence["material_pending"] == true;
                    if pending && (state["owned"] != true || state["shared_error"] != false) {
                        return Err(session_error(
                            "主页素材等待结束时，所属商品、抖音号或页面状态已变化，未继续操作。",
                            "material_scope_unverified",
                        ));
                    }
                    if state["shared_error"] == true && truthy(&state["message"]) {
                        return Err(err(text(&state["message"])));
                    }
                    if state["owned"] != true || state["shared_error"] != false {
                        return Err(e);
                    }
                    cancel_owned = true;
                    if pending
                        && ["loading", "unfinished", "ready"].contains(&text(&state["read_state"]))
                    {
                        let mut error = session_error(
                            format!(
                                "抖音号 {} 的主页素材尚未读全，本款尚未提交。{}",
                                text(&self.author["id"]),
                                e.message
                            ),
                            "material_read_unverified",
                        );
                        error.evidence = Box::new(
                            json!({"product_id":self.draft.pid,"author_id":self.author["id"]}),
                        );
                        return Err(error);
                    }
                    return Err(issue(format!(
                        "抖音号 {} 的主页素材未核实，本款尚未提交。{}",
                        text(&self.author["id"]),
                        e.message
                    )));
                }
                Err(e) => return Err(e),
            };
            cancel_owned = true;
            self.close(true, changed)?;
            let after = assets_from(&self.op("assets", json!({}))?)?;
            let mut desired = before;
            desired["videos"] = json!(intended);
            if after != desired {
                return Err(err(
                    "当前素材面板未回读完整并集，或图片、图文、标题发生变化。",
                ));
            }
            self.close(false, changed)?;
            if self.assets()? != desired {
                return Err(err("再次打开商品素材面板后，已选作品或标题不一致。"));
            }
            Ok(
                json!({"account_id":self.author["id"],"count":available.len(),"added":intended.len(),"video_ids":available,"selected_ids":intended,"status":if available.is_empty(){"eligible_empty"}else{"matched"}}),
            )
        })();
        if cancel_owned {
            self.cancel().map_err(local)?;
        }
        result.map_err(local)
    }
}
impl Picker for Materials<'_, '_, '_> {
    fn sample(&mut self) -> Result<Page> {
        let value = self.op("page", json!({}))?;
        if !truthy(&value) {
            return Err(err("视频来源、筛选、创建时间排序或勾选计数无法核实。"));
        }
        let mut rows = vec![];
        for raw in array(&value["rows"]) {
            let (id, matches) = video::row_info(
                text(&raw["text"]),
                &raw["links"],
                &self.draft.pid,
                text(&self.author["id"]),
                truthy(&value["boundProduct"]),
                true,
            )?;
            rows.push(Row {
                id,
                matches,
                enabled: raw["enabled"] == true,
                selected: raw["selected"] == true,
                raw: raw.clone(),
            });
        }
        Ok(Page { value, rows })
    }
    fn move_page(&mut self, direction: &str, prior: &[String]) -> Result<()> {
        if !truthy(&self.op("move", json!({"direction":direction}))?) {
            return Err(err("未找到当前素材列表的分页控件。"));
        }
        self.wait("视频素材翻页没有回读。", |m| {
            Ok(json!(m.sample()?.ids() != prior))
        })?;
        Ok(())
    }
    fn choose(&mut self, id: &str, prior: &[String]) -> Result<()> {
        let page = self.sample()?;
        if page.ids() != prior {
            return Err(err("素材列表发生变化，未勾选。"));
        }
        let row = page
            .rows
            .iter()
            .find(|r| r.id == id)
            .ok_or_else(|| err("素材列表发生变化，未勾选。"))?;
        if !row.matches || !row.enabled || row.selected {
            return Err(err("所选视频归属或选中状态已变化。"));
        }
        let index = prior.iter().position(|v| v == id).unwrap();
        if !truthy(&self.op(
            "choose",
            json!({"index":index,"rowText":row.raw["text"],"links":row.raw["links"]}),
        )?) {
            return Err(err("该作品没有回显为可勾选的同商品主页视频。"));
        }
        self.wait("该作品未能回读为已勾选。", |m| {
            Ok(json!(m.sample()?.rows.iter().any(|r| r.id == id
                && r.matches
                && r.enabled
                && r.selected)))
        })?;
        Ok(())
    }
}
