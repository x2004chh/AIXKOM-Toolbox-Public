use chrono::{Duration, Local, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};
type R<T> = Result<T, Box<dyn std::error::Error>>;
const IDS: [&str; 2] = ["demo030", "sample002"];
const NAMES: [&str; 2] = ["测试 男装甲", "测试男装乙"];
mod catalog;
mod merchant;
mod onboarding;
pub(crate) mod player;
mod portrait;
mod design;
mod quota;
mod link_fallback;
mod cart_scan;
mod health;
mod ordering;
mod schedule_rule;
mod reassign;
#[cfg(test)]
mod ordering_tests;
mod transcript;
mod timing;
mod overnight;
mod continuity;
pub(crate) use continuity::pending as resume_pending;
mod receipts;
mod batch_report;
mod recovery;
mod services;
pub(crate) mod stock;
pub(crate) mod remote;
mod style;
use services::*;
#[derive(Clone, Default, Serialize, Deserialize, Debug)]
#[serde(default)]
struct PartialSpeech {
    stamp: String,
    duration_ms: u64,
    done: u64,
    text: String,
}
#[derive(Clone, Default, Serialize, Deserialize, Debug)]
#[serde(default)]
struct Row {
    pinned: bool,
    removed_at: u64,
    partial: PartialSpeech,
    backend: String,
    id: u64,
    batch: u64,
    a: usize,
    shop: usize,
    path: PathBuf,
    stamp: String,
    thumb: String,
    len: u32,
    voice: String,
    processed: bool,
    reused: bool,
    risks: Vec<String>,
    voice_reviewed: bool,
    error: String,
    kind: u8,
    // None retains the legacy behaviour for old plans. Decisions are frozen with the plan.
    #[serde(default)]
    attach: Option<bool>,
    #[serde(default)]
    custom_attach: bool,
    sku: String,
    product: String,
    #[serde(default,skip_serializing_if="String::is_empty")]
    original_product: String,
    manual: bool,
    time: String,
    title: String,
    tags: String,
    cart: String,
    confirmed: bool,
    delivery: String,
    work_id: String,
    #[serde(default,skip_serializing_if="Option::is_none")]
    followup:Option<(i64,u8)>,
    immediate: bool,
    draft_space: String,
    submitted_on: String,
    design: design::Design,
}
#[derive(Clone, Serialize, Deserialize, Default, Debug)]
struct Product {
    #[serde(default)]
    stock: stock::Observation,
    shop: usize,
    id: String,
    sku: String,
    name: String,
    sales: u64,
    url: String,
}
#[derive(Clone, Serialize, Deserialize, Debug)]
struct Account {
    #[serde(default)]
    quota: quota::Policy,
    #[serde(default)]
    tone: style::Tone,
    #[serde(default = "speech_default")]
    speech_cart: bool,
    #[serde(default)]
    display_cart: bool,
    #[serde(default)]
    handle: String,
    #[serde(default)]
    nickname: String,
    #[serde(default)]
    profile: usize,
    shop: usize,
    count: usize,
    start: String,
    gap: usize,
    #[serde(default,skip_serializing_if="Vec::is_empty")]
    slots: Vec<String>,
    style: String,
    tags: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct Db {
    #[serde(skip)]
    generation: std::cell::Cell<i64>,
    #[serde(skip)]
    grants: continuity::Grants,
    #[serde(skip)]
    scans:cart_scan::Ledger,
    rows: Vec<Row>,
    catalog: Vec<Product>,
    checks: std::collections::BTreeMap<usize, stock::Schedule>,
    pending_login: Option<onboarding::Pending>,
    accounts: Vec<Account>,
    shops: Vec<String>,
    day: String,
    targets: Vec<bool>,
    round: u64,
    seq: u64,
    ratios: Vec<(usize, usize)>,
    mode: usize,
    banned: String,
}
fn valid_handle(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
fn day(offset: i64) -> String {
    (overnight::clock().date() + Duration::days(offset)).to_string()
}
fn account_defaults(i:usize)->Account {
    Account {
                    quota: quota::Policy::initial(),
                    tone: Default::default(),
                    speech_cart: true,
                    display_cart: false,
                    handle: IDS[i].into(),
                    nickname: NAMES[i].into(),
                    profile: i + 1,
                    shop: i,
                    count: [10, 5][i],
                    start: ["00:00", "10:00"][i].into(),
                    gap: [120, 150][i],
                    slots: vec![],
                    style: "以真实上身效果和版型为主，简洁自然".into(),
                    tags: "#男装穿搭 #上身实拍".into(),
                }
}
impl Default for Db {
    fn default() -> Self {
        Self {
            generation: Default::default(),
            grants:Default::default(),
            scans:Default::default(),
            rows: vec![],
            catalog: vec![],
            checks: Default::default(),
            pending_login: None,
            accounts: (0..if cfg!(any(test,feature="test-doubles")){2}else{0})
                .map(account_defaults)
                .collect(),
            shops: vec!["抖店 1".into(), "抖店 2".into()],
            day: day(1),
            targets: if cfg!(any(test,feature="test-doubles")){vec![true,false]}else{vec![]},
            round: 0,
            seq: 0,
            ratios: vec![(1, 0), (2, 1), (1, 1)],
            mode: 1,
            banned: "全网最低 全网第一 绝对第一 永久有效 百分百显瘦 保证不掉色 永不起球 稳赚不赔"
                .into(),
        }
    }
}
fn speech_default() -> bool {
    true
}
impl Account {
    fn attach(&self, kind: u8) -> bool {
        match kind {
            1 => self.speech_cart,
            2 => self.display_cart,
            _ => false,
        }
    }
}
impl Row {
    fn linked(&self) -> bool {
        self.attach.unwrap_or(self.kind == 1)
    }
    fn clear_product(&mut self) {
        self.product.clear();
        self.original_product.clear();
        self.cart.clear();
        self.manual = false;
    }

    fn name(&self) -> &str {
        self.path.file_name().and_then(|f| f.to_str()).unwrap_or("")
    }
    fn can_resume(&self)->bool {
        self.confirmed && self.before_click() && !self.draft_space.is_empty() && !self.design.cover.is_empty()
    }
    fn removed(&self) -> bool {
        self.removed_at != 0 && !self.frozen()
    }
    fn frozen(&self) -> bool {
        self.confirmed || !self.delivery.is_empty()
    }
    fn product<'a>(&self, d: &'a Db) -> Option<&'a Product> {
        if !self.linked() {
            return None;
        }
        d.catalog
            .iter()
            .find(|p| p.shop == self.shop && p.id == self.product && p.sku == self.sku)
    }
    fn needs_review(&self) -> bool {
        !self.voice_reviewed && !self.risks.is_empty()
    }
    fn problem(&self, d: &Db, copy: bool) -> String {
        self.validate_content(d, copy, copy)
    }
    fn validate_content(&self, d: &Db, copy: bool, require_review: bool) -> String {
        self.validate_for(d,copy,require_review,false)
    }
    fn validate_for(&self,d:&Db,copy:bool,require_review:bool,due:bool)->String {
        if !self.error.is_empty() {
            return self.error.clone();
        }
        if !self.processed {
            return "待处理素材".into();
        }
        if self.kind == 0 {
            return "请确认口播或展示".into();
        }
        if self.kind == 1 && self.voice.trim().is_empty() {
            return "未识别到口播，请补充字幕".into();
        }
        if self.linked() && self.product(d).is_none() {
            return "请选择商品链接".into();
        }
        if self.linked()
            && let Some(g) = self.product(d)
            && !d.usable(g) && !link_fallback::replaceable(d,self,g)
        {
            return if g.stock.state == "已下架" {
                "商品已下架，请更换链接"
            } else {
                "商品状态待核实，请先同步商品库"
            }
            .into();
        }
        for w in d.banned.split_whitespace() {
            for (name, s) in [
                ("口播", &self.voice),
                ("文案", &self.title),
                ("话题", &self.tags),
                ("商品标题", &self.cart),
                ("全程文字", &self.design.caption),
            ] {
                if (copy || name == "口播")
                    && s.replace([' ', '\n', '#'], "")
                        .to_lowercase()
                        .contains(&w.to_lowercase())
                {
                    return format!("{name}含「{w}」");
                }
            }
        }
        if require_review && self.needs_review() {
            return format!("口播需复核 · {}", self.risks.join("、"));
        }
        if copy {
            if self.title.trim().is_empty() || self.title.contains(['#', '＃']) {
                return "待生成或修改文案".into();
            }
            if self.title.chars().count() > 30 {
                return "视频文案超过作品标题的 30 字上限，请精简".into();
            }
            if !(1..=5).contains(&self.tags.split_whitespace().count()) {
                return "请填写 1–5 个话题".into();
            }
            if self.linked() && !(1..=10).contains(&self.cart.trim().chars().count()) {
                return "商品标题应为 1–10 字".into();
            }
            if let Some(msg) = d.cart_block(self) { return msg.into(); }
            if self.time.is_empty() {
                return "待排期".into();
            }
            if !due && (self.time <= now() || !self.time.get(..10).is_some_and(valid_day)) {
                return "请调整过期时间".into();
            }
            if d.rows
                .iter()
                .any(|r| r.id != self.id && r.a == self.a && r.time == self.time)
            {
                return "时间冲突".into();
            }
        }
        String::new()
    }
}
fn now() -> String {
    overnight::clock().format("%Y-%m-%dT%H:%M").to_string()
}
fn tags(s: &str) -> String {
    let mut words = vec![];
    for t in s
        .split(|c: char| c.is_whitespace() || "#＃,，、".contains(c))
        .filter(|t| !t.is_empty())
    {
        let tag = format!("#{t}");
        if !words.contains(&tag) {
            words.push(tag)
        }
    }
    words.join(" ")
}
fn minutes(s: &str) -> Option<usize> {
    let (h, m) = s.split_once(':')?;
    let h: usize = h.parse().ok()?;
    let m: usize = m.parse().ok()?;
    if h > 23 || m > 59 {
        return None;
    }
    Some(h * 60 + m)
}
fn valid_day(s: &str) -> bool {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
        && s >= day(0).as_str()
        && s <= day(14).as_str()
}
fn recognize(name: &str, shop: usize, goods: &[Product]) -> String {
    let name = name.to_uppercase();
    let mut choices = BTreeSet::new();
    for p in goods.iter().filter(|p| p.shop == shop && !p.sku.is_empty()) {
        for (i, _) in name.match_indices(&p.sku) {
            if !name[..i].ends_with(|c: char| c.is_ascii_alphanumeric())
                && !name[i + p.sku.len()..].starts_with(|c: char| c.is_ascii_alphanumeric())
            {
                choices.insert(p.sku.clone());
            }
        }
    }
    if choices.len() == 1 {
        choices.pop_first().unwrap()
    } else {
        String::new()
    }
}
impl Db {
    fn refresh_cart_rules(&mut self, a: usize) {
        let mut changed = vec![];
        for r in &mut self.rows {
            if r.a != a || r.frozen() || r.removed() || r.custom_attach {
                continue;
            }
            let desired = self.accounts[a].attach(r.kind);
            if desired != r.linked() {
                r.attach = Some(desired);
                if desired {
                    changed.push(r.id)
                } else {
                    r.clear_product()
                }
            }
        }
        if !changed.is_empty() {
            self.allocate(&changed)
        }
    }
    fn allocate(&mut self, ids: &[u64]) {
        let allowed: BTreeSet<_> = self
            .catalog
            .iter()
            .filter(|g| self.usable(g))
            .map(|g| (g.shop, g.id.clone()))
            .collect();
        let (hi, lo) = self.ratios[self.mode];
        let mut counters = std::collections::BTreeMap::new();
        for r in &mut self.rows {
            if !ids.contains(&r.id) || r.frozen() || r.manual || !r.linked() {
                continue;
            }
            if r.sku.is_empty() {
                r.sku = recognize(r.name(), r.shop, &self.catalog)
            }
            let mut links: Vec<_> = self
                .catalog
                .iter()
                .filter(|g| {
                    g.shop == r.shop
                        && !g.sku.is_empty()
                        && g.sku == r.sku
                        && allowed.contains(&(g.shop, g.id.clone()))
                })
                .collect();
            links.sort_by_key(|p| {
                (
                    p.stock.from_shop && p.stock.sold_at.is_empty(),
                    std::cmp::Reverse(p.sales),
                    &p.id,
                )
            });
            let mut urls = BTreeSet::new();
            links.retain(|g| urls.insert(&g.url));
            let n = counters
                .entry((r.a, r.shop, r.sku.clone()))
                .or_insert(0usize);
            let count = |k: usize| (k * hi + (hi + lo) / 2) / (hi + lo);
            let rank = usize::from(links.len() > 1 && count(*n + 1) == count(*n));
            *n += 1;
            let next = links.get(rank).map(|g| g.id.clone()).unwrap_or_default();
            if next != r.product {
                r.original_product.clear();
                r.product = next;
                r.cart.clear()
            }
        }
    }
    fn schedule(&mut self, ids: &[u64]) -> R<()> {
        if !valid_day(&self.day) {
            return Err("请选择今天至未来 14 天内的日期".into());
        }
        for a in 0..self.accounts.len() {
            let cfg = &self.accounts[a];
            let spacing = if cfg.slots.is_empty(){cfg.gap}else{1};
            let mut cart_left = self.plan_left(a, &self.day, ids);
            let mut pool = vec![];
            let mut used = vec![];
            for (i, r) in self.rows.iter_mut().enumerate().filter(|(_, r)| r.a == a) {
                if r.removed() { continue; }
                if !r.frozen() && ids.contains(&r.id) {
                    r.time.clear();
                    r.pinned = false;
                    pool.push(i)
                } else if r.time.starts_with(&self.day) {
                    let minute = r.time.get(11..).and_then(minutes).ok_or("已有排期时间无效")?;
                    used.push((minute, i, false))
                }
            }
            for m in cfg.times()? {
                if pool.is_empty() || used.len() >= cfg.count {
                    break;
                }
                let time = format!("{}T{:02}:{:02}", self.day, m / 60, m % 60);
                if time <= now() || used.iter().any(|s| s.0.abs_diff(m) < spacing) {
                    continue;
                }
                let prev = used.iter().filter(|u| u.0 < m).max_by_key(|s| s.0).map(|s| s.1);
                let Some(pos) = ordering::choose(&self.rows, &pool, prev, cart_left) else { break };
                let i = pool.remove(pos);
                if self.rows[i].linked() { cart_left -= 1; }
                self.rows[i].time = time;
                used.push((m, i, true));
            }
            ordering::spread(&mut self.rows, &mut used);
        }
        self.rows
            .sort_by_key(|r| (r.time.is_empty(), r.time.clone(), r.a));
        Ok(())
    }
}

#[derive(Default)]
struct App {
    _lease: Option<fs::File>,
    awaiting_view: bool,
    syncing: Option<usize>,
    shop_profiles: Option<(usize, Vec<String>)>,
    available_profiles: Option<Vec<usize>>,
    revision: u64,
    progress_base: Option<u64>,
    d: Db,
    page: usize,
    filter: usize,
    batch: u64,
    account: usize,
    selected: BTreeSet<u64>,
    modal: String,
    focus: u64,
    shop: usize,
    asc: bool,
    query: String,
    queue: Vec<Row>,
    armed: std::collections::BTreeMap<u64,overnight::Ticket>,
    skipped: usize,
    receipt_checks: std::collections::BTreeMap<u64, (usize, Option<std::time::Instant>)>,
    pause_reason:String,
    worker_stopped:bool,
    reports_pending:bool,
    calendar_day: String,
    dispatching: Option<u64>,
    dispatch_step: String,
    checking_receipts: Vec<u64>,
    recovery_checked: Option<std::time::Instant>,
    recovering: bool,
    scanning:BTreeSet<String>,
    scan_again: BTreeSet<String>,
    quota_updates: std::collections::BTreeMap<String, String>,
    scan_errors:BTreeSet<String>,
    health_times:std::collections::BTreeMap<String,chrono::NaiveDateTime>,
    scan_attempted:std::collections::BTreeMap<String,chrono::NaiveDateTime>,
    total: usize,
    status: Vec<String>,
    portraits: Vec<String>,
    connecting: bool,
    quota_day: String,
    timing_refresh: Option<chrono::NaiveDateTime>,
    model: String,
    msg: String,
    progress: (usize, usize),
    busy: bool,
}
impl App {
    fn prepare_drafts(&self, keys:&[u64], remove:bool) -> R<Db> {
        if keys.is_empty() || keys.len()>self.d.rows.len(){return Err("请选择未排期的草稿".into())}
        let mut copy=self.d.clone();
        for id in keys {
            let r=copy.rows.iter().find(|r|r.id==*id && !r.frozen() && r.removed()!=remove)
                .ok_or("记录已变化，请重新选择草稿")?;
            if !remove && copy.rows.iter().any(|other|other.conflicts(r.a,&r.path)){
                return Err("该账号已有相同视频或无法核实同名原片，未恢复重复草稿".into())
            }
            let r=copy.rows.iter_mut().find(|r|r.id==*id).unwrap();
            r.removed_at=if remove{crate::records::now()}else{0};
            r.time.clear();
        }
        Ok(copy)
    }
    fn change_drafts(&mut self, keys:&[u64], remove:bool) -> R<()> {
        let copy=self.prepare_drafts(keys,remove)?;
        copy.save_rows(keys)?;
        self.d=copy;
        Ok(())
    }
    fn matches(&self, r: &Row) -> bool {
        !r.removed() && (self.batch == 0 || r.batch == self.batch)
            && (self.account == 0 || self.account == r.a + 1)
            && (self.query.is_empty()
                || format!("{} {} {}", r.name(), r.sku, r.title)
                    .to_lowercase()
                    .contains(&self.query.to_lowercase()))
    }
    fn state(&self, r: &Row) -> usize {
        if r.frozen() {
            3
        } else if r.problem(&self.d, true).is_empty() {
            2
        } else {
            1
        }
    }
    fn ids(&self) -> Vec<u64> {
        self.d
            .rows
            .iter()
            .filter(|r| {
                !r.frozen()
                    && self.matches(r)
                    && (self.filter == 0 || self.state(r) == self.filter)
                    && (self.selected.is_empty() || self.selected.contains(&r.id))
            })
            .map(|r| r.id)
            .collect()
    }
    fn import(&mut self, files: Vec<PathBuf>) -> R<Vec<u64>> {
        if !valid_day(&self.d.day) {
            return Err("请先更新发布日期".into());
        }
        if !self.d.targets.contains(&true) {
            return Err("请先勾选发布账号".into());
        }
        let mut paths = vec![];
        for file in files {
            if file.is_dir() {
                for f in fs::read_dir(file)? {
                    paths.push(f?.path())
                }
            } else {
                paths.push(file)
            }
        }
        let mut ids = vec![];
        let mut repeated = false;
        let batch = self.d.round + 1;
        for path in paths {
            if !path.is_file()
                || !matches!(
                    path.extension()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_lowercase()
                        .as_str(),
                    "mp4" | "mov" | "webm" | "m4v"
                )
            {
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy();
            for a in 0..self.d.accounts.len() {
                if !self.d.targets[a] { continue; }
                if self.d.rows.iter().any(|r| r.conflicts(a,&path)) {
                    repeated = true;
                    continue;
                }
                let shop = self.d.accounts[a].shop;
                let kind = match (name.contains("口播"), name.contains("展示")) {
                    (true, false) => 1,
                    (false, true) => 2,
                    _ => 0,
                };
                self.d.seq += 1;
                ids.push(self.d.seq);
                self.d.rows.push(Row {
                    id: self.d.seq,
                    batch,
                    path: path.clone(),
                    a,
                    shop,
                    sku: recognize(&name, shop, &self.d.catalog),
                    kind,
                    attach: Some(self.d.accounts[a].attach(kind)),
                    ..Default::default()
                });
            }
        }
        if ids.is_empty() {
            return Err(if repeated {"所选账号已有相同视频或无法核实同名原片。转移草稿请用「换账号」"} else {"未找到支持的视频文件"}.into());
        }
        self.d.round = batch;
        self.batch = batch;
        self.filter = 0;
        self.account = 0;
        self.selected.clear();
        self.query.clear();
        self.d.allocate(&ids);
        self.d.schedule(&ids)?;
        self.d.spread_for(&ids);
        Ok(ids)
    }
}
fn text(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").trim().into()
}
fn number(v: &Value, k: &str) -> R<usize> {
    text(v, k)
        .parse()
        .map_err(|_| "请检查选项和数字是否填写完整".into())
}
fn ask() -> rfd::FileDialog {
    rfd::FileDialog::new()
}
fn csv(s: &str) -> R<Vec<Vec<String>>> {
    let sep = if s.lines().next().unwrap_or("").contains('\t') {
        '\t'
    } else {
        ','
    };
    let mut rows = vec![];
    for line in s
        .trim_start_matches('\u{feff}')
        .lines()
        .filter(|l| !l.trim().is_empty())
    {
        let mut cells = vec![];
        let mut word = String::new();
        let mut quoted = false;
        let mut chars = line.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '"' {
                if quoted && chars.peek() == Some(&'"') {
                    word.push('"');
                    chars.next();
                } else {
                    quoted = !quoted
                }
            } else if ch == sep && !quoted {
                cells.push(word.trim().to_string());
                word.clear()
            } else {
                word.push(ch)
            }
        }
        if quoted {
            return Err("商品表不支持跨行字段".into());
        }
        cells.push(word.trim().into());
        rows.push(cells);
    }
    Ok(rows)
}
fn parse_catalog(raw: &str, shop: usize) -> R<Vec<Product>> {
    catalog::products(
        csv(raw)?
            .into_iter()
            .enumerate()
            .map(|(i, r)| ((i + 1).to_string(), r))
            .collect(),
        shop,
    )
}
fn write_copy(r: &mut Row, d: &Db) -> R<()> {
    let cfg = &d.accounts[r.a];
    let item = r.product(d).map(|p| p.name.clone());
    let voice = r
        .risks
        .iter()
        .filter(|s| !s.is_empty())
        .fold(r.voice.clone(), |v, risk| v.replace(risk.as_str(), " "));
    let out = model(
        "write",
        json!({"商品":item,"挂车":r.linked(),"文件名":r.name(),"口播":voice.chars().take(12000).collect::<String>(),"参考风格":cfg.tone.for_video(cfg,r,d),"视频类型":if r.kind==1{"口播"}else{"展示"},"偏好":cfg.style,"首选话题":cfg.tags,"禁词":d.banned}),
    )?;
    let mut candidate = r.clone();
    candidate.title = text(&out, "title");
    candidate.tags = tags(
        &out["tags"]
            .as_array()
            .ok_or("缺少话题")?
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join(" "),
    );
    candidate.cart = if r.linked() {
        text(&out, "cartTitle")
    } else {
        String::new()
    };
    let reason = candidate.validate_content(d, true, false);
    if [&candidate.title, &candidate.tags, &candidate.cart]
        .iter()
        .any(|s| {
            candidate.risks.iter().any(|risk| {
                !risk.is_empty()
                    && s.replace([' ', '＃', '#'], "")
                        .contains(&risk.replace(' ', ""))
            })
        })
    {
        return Err("生成结果包含待复核的口播用语，已保留原文案，请重新生成".into());
    }
    if !reason.is_empty() && d.cart_block(&candidate) != Some(reason.as_str()) && !["待排期", "时间冲突", "请调整过期时间"].contains(&reason.as_str())
    {
        return Err(reason.into());
    }
    *r = candidate;
    Ok(())
}

enum Msg {
    Cart(cart_scan::Update),
    Stock(usize, bool, merchant::Round),
    Delivery(Row),
    Proof(Row,Value),
    ChooseLink(u64,Value,mpsc::Sender<bool>),
    DispatchStep(u64,String),
    Receipts(Vec<(u64,Value)>,Vec<u64>, Vec<cart_scan::Update>),
    Recovered(Vec<Value>,usize),
    Identified(usize, Result<(String, String), String>),

    Status(Vec<String>, String),
    Progress(String, usize, usize),
    Result(Vec<Row>),
    End(String),
}
fn run_batch(d: Db, ids: Vec<u64>, op: &str, p: &Proxy) -> R<()> {
    if matches!(op, "write" | "rewrite")
        && d.rows.iter().any(|r| ids.contains(&r.id) && !r.processed)
    {
        return Err("请等待素材识别完成".into());
    }
    let mut work: Vec<Vec<Row>> = vec![];
    for r in d.rows.iter().filter(|r| ids.contains(&r.id)) {
        if op == "scan" {
            if r.processed && r.error.is_empty() {
                continue;
            }
            if let Some(g) = work
                .iter_mut()
                .find(|g| g[0].path == r.path && g[0].voice == r.voice && g[0].stamp == r.stamp)
            {
                if r.partial.done > g[0].partial.done {
                    g.insert(0, r.clone());
                } else {
                    g.push(r.clone());
                }
                continue;
            }
        } else if op == "write"
            && (r.title.len() > 0
                || !r.tags.is_empty()
                || !r.cart.is_empty()
                || !r.problem(&d, false).is_empty())
        {
            continue;
        }
        work.push(vec![r.clone()])
    }
    let mut fail = 0;
    let mut last = String::new();
    let n = work.len();
    if n == 0 {
        return Err("未找到符合条件的素材，请检查口播、商品和生成状态".into());
    }
    for (i, mut group) in work.into_iter().enumerate() {
        let mut r = group[0].clone();
        let _ = p.send_event(Msg::Progress(
            format!(
                "{} · {}",
                match op {
                    "scan" => "素材识别",
                    "write" | "rewrite" => "本机 AI 生成",
                    _ => "平台核对",
                },
                r.name()
            ),
            i,
            n,
        ));
        let result = (|| -> R<()> {
            if op == "scan" {
                r.error.clear();
                if r.stamp.is_empty() {
                    let name = r.name().to_owned();
                    scan(
                        &mut r,
                        |part, total, mode| {
                            let _ = p.send_event(Msg::Progress(
                                format!("转录 {part}/{total} · {mode} · {name}"),
                                i,
                                n,
                            ));
                        },
                        |row| {
                            let mut saved = group.clone();
                            for dst in &mut saved {
                                dst.partial = row.partial.clone();
                                dst.backend = row.backend.clone();
                                dst.error.clear();
                            }
                            let _ = p.send_event(Msg::Result(saved));
                        },
                    )?
                } else if stamp(&r.path)? != r.stamp {
                    return Err("原片已变化，请移出后重新导入".into());
                }
                // Persist the transcript independently of potentially slow model review.
                let mut checkpoint = group.clone();
                for dest in &mut checkpoint {
                    dest.partial = r.partial.clone();
                    dest.backend = r.backend.clone();
                    dest.stamp = r.stamp.clone();
                    dest.voice = r.voice.clone();
                    dest.len = r.len;
                    dest.thumb = r.thumb.clone();
                    dest.reused = r.reused;
                    dest.processed = false;
                    dest.error.clear();
                }
                let _ = p.send_event(Msg::Result(checkpoint));
                let _ = p.send_event(Msg::Progress(
                    format!("{} · {}", if r.reused { "已复用转录，检查口播" } else { "检查口播" }, r.name()),i,n,
                ));
                r.risks = audit(&r.voice)?;
                r.processed = true;
            } else if op == "write" || op == "rewrite" {
                if !r.problem(&d, false).is_empty() {
                    return Err("请先核对素材".into());
                }
                write_copy(&mut r, &d)?
            } else {
                return Err("未知操作".into());
            }
            Ok(())
        })();
        if let Err(e) = result {
            fail += 1;
            if op == "scan" {
                r.processed = false;
                r.error = e.to_string()
            } else {
                last = format!("{} · {e}，已保留原文案", r.name())
            }
        }
        if op == "scan" {
            for dest in &mut group {
                dest.partial = r.partial.clone();
                dest.backend = r.backend.clone();
                dest.stamp = r.stamp.clone();
                dest.voice = r.voice.clone();
                dest.len = r.len;
                dest.thumb = r.thumb.clone();
                dest.processed = r.processed;
                dest.reused = r.reused;
                dest.error = r.error.clone();
                dest.voice_reviewed = false;
                dest.risks = r.risks.clone()
            }
        } else {
            group[0] = r
        }
        if p.send_event(Msg::Result(group)).is_err() {
            break;
        }
        let _ = p.send_event(Msg::Progress("处理完成".into(), i + 1, n));
    }
    let _ = p.send_event(Msg::End(format!(
        "已处理 {} 条，失败 {fail} 条 · 尚未提交平台 {last}",
        n - fail
    )));
    Ok(())
}

fn check_before(d: &Db, r: &Row) -> R<()> {
    check_dispatch(d,r,false)
}
fn check_dispatch(d:&Db,r:&Row,due:bool)->R<()> {
    let a=d.accounts.get(r.a).ok_or("绑定账号缺失")?;
    if !valid_handle(&a.handle)||a.profile==0||(r.can_resume()&&!valid_space(&r.draft_space,a.profile)){
        return Err("发布草稿与账号配置不符".into())
    }
    if due && !(-300..=0).contains(&timing::seconds(&r.time,overnight::clock())?){
        return Err("软件定时时间已失效".into())
    }
    let reason=r.validate_for(d,true,true,due);
    if !reason.is_empty(){return Err(format!("{} · {}",r.name(),reason).into())}
    if tags(&r.tags)!=r.tags || r.tags.contains('"') || r.tags.chars().any(char::is_control) {
        return Err(format!("{} · 请检查话题格式",r.name()).into())
    }
    if r.linked() && (!(8..=24).contains(&r.product.len()) || !r.product.bytes().all(|b|b.is_ascii_digit())) {
        return Err(format!("{} · 商品 ID 无效，请核对商品链接",r.name()).into())
    }
    if r.linked() && r.product(d).is_none_or(|p| !d.usable(p) && !link_fallback::replaceable(d,r,p)) {
        return Err(format!("{} 商品已下架或待核实，请在商品库核对后再提交", r.name()).into());
    }
    if !r.confirmed
        || (!r.delivery.is_empty() && !r.can_resume())
        || r.stamp != stamp(&r.path)?
    {
        return Err(format!("{} 素材、内容或时间已变化，请取消排期后重新核对", r.name()).into());
    }
    Ok(())
}
impl App {
    pub(crate) fn overview(&self) -> Value {
        let todo = self.d.rows.iter().filter(|r| !r.removed() && !r.frozen()).count();
        let failed = self.d.rows.iter().filter(|r| !r.removed() && !r.error.is_empty() && (r.delivery.is_empty() || r.uncertain())).count();
        let pending = self
            .d
            .rows
            .iter()
            .filter(|r| r.confirmed && r.delivery.is_empty())
            .count();
        json!({"busy":self.busy,"progress":self.progress,"total":self.d.rows.iter().filter(|r| !r.removed() && (r.delivery.is_empty() || r.uncertain())).count(),"todo":todo,"failed":failed,"pending":pending,"msg":self.msg})
    }
    fn deliverable(&self) -> Vec<Row> {
        let mut rows:Vec<_>=self.d
            .rows
            .iter()
            .filter(|r| {
                r.confirmed && !self.armed.contains_key(&r.id) && (r.delivery.is_empty() || r.can_resume()) && (self.focus == 0 || r.id == self.focus)
            })
            .cloned()
            .collect();
        rows.sort_by_key(|r|(r.time.clone(),r.id));
        rows
    }
    fn submit_selection(&mut self,list:Vec<Row>,proxy:Proxy)->R<()> {
        if self.worker_stopped{return Err("请先重开工具箱，恢复已保存的任务".into())}
        for r in &list {
            check_before(&self.d, r)?
        }
        let unresolved=self.d.rows.iter().filter(|r|r.needs_receipt()&&list.iter().any(|item|r.blocks_delivery(item))).map(|r|r.id).collect::<Vec<_>>();
        let report=if self.focus==0 || list.len()>1 {batch_report::selection(&list)}else{vec![]};
        if let Err(e)=self.authorize(list,overnight::clock()).and_then(|_|self.persist_batch(&report)){
            self.armed=self.d.grants.clone();
            self.queue.clear();
            return Err(e)
        }
        self.pause_reason.clear();
        self.modal.clear();
        self.msg=self.timers_summary();
        if !unresolved.is_empty(){
            return self.reconcile(unresolved,vec![],proxy)
        }
        self.pump(proxy)?;
        Ok(())
    }
    fn next_delivery(&mut self, proxy: Proxy) -> R<()> {
        self.dispatch_next(proxy,false)
    }
    fn dispatch_next(&mut self,proxy:Proxy,due:bool)->R<()> {
        self.busy = false;
        if self.queue.is_empty() {
            self.msg = self.timers_summary();
            return Ok(());
        }
        if cfg!(feature = "test-doubles") {
            return Err("测试环境禁止上传或发布".into());
        }
        let mut r = self.queue.remove(0);
        check_dispatch(&self.d,&r,due)?;
        let clock=overnight::clock();
        let local=!due && timing::local(&r.time,clock);
        let submitted_on = clock.date().to_string();
        let slot=if local{r.time.get(..10).ok_or("排期时间格式错误")?}else{&submitted_on};
        self.d.check_quota(std::slice::from_ref(&r), slot)?;
        if r.linked() && self.available(r.a,slot)==0 {
            return Err("可用名额已预留，未提交，请核对挂车额度".into())
        }
        if local {
            self.arm_local(&[r],clock)?;
            self.persist_grants()?;
            self.total=self.total.saturating_sub(1);
            return self.next_delivery(proxy)
        }
        let mut staged = self.d.clone();
        staged.claim_delivery(&r,due,clock)?;
        r.submitted_on = submitted_on;
        let account = self.d.accounts[r.a].clone();
        let early = r.can_resume() && ["识别作品标题和简介","填写作品标题","等待视频上传完成"]
            .iter().any(|stage| r.delivery.starts_with(&format!("停在「{stage}」")));
        let alternatives:Vec<_>=link_fallback::options(&self.d,&r).into_iter().map(|p|json!({"product":p.id,"productName":p.name,"url":p.url})).collect();
        let skip=r.product(&self.d).is_some_and(|p|p.stock.state=="已下架");
        let payload = json!({"alternatives":alternatives,"skipOriginal":skip,"len":r.len,"early":early,"localDue":due,"resume":if r.can_resume(){r.draft_space.as_str()}else{""},"path":r.path,"title":r.title,"tags":r.tags,"time":r.time,"handle":account.handle,"product":r.product(&self.d).map(|g|&g.id),"productName":r.product(&self.d).map(|g|&g.name),"url":r.product(&self.d).map(|g|&g.url),"cart":r.linked().then_some(&r.cart),"submit":true});
        r.immediate=due;
        staged.save()?;
        self.d = staged;
        self.dispatching=Some(r.id);
        self.dispatch_step="准备发布素材".into();
        self.busy = true;
        self.msg = format!(
            "正在交接 Ego Lite · 第 {} / {} 条 · {}",
            self.total - self.queue.len(),
            self.total,
            r.name()
        );
        std::thread::spawn(move || {
            let planned=r.clone();
            let notify=proxy.clone();
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            match design::prepare(&r,payload){
                Ok(request)=>{
                    match dispatch(&account,request,r.id,&proxy){
                        Ok(v) if v["status"]=="作品管理已确认"=>{
                            let _=proxy.send_event(Msg::Proof(r,v));return;
                        }
                        Ok(v)=>{
                            r.delivery=v["status"].as_str().unwrap_or("发布结果待核对，请勿重复提交").into();
                            r.draft_space=text(&v,"draftSpace");
                        }
                        Err(e)=>{r.delivery=format!("交接未确认 · {e}，请先核对平台");r.draft_space.clear();}
                    }
                },
                Err(e)=>{
                    if !r.can_resume(){r.submitted_on.clear();r.delivery.clear();}
                    let _=proxy.send_event(Msg::Delivery(r));
                    let _=proxy.send_event(Msg::End(format!("合成发布素材失败，未提交 · {e}")));
                    return;
                }
            }
            let _ = proxy.send_event(Msg::Delivery(r));
            })).is_err(){
                let mut r=planned;
                r.delivery="交接未确认 · 处理异常，请先核对平台".into();
                r.draft_space.clear();
                let _=notify.send_event(Msg::Delivery(r));
            }
        });
        Ok(())
    }
    fn start(&mut self, ids: Vec<u64>, op: String, p: Proxy) -> R<()> {
        if op == "login" && cfg!(feature = "test-doubles") {
            self.status = self
                .d
                .accounts
                .iter()
                .map(|a| format!("离线测试 {}", a.profile))
                .collect();
            self.refresh_portraits();
            self.model = "离线测试".into();
            return Ok(());
        }
        self.d.save()?;
        let d = self.d.clone();
        self.busy = true;
        self.modal.clear();
        self.progress = (0, 1);
        self.connecting = op == "login";
        if op=="scan"{
            let targets=self.d.rows.iter().filter(|r|ids.contains(&r.id)).map(|r|r.a).collect::<BTreeSet<_>>();
            self.scan_cart(p.clone(),targets.into_iter().filter(|&a|a<self.d.accounts.len() && self.cart_stale(a)).collect());
        }
        if self.connecting {
            self.refresh_portraits();
        }
        self.msg = if self.connecting { "正在核对账号与本机模型…" } else { "准备处理…" }.into();
        std::thread::spawn(move || {
            if op == "login" {
                let status = d
                    .accounts
                    .iter()
                    .map(|account| std::panic::catch_unwind(std::panic::AssertUnwindSafe(||login_with_quota(account,&p)))
                        .map(|v|v.unwrap_or_else(|e|health::failure(&e.to_string()))).unwrap_or_else(|_|"未连接 · 核对异常".into()))
                    .collect();
                let m = model("model", json!({}))
                    .ok()
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_else(|| "请检查本机模型".into());
                let _ = p.send_event(Msg::Status(status, m));
                return;
            }
            if let Err(e) = run_batch(d, ids, &op, &p) {
                let _ = p.send_event(Msg::End(e.to_string()));
            }
        });
        Ok(())
    }
    fn act(&mut self, v: Value, proxy: Proxy) -> R<()> {
        let key = text(&v, "action");
        let (op, arg) = key.split_once(':').unwrap_or((&key, ""));
        let i = arg.parse::<usize>().unwrap_or_default();
        if op=="calendar" {
            if let Some(r)=self.d.rows.iter().find(|r|r.id==i as u64){
                self.calendar_day=r.time.get(..10).unwrap_or("").to_owned();
                self.page=1;
                self.modal.clear();
            }
            return Ok(())
        }
        if op == "nav" {
            if i==1 {self.calendar_day.clear()}
            self.page = i.min(5);
            self.modal.clear();
            return Ok(());
        }
        if op == "close" {
            self.modal.clear();
            return Ok(());
        }
        if self.busy {
            return Ok(());
        }
        if !self.armed.is_empty() && op=="bindprofile"{
            return Err("请先取消自动提交再更换发布账号".into())
        }
        if self.syncing.is_some()
            && matches!(
                op,
                "submit"
                    | "send"
                    | "sendbatch" | "publishone" | "publishall" | "publishday"
                    | "confirm"
                    | "allocate"
                    | "catalog"
                    | "paste"
                    | "saveaccount"
                    | "saveedit" | "reassign"
            )
        {
            return Err("正在核对商品状态，请完成后再操作".into());
        }
        self.msg.clear();
        let ids = self.ids();
        match op {
            "addaccount" | "checklogin" | "reopenlogin" | "cancellogin" | "profiles"
            | "bindprofile" => return self.account_action(op, &v, proxy),
            "shoplogin" | "syncshop" | "syncprofile" | "daily" | "cancelshop" | "shopprofiles"
            | "bindshop" | "newshopprofile" => {
                return self.stock_action(op, &v, proxy);
            }
            "addshop" => {
                let name = text(&v, "storeName");
                if name.is_empty() || name.chars().count() > 60 || self.d.shops.contains(&name) {
                    return Err("店铺名为空或已存在".into());
                }
                self.shop = self.d.shops.len();
                self.d.shops.push(name);
            }
            "saveproof" => {
                if !matches!(self.modal.as_str(),""|"review"|"send"){return Err("请先关闭其他编辑窗口".into())}
                design::save(self,&v)?;
                if self.modal=="send" {self.modal.clear();}
            }
            "checkhealth"|"creatorlogin" => return self.account_health_action(op,arg,proxy),
            "refreshquota" => {self.scan_cart(proxy,(0..self.d.accounts.len()).collect());return Ok(())},
            "recoverpublished" => return self.recover_published(proxy,true),
            "connect" => return self.start(vec![], "login".into(), proxy),
            "target" if i < self.d.accounts.len() => self.d.targets[i] = !self.d.targets[i],
            "file" | "folder" => {
                let files = if op == "file" {
                    ask()
                        .add_filter("视频", &["mp4", "mov", "webm", "m4v"])
                        .pick_files()
                        .unwrap_or_default()
                } else {
                    ask().pick_folder().into_iter().collect()
                };
                if !files.is_empty() {
                    let ids = self.import(files)?;
                    return self.start(ids, "scan".into(), proxy);
                }
            }
            "scan" | "write" | "rewrite" => return self.start(ids, op.into(), proxy),
            "date" => {
                let value = if arg.is_empty() {
                    text(&v, "day")
                } else {
                    day(i as i64)
                };
                if !valid_day(&value) {
                    return Err("日期范围为今天起 14 天".into());
                }
                self.d.day = value;
                self.msg = "已选日期，点击「应用定时规则」重排当前列表".into()
            }
            "schedule" => {
                self.d.schedule(&ids)?;
                self.msg = format!(
                    "已按 {} 的定时规则智能打散，优先交替口播和展示，尽量错开同货号。超出容量的保留为待排期。",
                    self.d.day
                )
            }
            "moveaccount" | "moveshop" if self.page==0 && !ids.is_empty() => self.modal=op.into(),
            "reassign" if self.page==0 && matches!(self.modal.as_str(),"moveaccount"|"moveshop") => return self.reassign(&ids,&v),
            "preview" | "review" | "confirmremove" | "goods" | "approvewrite" => {
                self.modal = op.into()
            }
            "allocate" => {
                self.d.allocate(&ids);
                self.msg = "已应用链接分配规则，保留手动选择".into();
                self.modal.clear()
            }
            "pick" if i < self.d.ratios.len() => self.d.mode = i,
            "mode" => {
                let m = number(&v, "mode")?;
                if m < self.d.ratios.len() {
                    self.d.mode = m
                }
            }
            "ratio" => {
                let pair = (number(&v, "first")?, number(&v, "second")?);
                if !(1..100).contains(&pair.0) || pair.1 > 99 {
                    return Err("请填写 1–99 和 0–99".into());
                }
                self.d.mode = self
                    .d
                    .ratios
                    .iter()
                    .position(|r| r == &pair)
                    .unwrap_or_else(|| {
                        self.d.ratios.push(pair);
                        self.d.ratios.len() - 1
                    })
            }
            "words" => self.d.banned = text(&v, "words"),
            "addword" => {
                for term in self.d.rows.iter().filter(|r|!r.removed()).flat_map(|r| &r.risks) {
                    if !self.d.banned.contains(term) {
                        self.d.banned.push_str(&format!(" {term}"))
                    }
                }
            }
            "account" | "pref" if i < self.d.accounts.len() => {
                self.focus = i as u64;
                self.modal = op.into()
            }
            "saveaccount" if self.modal == "account" => {
                let a = self.focus as usize;
                let mut draft=self.d.clone();
                draft.apply_account_rule(a,&v)?;
                draft.save()?;
                self.d=draft;
                self.msg = "规则已保存。新导入按新规则排期，现有视频可点「应用定时规则」。已授权任务不重排。".into();
                self.modal.clear()
            }
            "savepref" if self.modal == "pref" => {
                let cfg = &mut self.d.accounts[self.focus as usize];
                if v["styleHandle"] != cfg.handle {
                    return Err("账号已切换，请重新打开生成偏好".into());
                }
                let tone = style::Tone::from_form(&v, &cfg.handle)?;
                let t = tags(&text(&v, "tags"));
                if t.split_whitespace().count() > 5 {
                    return Err("话题最多 5 个".into());
                }
                cfg.tone = tone;
                cfg.tags = t;
                cfg.style = text(&v, "style");
                self.modal.clear()
            }
            "filter" => {
                self.filter = i;
                self.selected.clear()
            }
            "newbatch" => {
                self.batch = self.d.round + 1;
                self.query.clear();
                self.account = 0;
                self.selected.clear();
                self.filter = 0;
            }
            "batch" => {
                self.batch = number(&v, "batch")? as u64;
                self.selected.clear();
                self.filter = 0
            }
            "find" => {
                self.query = text(&v, "query");
                self.account = number(&v, "account")?;
                self.selected.clear()
            }
            "check" => {
                if !self.selected.remove(&(i as u64)) {
                    self.selected.insert(i as u64);
                }
            }
            "all" => {
                if self.selected.is_empty() {
                    self.selected.extend(ids)
                } else {
                    self.selected.clear()
                }
            }
            "remove" if self.modal == "confirmremove" && !self.selected.is_empty() => {
                self.change_drafts(&ids,true)?;
                self.msg="已移至已移除，保留素材和文案。恢复后需重新排期".into();
                self.selected.clear();
                self.modal.clear();
                if !self.d.rows.iter().any(|r| !r.removed() && r.batch == self.batch) {
                    self.batch = 0
                }
            }
            "restorehistory" => {
                let keys:Vec<u64>=serde_json::from_value(v["keys"].clone()).map_err(|_|"未选择要恢复的记录")?;
                self.change_drafts(&keys,false)?;
                self.selected.clear();
                self.account=0;
                self.query.clear();
                self.batch=0;
                self.filter=0;
                self.msg="草稿已恢复至全部批次，请重新安排时间".into();
            }
            "localsku" if self.page == 2 && self.modal.is_empty() && self.syncing.is_none() => {
                let sku = text(&v, &format!("sku_{arg}")).to_uppercase();
                if sku.chars().count() > 64
                    || sku.chars().any(char::is_control)
                    || !sku.chars().any(char::is_alphanumeric)
                {
                    return Err("请输入有效货号，最多 64 个字符".into());
                }
                let mut d = self.d.clone();
                if d.rows
                    .iter()
                    .any(|r| r.shop == self.shop && r.product == arg && r.frozen())
                {
                    return Err("已排期商品不可修改货号".into());
                }
                let g = d
                    .catalog
                    .iter_mut()
                    .find(|g| {
                        g.shop == self.shop
                            && g.id == arg
                            && g.stock.from_shop
                            && (g.sku.is_empty() || g.stock.local_sku)
                    })
                    .ok_or("商品已变化，请重新核对")?;
                g.sku = sku.clone();
                g.stock.local_sku = true;
                d.save()?;
                self.d = d;
                self.msg = format!("本地货号已保存 · {sku}，不会修改抖店");
            }
            "shop" if i < self.d.shops.len() => self.shop = i,
            "sort" => self.asc = !self.asc,
            "rename" => {
                let name = text(&v, "name");
                if !name.is_empty() {
                    self.d.shops[self.shop] = name
                }
            }
            "template" => {
                if self.page != 2 || !self.modal.is_empty() {
                    return Err("请从商品库下载模板".into());
                }
                if let Some(message) = catalog::download()? {
                    self.msg = message
                }
                return Ok(());
            }
            "catalog" | "paste" => {
                let items = if op == "catalog" {
                    let Some(items) = catalog::pick(self.shop)? else {
                        return Ok(());
                    };
                    items
                } else {
                    parse_catalog(&text(&v, "catalog"), self.shop)?
                };
                let count = items.len();
                let mut catalog = self.d.catalog.clone();
                for mut item in items {
                    if let Some(old) = catalog
                        .iter_mut()
                        .find(|p| p.shop == item.shop && p.id == item.id)
                    {
                        if self
                            .d
                            .rows
                            .iter()
                            .any(|r| r.frozen() && r.product == item.id && r.shop == item.shop)
                            && (old.url != item.url || old.sku != item.sku || old.name != item.name)
                        {
                            return Err("已排期商品不可改变链接或款式".into());
                        }
                        item.stock = old.stock.clone();
                        item.stock.sold_at.clear();
                        item.stock.from_shop = false;
                        item.stock.generated_url = false;
                        item.stock.local_sku = false;
                        *old = item
                    } else {
                        catalog.push(item)
                    }
                }
                let old_checks = self.d.checks.clone();
                if let Some(c) = self.d.checks.get_mut(&self.shop)
                    && c.enabled
                {
                    c.failed = true;
                    c.retry = 0;
                    c.message = "商品表有更新，等待核对".into();
                }
                let old = std::mem::replace(&mut self.d.catalog, catalog);
                if let Err(e) = self.d.save() {
                    self.d.catalog = old;
                    self.d.checks = old_checks;
                    return Err(e);
                }
                self.modal.clear();
                self.msg = format!(
                    "已将 {count} 行商品导入「{}」，可在工作台预览分配",
                    self.d.shops[self.shop]
                );
                return Ok(());
            }
            "edit" => {
                if !self.d.rows.iter().any(|r| r.id == i as u64 && !r.removed() && !r.frozen()) {
                    return Err("素材已移出或已排期，请刷新后核对".into());
                }
                self.focus = i as u64;
                self.modal = "edit".into()
            }
            "saveedit" if self.modal == "edit" => {
                let d = &self.d;
                let mut r = d
                    .rows
                    .iter()
                    .find(|r| r.id == self.focus && !r.removed() && !r.frozen())
                    .ok_or("请先取消排期")?
                    .clone();
                let original = r.clone();
                let old_shop = r.shop;
                let old_id = r.product.clone();
                let old_a = r.a;
                r.kind = u8::try_from(number(&v, "kind")?)?;
                r.shop = number(&v, "shop")?;
                r.a = number(&v, "account")?;
                if r.a >= d.accounts.len()
                    || r.shop >= d.shops.len()
                    || r.kind > 2
                {
                    return Err("请重新选择账号、店铺和视频类型".into());
                }
                if old_a != r.a && d.rows.iter().any(|x| x.conflicts(r.a,&r.path)) {
                    return Err("目标账号已有相同视频或无法核实同名原片，原草稿已保留".into());
                }
                let choice = number(&v, "attachment")?;
                r.custom_attach = choice != 0;
                r.attach = Some(match choice {
                    0 => d.accounts[r.a].attach(r.kind),
                    1 => true,
                    2 => false,
                    _ => return Err("请重新选择挂车方式".into()),
                });
                r.sku = text(&v, "sku").to_uppercase();
                r.product = text(&v, "product");
                if r.product == "keep"
                    && old_shop == r.shop
                    && r.linked()
                    && r.sku == self.d.rows.iter().find(|x| x.id == r.id).unwrap().sku
                {
                    r.product = old_id.clone();
                    r.manual = false
                } else {
                    if r.product == "keep" {
                        r.product.clear()
                    }
                    r.manual = !r.product.is_empty() && r.linked();
                }
                if r.manual {
                    let g = d
                        .catalog
                        .iter()
                        .find(|g| g.id == r.product && g.shop == r.shop)
                        .ok_or("商品与店铺不匹配")?;
                    if !d.usable(g) {
                        return Err("商品不在售或尚未核实，请重新选品".into());
                    }
                    r.sku = g.sku.clone()
                } else if text(&v, "product") != "keep" || !r.linked() {
                    r.product.clear()
                }
                if r.product!=old_id {r.original_product.clear();}
                let voice = text(&v, "voice");
                if voice == r.voice && !r.risks.is_empty() {
                    r.voice_reviewed = text(&v, "voiceReview") == "1" && r.processed;
                }
                if voice != r.voice {
                    r.voice_reviewed = false;
                    r.voice = voice;
                    r.partial = PartialSpeech::default();
                    r.reused = false;
                    r.backend = "手动校对".into();
                    r.risks.clear();
                    r.processed = false;
                    r.error.clear()
                }
                r.title = text(&v, "title");
                r.tags = tags(&text(&v, "tags"));
                r.cart = if r.linked() {
                    text(&v, "cart")
                } else {
                    String::new()
                };
                r.time = text(&v, "time");
                if old_a != r.a { r.pinned = false; }
                if r.time != original.time {
                    r.pinned = !r.time.is_empty();
                    if r.pinned && d.rows.iter().any(|x| x.id!=r.id && x.a==r.a && !x.removed() && x.time==r.time){
                        return Err("该账号此时间已有视频，请选择其他时间".into());
                    }
                }
                if r.tags.split_whitespace().count() > 5 || r.cart.chars().count() > 10 {
                    return Err("最多 5 个话题，商品标题最多 10 字".into());
                }
                if !r.time.is_empty()
                    && (!r.time.get(..10).is_some_and(valid_day)
                        || chrono::NaiveDateTime::parse_from_str(&r.time, "%Y-%m-%dT%H:%M")
                            .is_err())
                {
                    return Err("时间格式或范围无效".into());
                }
                if old_a==r.a && !r.time.is_empty() && let Some(reason)=d.cart_block(&r) {
                    return Err(reason.into());
                }
                let id = r.id;
                let redo = !r.processed;
                let keep = text(&v, "product") == "keep" && !r.product.is_empty();
                let moved = r.a != old_a;
                let reorder = moved || old_shop != r.shop || r.kind != original.kind
                    || r.sku != original.sku || r.time != original.time || r.linked()!=original.linked();
                let mut next = self.d.clone();
                *next.rows.iter_mut().find(|x| x.id == id).unwrap() = r;
                if !keep { next.allocate(&[id]); }
                if reorder { next.settle(&[original])?; }
                next.save()?;
                self.d=next;
                if moved { self.account=0; self.filter=0; self.selected.clear(); }
                self.modal.clear();
                if redo {
                    return self.start(vec![id], "scan".into(), proxy);
                }
                if reorder { self.msg="修改已保存，已按账号和日期智能打散".into(); }
                return Ok(());
            }
            "recheck" if matches!(self.page,1|5) && self.modal.is_empty() && i>0=>{
                return self.reconcile(vec![i as u64],vec![],proxy)
            }
            "resolve" if !self.armed.contains_key(&(i as u64)) && self.d.rows.iter().any(|r|r.id==i as u64 && r.uncertain()) => {
                self.focus=i as u64;
                self.modal="resolve".into()
            }
            "resolved" if self.modal=="resolve" => {
                let mut d=self.d.clone();
                let r=d.rows.iter_mut().find(|r|r.id==self.focus && r.uncertain()).ok_or("请刷新后核对任务")?;
                if text(&v,"ack")!="已核对" {return Err("请先到创作者中心核对，然后输入「已核对」".into())}
                r.draft_space.clear();
                match text(&v,"outcome").as_str() {
                    "sent"=>{
                        if r.submitted_on.is_empty() || r.before_click(){
                            let date=text(&v,"actualDate");
                            if date>quota::today() || NaiveDate::parse_from_str(&date,"%Y-%m-%d")?.to_string()!=date{
                                return Err("请核实实际提交日期".into())
                            }
                            r.submitted_on=date;
                        }
                        r.delivery="已人工核对定时".into()
                    }
                    "restore" if r.before_click() && r.confirmed=>{
                        r.delivery.clear();
                        r.submitted_on.clear();
                        check_before(&d, d.rows.iter().find(|x| x.id==self.focus).ok_or("记录缺失")?)?;
                    }
                    "absent"=>{
                        r.delivery.clear();
                        r.submitted_on.clear();
                        r.confirmed=false;
                    }
                    _=>return Err("未确认结果时请保留原记录".into()),
                }
                d.save()?;
                self.d=d;
                self.modal.clear();
                self.quota_changed(&[self.focus],true,proxy);
                self.msg="本地记录已更新，已授权任务将按原计划继续".into();
            }
            "disarm" if !self.busy => {
                self.cancel_grant(i as u64)?;
                self.msg="已取消自动提交，保留本地排期".into();
                return Ok(());
            }
            "send" | "sendbatch" => {
                if op=="send"&&i==0{return Err("未选择视频".into())}
                self.focus = if op == "send" { i as u64 } else { 0 };
                if self.deliverable().is_empty() {
                    return Err("请先确认有效排期".into());
                }
                self.modal = "send".into()
            }
            "submit" | "publishone" | "publishall" | "publishday" => {
                if op=="submit" {
                    if self.modal!="send"{return Err("请先核对排期".into())}
                }else{
                    if !self.modal.is_empty() || !matches!(self.page,1|5) ||
                        (op=="publishone" && i==0) || (op=="publishall" && (self.page!=5 || !arg.is_empty())){
                        return Err("请刷新并重新选择发布任务".into())
                    }
                    self.focus=if op=="publishone"{i as u64}else{0};
                }
                let mut list = self.deliverable();
                if op=="publishday" {
                    if self.page!=1||!valid_day(arg){return Err("请选择有效排期日".into())}
                    let account=v["calendarAccount"].as_u64();
                    list.retain(|r|r.time.get(..10)==Some(arg)&&account.is_none_or(|a|r.a as u64==a));
                    if !v["ids"].as_array().is_some_and(|ids|ids.len()==list.len()&&list.iter().all(|r|ids.contains(&json!(r.id)))){
                        return Err("当日计划已更新，请重新核对".into())
                    }
                }
                if list.is_empty() {
                    return Err("没有待交接的任务".into());
                }
                if cfg!(feature="test-doubles"){return Err("测试环境禁止上传或发布".into())}
                return self.submit_selection(list,proxy);
            }
            "confirm" if self.modal == "review" => {
                let ready: Vec<_> = self
                    .d
                    .rows
                    .iter()
                    .filter(|r| ids.contains(&r.id) && r.problem(&self.d, true).is_empty())
                    .map(|r| r.id)
                    .collect();
                for r in &mut self.d.rows {
                    if ready.contains(&r.id) {
                        r.confirmed = true
                    }
                }
                self.modal.clear();
                self.calendar_day=self.d.rows.iter().filter(|r|ready.contains(&r.id)).map(|r|r.time.get(..10).unwrap_or("")).min().unwrap_or("").to_owned();
                self.page = 1;
                self.selected.clear()
            }
            "cancel" => {
                self.cancel_grant(i as u64)?;
                if let Some(r) = self
                    .d
                    .rows
                    .iter_mut()
                    .find(|r| r.id == i as u64 && r.delivery.is_empty())
                {
                    r.confirmed = false;
                    let account = r.a;
                    self.d.refresh_cart_rules(account);
                }
            }
            _ => {}
        }
        // Filters, dialog state and selection are transient. Avoid touching the
        // SQLite plan or taking a writer lock on navigation.
        match op {
            "addshop" | "target" | "date" | "schedule" | "allocate" | "pick" | "mode" | "ratio"
            | "words" | "addword" | "savepref" | "rename"
            | "confirm" | "cancel" => self.d.save(),
            _ => Ok(()),
        }
    }
}

mod storage;
pub(crate) use storage::publish_summary;
mod view;
#[cfg(test)]
mod tests {
    use super::*;
    fn batch() -> App {
        let mut a = App::default();
        a.d.targets = vec![true, true];
        a.d.catalog=parse_catalog("货号,商品名称,商品ID,商品链接,销量\nK801,牛仔裤,109,https://example.org/109,4\nK801,牛仔裤,110,https://example.org/110,40",0).unwrap();
        a.d.catalog.push(Product {
            shop: 1,
            id: "111".into(),
            ..a.d.catalog[0].clone()
        });
        a.d.round = 1;
        for i in 0..6 {
            a.d.rows.push(Row {
                id: i + 1,
                batch: 1,
                a: (i / 3) as usize,
                shop: (i / 3) as usize,
                kind: 1,
                path: PathBuf::from(format!("K801_口播_{i}.mp4")),
                voice: "版型".into(),
                processed: true,
                ..Default::default()
            })
        }
        a.d.allocate(&a.ids());
        a
    }
    #[test]
    fn cart_rules_isolate_accounts_preserve_overrides_and_legacy_plans() {
        let mut d = batch().d;
        let mut old = serde_json::to_value(&d.accounts[0]).unwrap();
        old.as_object_mut().unwrap().remove("speech_cart");
        old.as_object_mut().unwrap().remove("display_cart");
        let legacy: Account = serde_json::from_value(old).unwrap();
        assert!(legacy.attach(1) && !legacy.attach(2));
        d.rows[0].cart = "原商品标题".into();
        d.rows[1].confirmed = true;
        d.rows[2].custom_attach = true;
        d.accounts[0].speech_cart = false;
        d.refresh_cart_rules(0);
        assert!(d.rows[0].product(&d).is_none() && d.rows[0].cart.is_empty());
        assert!(
            d.rows[1..]
                .iter()
                .all(|r| r.linked() && r.product(&d).is_some())
        );
        d.rows[0].voice.clear();
        assert!(d.rows[0].problem(&d, false).contains("口播"));
        d.rows[0].kind = 2;
        d.accounts[0].display_cart = true;
        d.refresh_cart_rules(0);
        assert_eq!(d.rows[0].product, "110");
        assert!(d.rows[0].problem(&d, false).is_empty());
        let saved: Db = serde_json::from_slice(&serde_json::to_vec(&d).unwrap()).unwrap();
        assert!(saved.accounts[0].display_cart && !saved.accounts[1].display_cart);
        assert!(saved.rows[0].linked() && saved.rows[2].custom_attach);
    }
    #[test]
    fn ratios_and_manual() {
        let mut a = batch();
        assert_eq!(a.d.rows.iter().filter(|r| r.product == "110").count(), 2);
        assert_eq!(a.d.rows.iter().filter(|r| r.product == "111").count(), 3);
        let id = a.d.rows.iter_mut().find(|r| r.product == "109").unwrap();
        id.manual = true;
        a.d.mode = 0;
        a.d.allocate(&a.ids());
        assert_eq!(a.d.rows.iter().filter(|r| r.product == "109").count(), 1);
        assert_eq!(recognize("K8019_口播.mp4", 0, &a.d.catalog), "");
    }
    #[test]
    fn midnight_capacity() {
        let mut a = batch();
        a.d.accounts[0].count = 2;
        a.d.schedule(&a.ids()).unwrap();
        assert_eq!(a.d.rows[0].time, format!("{}T00:00", day(1)));
        assert_eq!(a.d.rows.iter().filter(|r| r.time.is_empty()).count(), 1);
        assert!(
            a.d.rows
                .iter()
                .all(|r| r.time.is_empty() || r.time.starts_with(&day(1)))
        );
    }
    #[test]
    fn review_only_blocks_scheduling_but_bans_still_block_drafting() {
        let mut a = batch();
        a.d.schedule(&a.ids()).unwrap();
        let mut r = a.d.rows[0].clone();
        r.voice = "暖冬我觉得过冬都够了".into();
        r.risks = vec!["过冬都够了".into()];
        r.title = "日常搭配".into();
        r.tags = "#男装".into();
        r.cart = "直筒牛仔裤".into();
        assert!(r.problem(&a.d, false).is_empty());
        assert!(r.validate_content(&a.d, true, false).is_empty());
        assert!(r.problem(&a.d, true).contains("口播需复核"));
        r.voice_reviewed = true;
        assert!(r.problem(&a.d, true).is_empty());
        r.voice = "全网最低".into();
        assert!(r.problem(&a.d, false).contains("全网最低"));
        r.voice = "版型".into();
        r.voice_reviewed = false;
        r.title = "全网最低".into();
        assert!(r.validate_content(&a.d, true, false).contains("全网最低"));
    }
    #[cfg(not(feature = "test-doubles"))]
    #[test]
    #[ignore = "explicit isolated speech review sample and local model required"]
    fn local_draft_with_review() {
        ROOT.set(PathBuf::from(
            std::env::var_os("AIX_STYLE_MODEL_ROOT").unwrap(),
        ))
        .unwrap();
        let d: Db = serde_json::from_slice(
            &fs::read(std::env::var_os("AIX_STYLE_FIXTURE").unwrap()).unwrap(),
        )
        .unwrap();
        let mut r = d.rows[0].clone();
        assert!(r.needs_review() && r.problem(&d, false).is_empty());
        assert_eq!(
            App {
                d: d.clone(),
                ..Default::default()
            }
            .snapshot()["rows"][0]["canWrite"],
            true
        );
        write_copy(&mut r, &d).unwrap();
        assert!(r.problem(&d, true).contains("口播需复核"));
        println!("draft {} {} | {}", r.title, r.tags, r.cart);
    }
    #[test]
    fn guards() {
        let mut a = batch();
        a.d.schedule(&a.ids()).unwrap();
        let mut r = a.d.rows[0].clone();
        r.title = "日常搭配".into();
        r.tags = tags("#一 #一 #二");
        r.cart = "直筒牛仔裤".into();
        assert_eq!(r.tags, "#一 #二");
        assert!(r.problem(&a.d, true).is_empty());
        for field in 0..4 {
            let mut test = r.clone();
            match field {
                0 => test.voice = "全网最低".into(),
                1 => test.title = "全网最低".into(),
                2 => test.tags = "#全网最低".into(),
                _ => test.cart = "全网最低".into(),
            };
            assert!(!test.problem(&a.d, true).is_empty())
        }
        r.tags = tags("1 2 3 4 5 6");
        assert!(!r.problem(&a.d, true).is_empty());
        r.confirmed = true;
        a.d.rows[0] = r;
        assert!(!a.ids().contains(&a.d.rows[0].id));
    }
    #[test]
    fn snapshots_hide_paths_and_transcripts() {
        let mut a = batch();
        a.d.rows[0].path = PathBuf::from("private-folder/clip.mp4");
        a.d.rows[0].partial.text = "partial-private".into();
        let data = a.snapshot();
        assert_eq!(data["rows"][0]["name"], "clip.mp4");
        assert!(!data.to_string().contains("private-folder"));
        assert!(!data.to_string().contains("partial-private"));
        assert!(data["rows"][0]["voice"].is_null());
        a.modal = "edit".into();
        a.focus = 1;
        assert_eq!(a.snapshot()["rows"][0]["voice"], "版型");
    }
    #[test]
    fn drafts_are_reversible_and_do_not_reopen_receipts(){
        let mut a=App::default();
        a.d.rows=vec![Row{id:1,path:"a.mov".into(),title:"文案".into(),time:"2099-01-01T01:00".into(),..Default::default()},
            Row{id:2,confirmed:true,..Default::default()},
            Row{id:3,delivery:"待核对".into(),..Default::default()}];
        for i in [2,3]{assert!(a.prepare_drafts(&[1,i],true).is_err())}
        a.d=a.prepare_drafts(&[1],true).unwrap();
        assert!(a.ids().is_empty());
        assert!(a.d.rows[0].time.is_empty());
        assert_eq!(a.prepare_drafts(&[1],false).unwrap().rows[0].title,"文案");
        a.d.rows.push(Row{id:4,path:"A.mov".into(),..Default::default()});
        assert!(a.prepare_drafts(&[1],false).is_err());
    }

    #[test]
    fn import_and_dedup() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("K801_展示.mp4");
        fs::write(&file, []).unwrap();
        let mut a = App::default();
        a.d.targets = vec![true, true];
        let ids = a.import(vec![file.clone()]).unwrap();
        assert_eq!(ids.len(), 2);
        assert_eq!(a.d.rows[0].kind, 2);
        assert!(a.import(vec![file]).is_err())
    }
}

#[cfg(test)]
mod resume {
    use super::*;
    #[test]
    fn no_replay_after_restart() {
        let mut app = App::default();
        let t = tempfile::NamedTempFile::new().unwrap();
        let r = Row {
            confirmed: true,
            id: 1,
            path: t.path().into(),
            kind: 2,
            stamp: stamp(t.path()).unwrap(),
            time: format!("{}T00:00", day(1)),
            processed: true,
            title: "穿搭".into(),
            tags: "#展示".into(),
            ..Default::default()
        };
        app.d.rows.push(r.clone());
        assert!(check_before(&app.d, &r).is_ok());
        fs::write(t.path(), b"changed").unwrap();
        assert!(check_before(&app.d, &r).is_err());
        app.d.rows[0].delivery = "交接中".into();
        let raw = serde_json::to_vec(&app.d).unwrap();
        app.d = serde_json::from_slice(&raw).unwrap();
        assert!(app.deliverable().is_empty());
        assert!(app.ids().is_empty());
    }
}

// The main window owns the publisher. Background work and its results outlive tab changes.
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use tauri::Manager;
static ROOT: OnceLock<PathBuf> = OnceLock::new();
#[derive(Clone)]
struct Proxy(Arc<mpsc::Sender<Msg>>);
impl Proxy {
    fn send_event(&self, msg: Msg) -> Result<(), ()> {
        self.0.send(msg).map_err(|_| ())
    }
}
#[derive(Default)]
pub(crate) struct Publisher {
    app: Arc<Mutex<Option<App>>>,
    sender: OnceLock<Proxy>,
    wake: Arc<OnceLock<tauri::AppHandle>>,
}
impl Publisher {
    pub(crate) fn prepare_player(&self) -> Option<String> {
        player::origin()
    }
    pub(crate) fn overview(&self) -> Value {
        self.app
            .try_lock()
            .map(|a| a.as_ref().map_or(Value::Null, App::overview))
            .unwrap_or(json!({"busy":true}))
    }
    pub(crate) fn syncing_shops(&self) -> bool {
        merchant::active()
            || self
                .app
                .try_lock()
                .is_ok_and(|s| s.as_ref().is_some_and(|a| a.syncing.is_some()))
    }
    pub(crate) fn waiting_to_publish(&self)->bool {
        self.app.try_lock().map_or(true,|s|s.as_ref().is_some_and(|a|!a.armed.is_empty() && a.d.grants.len()!=a.armed.len()))
    }
    pub(crate) fn submitting(&self) -> bool {
        self.app.try_lock().is_ok_and(|s| {
            s.as_ref()
                .is_some_and(|a| a.dispatching.is_some())
        })
    }
    fn proxy(&self) -> Proxy {
        self.sender
            .get_or_init(|| {
                let (state, (send, rx)) = (Arc::downgrade(&self.app), mpsc::channel());
                let proxy = Proxy(Arc::new(send));
                let weak_sender = Arc::downgrade(&proxy.0);
                let wake=Arc::downgrade(&self.wake);
                std::thread::spawn(move || {
                    while let Ok(msg) = rx.recv() {
                        let Some(shared) = state.upgrade() else { break };
                        let Ok(mut guard) = shared.lock() else { break };
                        let Some(app) = guard.as_mut() else { continue };
                        let Some(tx) = weak_sender.upgrade() else {
                            break;
                        };
                        let changed=matches!(&msg, Msg::Delivery(..)|Msg::Proof(..)|Msg::Receipts(..)|Msg::Recovered(..)|Msg::Cart(..)|Msg::Status(..));
                        if matches!(msg, Msg::Progress(..)) {
                            app.progress_base.get_or_insert(app.revision);
                        } else {
                            app.progress_base = None
                        }
                        if let Err(e) = app.receive(msg, Proxy(tx)) {
                            app.progress_base = None;
                            app.fail_worker(format!("自动提交暂停，请重新打开工具箱核对 · {e}"));
                        }
                        app.revision += 1;
                        drop(guard);
                        if changed && let Some(slot)=wake.upgrade() && let Some(handle)=slot.get(){
                            use tauri::Emitter;
                            let _=handle.emit_to("main","publish-quota-changed",());
                        }
                    }
                });
                proxy
            })
            .clone()
    }
}
impl App {
    fn receive(&mut self, msg: Msg, proxy: Proxy) -> R<()> {
        match msg {
            Msg::Cart(report)=>self.accept_scan(report,proxy),
            Msg::Stock(i, enable, result) => return self.complete_stock(i, enable, result),
            Msg::Identified(profile, result) => {
                self.busy = false;
                self.msg = match result {
                    Ok((handle, nickname)) => self.finish_login(profile, handle, nickname)?,
                    Err(e) => e,
                };
            }
            Msg::Status(status, model) => {
                self.connecting = false;
                self.refresh_portraits();
                for a in &self.d.accounts {
                    let k=cart_scan::key(a);
                    self.health_times.insert(k.clone(),overnight::clock());
                    self.scan_attempted.insert(k,overnight::clock());
                }
                self.status = status;
                self.model = model;
                self.busy = false;
                self.msg = if self.status.iter().any(|s| s.starts_with("未连接")) {
                    "请在账号管理中核对连接".into()
                } else {
                    String::new()
                };
                if !cfg!(any(test,feature="test-doubles")){
                    // Login and cart usage were read together on the same verified page.
                    let ids=self.d.rows.iter().filter(|r|r.needs_receipt()&&self.status.get(r.a).is_some_and(|s|!s.starts_with("未连接"))).map(|r|r.id).collect::<Vec<_>>();
                    if !ids.is_empty(){return self.reconcile(ids,vec![],proxy)}
                    if !self.armed.is_empty(){self.msg=self.timers_summary();return Ok(())}
                    return self.recover_published(proxy,false)
                }
            }
            Msg::Progress(s, i, n) => {
                self.msg = s;
                self.progress = (i, n)
            }
            Msg::Recovered(found,errors)=>return self.finish_recovery(found,errors,proxy),
            Msg::Receipts(found,authorized,scans)=>return self.finish_receipts(found,authorized,scans,proxy),
            Msg::DispatchStep(id, label) => {
                if self.dispatching==Some(id) { self.dispatch_step=label; }
            }
            Msg::ChooseLink(id,choice,reply) => {
                let _=reply.send(self.commit_link(id,&choice).is_ok());
            }
            Msg::Proof(mut row,proof) => {
                self.merge_link(&mut row);
                if !self.d.accounts.get(row.a).is_some_and(|a|row.record_work(&proof,a)){
                    row.delivery="发布结果待核对，请勿重复提交".into();
                    row.draft_space.clear();
                }
                return self.receive(Msg::Delivery(row),proxy)
            }
            Msg::Delivery(mut row) => {
                self.merge_link(&mut row);
                self.busy = false;
                self.dispatching=None;
                if !row.work_id.is_empty()&&self.d.rows.iter().any(|r|r.id!=row.id&&r.work_id==row.work_id){
                    row.work_id.clear();
                    row.delivery="作品 ID 与已有记录重复，待核对".into();
                }
                row.track_result();
                let ok=row.platform_confirmed();
                let uncertain=row.needs_receipt();
                self.msg = row.delivery.clone();
                let id = row.id;
                let mut d=self.d.clone();
                *d.rows.iter_mut().find(|x|x.id==id).ok_or("交接记录缺失")?=row;
                d.save_rows(&[id])?;
                self.d=d;
                continuity::consumed(&self.d);
                self.quota_changed(&[id], ok, proxy.clone());
                if ok {
                    self.receipt_checks.remove(&id);
                    if !self.queue.is_empty(){self.next_delivery(proxy)?}
                    else if !self.armed.is_empty(){self.msg.push_str(&format!(" · {}",self.timers_summary()))}
                } else {
                    self.queue.clear();
                    if uncertain{
                        self.receipt_checks.remove(&id);
                        self.receipt_retry(id);
                        // Let the first read-only check run before another ordinary upload.
                        if let Some((_,at))=self.receipt_checks.get_mut(&id){*at=Some(std::time::Instant::now());}
                        self.msg="正在等待平台回执，将自动核对，后续授权已保留".into();
                    }else if !self.armed.is_empty(){
                        self.msg.push_str(" · 未重试此作品，独立排期按授权继续");
                    }
                }
            }
            Msg::Result(rows) => {
                let ids: Vec<_> = rows.iter().map(|r| r.id).collect();
                for row in rows {
                    if let Some(dst) = self.d.rows.iter_mut().find(|v| v.id == row.id) {
                        *dst = row
                    }
                }
                self.d.save_rows(&ids)?;
            }
            Msg::End(s) => {
                self.busy = false;
                self.msg = s;
                self.selected.clear();
                self.d.save()?;
            }
        }
        Ok(())
    }
}
#[tauri::command]
pub(crate) async fn douyin_publish(
    window: tauri::WebviewWindow,
    request: Value,
) -> Result<Value, String> {
    if window.label() != "main" {
        return Err("请从工具箱主窗口进入抖音发布".into());
    }
    tauri::async_runtime::spawn_blocking(move||{
        let root=window.state::<crate::ShellState>().info.data_root.clone();
        if ROOT.get_or_init(||root.clone())!=&root{return Err("工作区已变化，请重启工具箱".to_owned())}
        let module=window.state::<Publisher>();
        if matches!(request["action"].as_str(),Some("itemphoto"|"savedcover")){return design::photo(&module,&request)}
        if request["action"]=="exportproof"{return design::export(&module,&request)}
        if matches!(request["action"].as_str(), Some("player"|"warmplayer"|"closeplayer")){
            return player::request(&module,&request);
        }
        if matches!(request["action"].as_str(), Some("readhistory"|"learnstyle")){
            return style::request(&module,&request);
        }
        module.wake.get_or_init(||window.app_handle().clone());
        let proxy=module.proxy();
        let mut guard=module.app.lock().map_err(|_|"发布模块暂不可用")?;
        let init=guard.is_none();
        let op=text(&request,"action");
        if init{
            fs::create_dir_all(home()).map_err(|e|e.to_string())?;
            let lease=stock::claim().map_err(|e|e.to_string())?;
            let d=Db::load().map_err(|e|format!("无法载入发布计划 · {e}"))?;
            let mut state=App{d,_lease:Some(lease),..App::default()};
            state.restore_grants();
            *guard=Some(state);
        }
        let app=guard.as_mut().ok_or("工作区未就绪")?;
        let init=init || std::mem::take(&mut app.awaiting_view);
        if init { app.refresh_portraits(); }
        let today=quota::today();
        if app.quota_day!=today {
            app.quota_day=today;
            app.revision+=1;
            app.progress_base=None;
        }
        let result=(||->R<()>{
            if init && !app.busy && app.armed.is_empty(){return app.start(vec![],"login".into(),proxy)}
            if op=="snapshot"{
                if request["visible"]==true && app.recovery_due() {
                    app.recover_published(proxy.clone(),false)?;
                    if app.recovering {app.revision+=1;app.progress_base=None}
                }
                if request["visible"]==true && app.refresh_visible_quota(proxy.clone()){
                    app.revision+=1;
                    app.progress_base=None;
                }
                return Ok(())
            }
            if op=="drop"{
                if app.busy||app.page!=0||!app.modal.is_empty(){return Err("请在发布工作台空闲时拖入素材".into())}
                let paths=window.state::<crate::liveclip_drop::Drops>().take(&text(&request,"drop_id"))?;
                let ids=app.import(paths)?;
                return app.start(ids,"scan".into(),proxy)
            }
            if (op.starts_with("recheck:") || op.starts_with("publishone:") || op.starts_with("publishday:") || op=="publishall" || op.starts_with("disarm:") || matches!(op.as_str(),"saveproof"|"confirm"|"remove"|"restorehistory"|"submit"|"rewrite"|"allocate"|"reassign"|"saveedit"|"resolved"))
                && request["revision"].as_u64()!=Some(app.revision){
                return Err("任务已更新，请重新核对计划".into())
            }
            app.act(request.clone(),proxy)
        })();
        if let Err(e)=result{return Err(e.to_string())}
        if init||op!="snapshot"{app.revision+=1;app.progress_base=None}
        let clock=overnight::clock();
        let time_changed=app.timing_refresh.is_some_and(|at|clock>=at);
        if !time_changed && !init && op=="snapshot" && let Some(base)=app.progress_base &&
            request["revision"].as_u64().is_some_and(|rev|rev>=base&&rev<app.revision){
              return Ok(json!({"delta":{"progress":app.progress,"msg":app.msg},"revision":app.revision,"busy":app.busy,"checking":app.syncing.is_some()||!app.scanning.is_empty(),"page":app.page}))
        }
        let redraw=time_changed||request["revision"].as_u64()!=Some(app.revision);
        if redraw { app.timing_refresh=timing::next_change(&app.d.rows,clock).into_iter().chain(app.next_health_change(clock)).chain(clock.date().succ_opt().and_then(|d|d.and_hms_opt(0,0,0))).min(); }
        Ok(json!({"view":redraw.then(||app.snapshot()),"revision":app.revision,"busy":app.busy,"checking":app.syncing.is_some()||!app.scanning.is_empty(),"page":app.page}))
    }).await.map_err(|_|"发布工作台未能完成操作".to_owned())?
}
