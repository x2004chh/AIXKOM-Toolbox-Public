//! Read-only shop checks. Batch shops in the same Ego Lite profile and lock updates to merchant IDs.
use super::*;

use std::collections::BTreeMap;
use std::time::Duration as Wait;

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Schedule {
    pub(super) enabled: bool,
    pub(super) profile: String,
    pending: String,
    pub(super) merchant_id: String,
    merchant_name: String,
    incident: String,
    checked: String,
    pub(super) retry: i64,
    pub(super) message: String,
    pub(super) failed: bool,
    blocked: bool,
    full_catalog: bool,
    round_note: String,
}
#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Observation {
    pub(super) state: String,
    checked: String,
    pub(super) sold_at: String,
    pub(super) from_shop: bool,
    pub(super) generated_url: bool,
    pub(super) local_sku: bool,
    pub(super) picture: String,
}
impl Schedule {
    fn due_at(&self, at: &str, epoch: i64) -> bool {
        self.enabled
            && self.pending.is_empty()
            && !self.profile.is_empty()
            && self.retry <= epoch
            && (!self.full_catalog
                || (&at[11..] >= "08:00" && (self.failed || !self.checked.starts_with(&at[..10]))))
    }
}
impl Db {
    pub(super) fn shop_profile_used(&self, id: &str, except: Option<usize>) -> bool {
        self.checks
            .iter()
            .any(|(&i, c)| Some(i) != except && (c.profile == id || c.pending == id))
    }
    fn schedule_for(&self, i: usize) -> Schedule {
        self.checks.get(&i).cloned().unwrap_or_default()
    }
    fn targets(&self, i: usize, all: bool, daily: bool) -> Vec<merchant::Target> {
        let first = self.schedule_for(i);
        let stamp = now();
        let epoch = Local::now().timestamp();
        self.checks
            .iter()
            .filter(|&(&j, c)| {
                j == i
                    || (all
                        && c.profile == first.profile
                        && !c.merchant_id.is_empty()
                        && c.pending.is_empty()
                        && j < self.shops.len()
                        && (!daily || c.due_at(&stamp, epoch)))
            })
            .map(|(&j, c)| merchant::Target {
                index: j,
                id: c.merchant_id.clone(),
                name: c.merchant_name.clone(),
                ids: self
                    .catalog
                    .iter()
                    .filter(|g| g.shop == j)
                    .map(|g| g.id.clone())
                    .collect(),
            })
            .collect()
    }
    fn finish_round(&mut self, i: usize, binding: bool, round: merchant::Round) -> String {
        let count = round.results.len();
        let mut msg = String::new();
        let mut done = 0;
        let mut indexes = Vec::new();
        for (j, result) in round.results {
            let success = result.is_ok();
            let status = self.finish_check(j, binding, result);
            if j == i {
                msg = status
            }
            if success {
                done += 1
            }
            indexes.push(j);
        }
        let note = round
            .returned
            .map(|name| format!("本轮同步 {done}/{count} 家 · 已核对原店「{name}」"))
            .unwrap_or_default();
        for j in indexes {
            self.checks.entry(j).or_default().round_note = note.clone()
        }
        if note.is_empty() {
            msg
        } else {
            format!("{note} · {msg}")
        }
    }
    fn due(&self, at: &str, epoch: i64) -> Option<usize> {
        self.checks.iter().find_map(|(&i, c)| {
            (i < self.shops.len()
                && c.due_at(at, epoch)
                && !self.checks.values().any(|other| other.pending == c.profile))
            .then_some(i)
        })
    }
    pub(super) fn usable(&self, p: &Product) -> bool {
        if self
            .checks
            .get(&p.shop)
            .is_some_and(|s| s.enabled && s.blocked)
        {
            return false;
        }
        match p.stock.state.as_str() {
            "在售" => true,
            "" => !self.checks.get(&p.shop).is_some_and(|s| s.enabled),
            _ => false,
        }
    }
    fn apply_stock(
        &mut self,
        i: usize,
        result: Result<Report, String>,
        stamp: &str,
        epoch: i64,
    ) -> String {
        let cfg = self.checks.entry(i).or_default();
        let rows = match result {
            Ok(rows)
                if !cfg.merchant_id.is_empty()
                    || self
                        .catalog
                        .iter()
                        .any(|g| g.shop == i && rows.contains_key(&g.id)) =>
            {
                rows
            }
            other => {
                cfg.message = other
                    .err()
                    .unwrap_or_else(|| "没有匹配的商品 ID，请检查是否登录了对应抖店".into());
                cfg.failed = true;
                cfg.retry = epoch + 3600;
                cfg.blocked = true;
                if cfg.enabled {
                    cfg.message.push_str(" · 保留上次数据，暂停本店挂车")
                }
                return cfg.message.clone();
            }
        };
        let mut added = 0;
        let mut missing = 0;
        let mut positions: BTreeMap<_, _> = self
            .catalog
            .iter()
            .enumerate()
            .filter(|(_, p)| p.shop == i)
            .map(|(idx, p)| (p.id.clone(), idx))
            .collect();
        let locked: BTreeSet<_> = self
            .rows
            .iter()
            .filter(|r| r.shop == i && r.frozen())
            .map(|r| r.product.as_str())
            .collect();
        for (id, (online, _, listing)) in &rows {
            if !online {
                continue;
            }
            let Some(item) = listing else { continue };
            let idx = *positions.entry(id.clone()).or_insert_with(|| {
                let idx = self.catalog.len();
                self.catalog.push(Product {
                    shop: i,
                    id: id.clone(),
                    stock: Observation {
                        from_shop: true,
                        ..Default::default()
                    },
                    ..Default::default()
                });
                added += 1;
                idx
            });
            let p = &mut self.catalog[idx];
            if design::allowed(&item.picture){p.stock.picture.clone_from(&item.picture)}
            if p.stock.from_shop && !locked.contains(id.as_str()) {
                p.name.clone_from(&item.name);
                if !p.stock.local_sku {
                    p.sku.clone_from(&item.sku);
                }
                if p.url.is_empty() || !item.generated || p.stock.generated_url {
                    p.url.clone_from(&item.url);
                    p.stock.generated_url = item.generated;
                }
            }
            if p.sku.is_empty() {
                missing += 1;
            }
        }
        cfg.full_catalog = true;
        let (mut live, mut off, mut unknown, mut sales) = (0, 0, 0, 0);
        for g in self.catalog.iter_mut().filter(|p| p.shop == i) {
            g.stock.checked = stamp.into();
            match rows.get(&g.id) {
                Some((online, units, _)) => {
                    g.stock.state = if *online {
                        live += 1;
                        "在售"
                    } else {
                        off += 1;
                        "已下架"
                    }
                    .into();
                    if let Some(n) = units {
                        g.sales = *n;
                        g.stock.sold_at = stamp.into();
                        sales += 1;
                    }
                }
                None => {
                    g.stock.state = "待核实".into();
                    unknown += 1;
                }
            }
        }
        cfg.blocked = false;
        cfg.checked = stamp.into();
        cfg.failed = unknown > 0 || sales < live + off;
        cfg.retry = if cfg.failed { epoch + 3 * 3600 } else { 0 };
        cfg.message = format!(
            "新增 {added} · 在售 {live} · 已下架 {off} · 待核实 {unknown} · 核对销量 {sales} 条"
        );
        if missing > 0 {
            cfg.message
                .push_str(&format!(" · {missing} 条缺货号，不自动匹配"))
        }
        if sales < live + off {
            cfg.message.push_str("，未读到准确销量的商品保留原值")
        }
        cfg.message.clone()
    }
}
#[derive(Debug, Clone)]
pub(super) struct Listing {
    picture: String,
    name: String,
    sku: String,
    url: String,
    generated: bool,
}
pub(super) type Report = BTreeMap<String, (bool, Option<u64>, Option<Listing>)>;
fn listing(row: &Value, id: &str) -> R<Listing> {
    let raw = row["text"].as_str().ok_or("缺少商品信息")?;
    let codes = row["codes"].as_array().ok_or("未取得货号字段")?;
    let parsed = aixkom_doudian::dedicated::structured_row(raw, codes)?;
    let name = text(&parsed, "name");
    if parsed["id"] != id || name.is_empty() || name.chars().any(char::is_control) {
        return Err("商品名称或 ID 不完整，保留上次结果".into());
    }
    let sku = text(&parsed, "product_code").to_uppercase();
    let standard =
        format!("https://haohuo.jinritemai.com/ecommerce/trade/detail/index.html?id={id}");
    let link = text(row, "link");
    let generated = link != standard
        && link != format!("https://haohuo.jinritemai.com/views/product/item2?id={id}");
    Ok(Listing {
        picture: text(row,"image"),
        name,
        sku,
        url: if generated { standard } else { link },
        generated,
    })
}
pub(super) fn merge(report: &mut Report, data: &Value, live: bool) -> R<()> {
    let items = data["items"].as_array().ok_or("未读取到商品列表")?;
    if data["complete"] != true || data["total"].as_u64() != Some(items.len() as u64) {
        return Err("商品列表不完整，保留上次结果".into());
    }
    for row in items {
        let id = row["id"]
            .as_str()
            .filter(|s| {
                (6..=20).contains(&s.len())
                    && !s.starts_with('0')
                    && s.bytes().all(|b| b.is_ascii_digit())
            })
            .ok_or("未识别商品 ID")?;
        let units = row["sales"].as_str().and_then(|v| v.parse::<u64>().ok());
        let info = live.then(|| listing(row, id)).transpose()?;
        if report.insert(id.into(), (live, units, info)).is_some() {
            return Err("商品状态在读取中发生变化，请重试".into());
        }
    }
    Ok(())
}
impl Db {
    // Consume an optional, local onboarding snapshot only under the publisher lease.
    // Never overwrite user bindings, existing goods, pending logins or plan references.
    pub(super) fn import_rotation(&mut self, root: &Path) -> R<()> {
        let file = root.join("verified-shops.json");
        if !file.is_file() {
            return Ok(());
        }
        let seed: Value = serde_json::from_slice(&fs::read(&file)?)?;
        let profile = text(&seed, "profile");
        let stamp = text(&seed, "stamp");
        let origin = &seed["original"];
        if !merchant::valid_profile(&profile)
            || seed["restored"] != true
            || stamp.len() != 16
            || !self.checks.values().any(|c| {
                c.profile == profile
                    && c.enabled
                    && Some(c.merchant_id.as_str()) == origin["id"].as_str()
                    && c.pending.is_empty()
            })
        {
            return Ok(());
        }
        let mut next = self.clone();
        let mut seen = BTreeSet::new();
        let mut changes = 0;
        for entry in seed["entries"].as_array().ok_or("缺少店铺列表")? {
            let data = &entry["result"];
            let (id, name, rows) = merchant::decode(data, "")?;
            if !seen.insert(id.clone()) {
                return Err("重复的店铺 ID".into());
            }
            let bound = next
                .checks
                .iter()
                .find(|(_, c)| c.merchant_id == id)
                .map(|(&i, _)| i);
            let index = bound
                .or_else(|| next.shops.iter().position(|s| s == &name))
                .unwrap_or(next.shops.len());
            let cfg = next.schedule_for(index);
            if !cfg.pending.is_empty()
                || (!cfg.profile.is_empty()
                    && (cfg.profile != profile || cfg.merchant_id != id || !cfg.enabled))
            {
                continue;
            }
            if next.catalog.iter().any(|p| p.shop == index) || cfg.full_catalog {
                continue;
            }
            if index == next.shops.len() {
                next.shops.push(name.clone())
            }
            let c = next.checks.entry(index).or_default();
            c.enabled = true;
            c.profile = profile.clone();
            c.merchant_id = id;
            c.merchant_name = name;
            c.round_note = format!("已核对原店「{}」", text(origin, "name"));
            next.apply_stock(index, Ok(rows), &stamp, Local::now().timestamp());
            changes += 1;
        }
        if changes > 0 {
            next.save_at(root)?;
            *self = next;
        }
        let _ = fs::remove_file(file);
        Ok(())
    }
    fn finish_check(&mut self, i: usize, binding: bool, result: merchant::Outcome) -> String {
        let c = self.checks.entry(i).or_default();
        let pending = if binding {
            c.pending.clone()
        } else {
            String::new()
        };
        let result = result.and_then(|(id, name, rows)| {
            if self
                .checks
                .iter()
                .any(|(&j, c)| j != i && c.merchant_id == id)
            {
                return Err(
                    "该抖店已绑定。请在 Ego Lite 的「切换组织/店铺」选择另一家店后再核对".into(),
                );
            }
            let c = self.checks.entry(i).or_default();
            if !c.merchant_id.is_empty() && c.merchant_id != id {
                return Err("店铺 ID 不匹配，已保留原绑定".into());
            }
            if binding
                && c.merchant_id.is_empty()
                && self.catalog.iter().any(|g| g.shop == i)
                && !self
                    .catalog
                    .iter()
                    .any(|g| g.shop == i && rows.contains_key(&g.id))
            {
                return Err("没有匹配的商品 ID，未修改店铺绑定".into());
            }
            if binding {
                if !merchant::valid_profile(&pending) {
                    return Err("请重新关联 Ego Lite 配置".into());
                }
                if c.profile.is_empty() {
                    c.enabled = true;
                }
                c.profile = std::mem::take(&mut c.pending);
                if self.shops[i] == format!("抖店 {}", i + 1) && !self.shops.contains(&name) {
                    self.shops[i] = name.clone()
                }
            }
            c.merchant_id = id;
            c.merchant_name = name;
            c.incident.clear();
            Ok(rows)
        });
        let c = self.checks.entry(i).or_default();
        if let Err(e) = &result {
            if binding && pending != c.profile {
                c.message = format!("关联未完成 · {e}");
                return c.message.clone();
            }
            if e == merchant::EXPIRED && !c.profile.is_empty() && c.incident.is_empty() {
                c.incident = uuid::Uuid::new_v4().to_string();
            }
        }
        self.apply_stock(i, result, &now(), Local::now().timestamp())
    }
}
impl App {
    pub(super) fn stock_action(&mut self, op: &str, v: &Value, proxy: Proxy) -> R<()> {
        if self.page != 2 || !self.modal.is_empty() || self.syncing.is_some() {
            return Err("请等待当前店铺核对完成".into());
        }
        let i = self.shop;
        let mut d = self.d.clone();
        let cfg = d.schedule_for(i);
        let mut launch = None;
        match op {
            "daily" => {
                if cfg.profile.is_empty() {
                    return Err("请先完成 Ego Lite 店铺关联".into());
                }
                let c = d.checks.entry(i).or_default();
                c.enabled = !cfg.enabled;
                c.retry = 0;
            }
            "cancelshop" => {
                d.checks.entry(i).or_default().pending.clear();
                self.shop_profiles = None;
                self.msg = "已取消操作，保留所有浏览器配置和登录状态".into()
            }
            "shopprofiles" => {
                self.shop_profiles = Some((i, d.shop_choices(i)?));
                return Ok(());
            }
            "shoplogin" | "bindshop" | "newshopprofile" => {
                let profile = match op {
                    "bindshop" => {
                        let selected = text(v, "shopProfile");
                        if !self
                            .shop_profiles
                            .as_ref()
                            .is_some_and(|(j, p)| i == *j && p.contains(&selected))
                            || !d.shop_choices(i)?.contains(&selected)
                        {
                            return Err("请选择可用的 Ego Lite 配置".into());
                        }
                        selected
                    }
                    "newshopprofile" if cfg.pending.is_empty() => d.new_profile()?,
                    "shoplogin" if !cfg.pending.is_empty() => cfg.pending,
                    "shoplogin" if !cfg.profile.is_empty() => cfg.profile,
                    _ => return Err("请先新建配置或关联已有配置".into()),
                };
                d.checks.entry(i).or_default().pending = profile.clone();
                self.shop_profiles = None;
                launch = Some(profile)
            }
            "syncshop" | "syncprofile" => {
                let binding = !cfg.pending.is_empty();
                let profile = if binding { cfg.pending } else { cfg.profile };
                if !merchant::valid_profile(&profile) {
                    return Err("请先关联 Ego Lite 配置".into());
                }
                let targets = d.targets(i, op == "syncprofile" && !binding, false);
                if targets.is_empty() {
                    return Err("没有可同步店铺".into());
                }
                self.syncing = Some(i);
                self.msg = "正在通过 Ego Lite 核对抖店…".into();
                std::thread::spawn(move || {
                    let result = merchant::fetch(profile, targets, binding);
                    let _ = proxy.send_event(Msg::Stock(i, binding, result));
                });
                return Ok(());
            }
            _ => return Err("未知店铺操作".into()),
        }
        d.save()?;
        self.d = d;
        if let Some(profile) = launch {
            self.msg = match onboarding::launch_window(&profile, true) {
                Ok(()) => format!("请在 Ego Lite · {profile} 确认对应抖店，再回来核对店铺。"),
                Err(e) => format!("打开失败，请重试或取消关联 · {e}"),
            };
        }
        Ok(())
    }
    pub(super) fn complete_stock(
        &mut self,
        i: usize,
        binding: bool,
        result: merchant::Round,
    ) -> R<()> {
        self.syncing = None;
        let mut d = self.d.clone();
        let msg = d.finish_round(i, binding, result);
        d.save()?;
        self.d = d;
        if !self.busy && self.page == 2 && self.shop == i {
            self.msg = msg
        }
        Ok(())
    }
}
// Serialize the foreground publisher with the optional recording service.
// The recording process only takes the lease while no publisher is loaded.
fn lease() -> R<fs::File> {
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .read(true)
        .open(home().join("catalog-sync.lock"))?;
    file.try_lock()
        .map_err(|_| "后台正在核对商品或另一个工作台已打开，请稍后重试")?;
    Ok(file)
}
pub(super) fn claim() -> R<fs::File> {
    lease()
}
fn tick(state: Option<&Mutex<Option<App>>>) -> R<()> {
    let mut guard = match state {
        Some(m) => Some(m.try_lock().map_err(|_| "稍后再试")?),
        None => None,
    };
    // Keep the foreground module available while a long rotation runs.
    if let Some(slot) = guard.as_mut()
        && slot.is_none()
        && home().join("plan.sqlite3").is_file()
        && super::storage::has_daily(&home())?
    {
        let held = lease()?;
        let d = Db::load()?;
        if d.due(&now(), Local::now().timestamp()).is_none() {
            return Ok(());
        }
        let mut restored=App {
            d,
            _lease: Some(held),
            awaiting_view: true,
            ..App::default()
        };
        restored.restore_grants();
        **slot=Some(restored);
    }
    if let Some(a) = guard.as_mut().and_then(|g| g.as_mut()) {
        if a.busy || a.syncing.is_some() || !a.modal.is_empty() {
            return Ok(());
        }
        if let Some(i) = a.d.due(&now(), Local::now().timestamp()) {
            let targets = a.d.targets(i, true, true);
            a.syncing = Some(i);
            a.revision += 1;
            a.progress_base = None;
            let cfg = a.d.schedule_for(i);
            drop(guard);
            let result = merchant::fetch(cfg.profile, targets, false);
            let mut guard = state.unwrap().lock().map_err(|_| "无法读取发布计划")?;
            if let Some(a) = guard.as_mut() {
                if let Err(e) = a.complete_stock(i, false, result) {
                    a.msg = e.to_string()
                }
                a.revision += 1;
                a.progress_base = None;
            }
        }
        return Ok(());
    }
    if state.is_some() || !home().join("plan.sqlite3").is_file() {
        return Ok(());
    }
    let _lease = lease()?;
    drop(guard);
    if !super::storage::has_daily(&home())? {
        return Ok(());
    }
    let mut d = Db::load()?;
    if let Some(i) = d.due(&now(), Local::now().timestamp()) {
        let targets = d.targets(i, true, true);
        let cfg = d.schedule_for(i);
        let result = merchant::fetch(cfg.profile, targets, false);
        d.finish_round(i, false, result);
        d.save()?;
    }
    Ok(())
}
// The monitor reads committed login incidents without taking a write lock on plans.
pub(crate) fn expired_shops(root: &Path) -> R<Vec<(String, String)>> {
    let path = root.join("douyin-publish/plan.sqlite3");
    if !path.is_file() {
        return Ok(vec![]);
    }
    let db =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Wait::from_millis(300))?;
    let body: String =
        db.query_row("SELECT body FROM settings WHERE id=1", [], |row| row.get(0))?;
    let d: Db = serde_json::from_str(&body)?;
    Ok(d.checks
        .into_values()
        .filter(|c| {
            c.enabled
                && !c.incident.is_empty()
                && !c.merchant_name.is_empty()
                && merchant::valid_profile(&c.profile)
        })
        .map(|c| {
            (
                c.incident,
                format!(
                    "抖店「{}」登录已过期，请在商品库重新登录 Ego Lite · {}，再核对店铺。",
                    c.merchant_name, c.profile
                ),
            )
        })
        .collect())
}
pub(crate) fn start(root: &Path, publisher: Option<&Publisher>) {
    if cfg!(any(test, feature = "test-doubles")) || ROOT.get_or_init(|| root.to_owned()) != root {
        return;
    }
    if let Some(p)=publisher { super::timing::start(p); super::remote::start(p); }
    let weak = publisher.map(|p| Arc::downgrade(&p.app));
    std::thread::spawn(move || {
        std::thread::sleep(Wait::from_secs(8));
        loop {
            let active = weak.as_ref().and_then(|p| p.upgrade());
            if weak.is_some() && active.is_none() {
                break;
            }
            let _ = tick(active.as_deref());
            drop(active);
            std::thread::sleep(Wait::from_secs(60));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rotation_uses_original_ids_and_isolates_partial_failures() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut d = Db::load_at(root).unwrap();
        d.shops = vec!["甲".into(), "乙".into()];
        let a = json!({"id":"600001","name":"甲"});
        let b = json!({"id":"600002","name":"乙"});
        let mut entries = Vec::new();
        for (index, shop) in [
            a.clone(),
            b.clone(),
            json!({"id":"600003","name":"丙"}),
            json!({"id":"600004","name":"丁"}),
        ]
        .into_iter()
        .enumerate()
        {
            entries.push(json!({"index":index,"result":{"shop":shop,"on":{"complete":true,"total":1,"items":[{"id":"110012","sales":"2","text":"商品 ID:110012","codes":["X1"]}]}}}));
        }
        let mut seed = json!({"profile":"Profile 7","stamp":"2020-01-01T08:00","entries":entries,"original":a,"restored":true});
        d.checks.insert(
            0,
            serde_json::from_value(
                json!({"enabled":true,"profile":"Profile 7","merchant_id":"600001"}),
            )
            .unwrap(),
        );
        fs::write(root.join("verified-shops.json"), seed.to_string()).unwrap();
        d.import_rotation(root).unwrap();
        let mut d = Db::load_at(root).unwrap();
        assert_eq!(d.shops.len(), 4);
        assert_eq!(d.catalog.len(), 4);
        assert_eq!(d.due("2026-12-23T08:00", 1), Some(0));
        let all = d.targets(0, true, false);
        assert_eq!(all.len(), 4);
        assert_eq!(d.targets(0, false, false).len(), 1);
        for c in d.checks.values_mut() {
            c.full_catalog = false;
        }
        d.checks.get_mut(&1).unwrap().enabled = false;
        assert_eq!(d.targets(0, true, true).len(), 3);
        d.checks.get_mut(&1).unwrap().enabled = true;
        seed["entries"][1]["result"]["shop"] = a;
        seed["entries"][2]["result"]["on"]["total"] = json!(3);
        seed["entries"][3]["result"]["on"]["items"][0]["sales"] = json!("15");
        let round = merchant::unpack(Ok(seed.clone()), &all, false);
        assert!(d.finish_round(0, false, round).contains("2/4"));
        assert_eq!(d.catalog[3].sales, 15);
        assert_eq!(d.catalog[1].sales, 2);
        assert!(d.checks[&1].blocked && d.checks[&2].blocked);
        seed["restored"] = json!(false);
        let failed = merchant::unpack(Ok(seed), &all, false);
        assert!(failed.results.iter().all(|(_, r)| r.is_err()));
    }
    #[test]
    fn stock_mode_badge_is_not_part_of_sku() {
        for badge in ["现货模式", "现货模式 奖品商品", "现货预售混合"] {
            let row = json!({"text":format!("夹克 ID：110012 货号：0087 {badge} 预览 复制链接"),"codes":["0087"]});
            assert_eq!(listing(&row, "110012").unwrap().sku, "0087");
        }
    }
    #[test]
    fn verified_rotation_fixture() {
        let Some(path) = std::env::var_os("AIXKOM_ROTATION_TEST") else {
            return;
        };
        let data = PathBuf::from(path);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut d = Db::load_at(root).unwrap();
        let initial: Db =
            serde_json::from_slice(&fs::read(data.join("original.json")).unwrap()).unwrap();
        d.shops = initial.shops;
        d.checks = initial.checks;
        fs::copy(
            data.join("verified-shops.json"),
            root.join("verified-shops.json"),
        )
        .unwrap();
        d.import_rotation(root).unwrap();
        let d = Db::load_at(root).unwrap();
        assert_eq!(d.targets(0, true, false).len(), 4);
        assert_eq!(d.checks.len(), 4);
        assert!(
            d.checks
                .values()
                .all(|c| c.enabled && !c.failed && c.full_catalog && c.profile == "Profile 3")
        );
        assert_eq!(d.catalog.len(), 421);
        assert_eq!(d.catalog.iter().filter(|p| !p.sku.is_empty()).count(), 388);
        assert_eq!(d.due("2099-12-31T08:00", 1), Some(0));
    }
    #[test]
    fn shop_login_incidents_in_committed_snapshot_only() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("douyin-publish");
        fs::create_dir(&base).unwrap();
        let mut d = Db::load_at(&base).unwrap();
        let cfg = json!({"enabled":true,"merchant_id":"600001","profile":"Profile 4","merchant_name":"演示抖店"});
        d.checks.insert(0, serde_json::from_value(cfg).unwrap());
        let read = || stock::expired_shops(dir.path()).unwrap();
        d.finish_check(0, false, Err("网络不可用".into()));
        d.save_at(&base).unwrap();
        assert!(read().is_empty());
        d.finish_check(0, false, Err(merchant::EXPIRED.into()));
        assert!(read().is_empty());
        d.save_at(&base).unwrap();
        let first = read();
        assert_eq!(first.len(), 1);
        assert!(first[0].1.contains("演示抖店") && first[0].1.contains("Profile 4"));
        let mut d = Db::load_at(&base).unwrap();
        d.finish_check(0, false, Err(merchant::EXPIRED.into()));
        d.save_at(&base).unwrap();
        assert_eq!(read(), first);
        d.finish_check(
            0,
            false,
            Ok(("600001".into(), "演示抖店".into(), Default::default())),
        );
        d.save_at(&base).unwrap();
        assert!(read().is_empty());
    }
    fn sample() -> Db {
        let mut d = Db::default();
        d.catalog=parse_catalog("货号,商品名称,商品ID,商品链接,销量\nM400,夹克,110012,https://example.org/a,2\nM400,夹克,110013,https://example.org/b,30",0).unwrap();
        d.catalog.push(Product {
            shop: 1,
            ..d.catalog[0].clone()
        });
        d.checks.entry(0).or_default().enabled = true;
        d.checks.get_mut(&0).unwrap().full_catalog = true;
        d.checks.get_mut(&0).unwrap().profile = "Profile 5".into();
        d.rows.push(Row {
            shop: 0,
            id: 1,
            sku: "M400".into(),
            kind: 1,
            processed: true,
            voice: "大衣".into(),
            ..Default::default()
        });
        d.mode = 0;
        d
    }
    fn report(a: bool, b: bool) -> Report {
        Report::from([
            ("110012".into(), (a, Some(350), None)),
            ("110013".into(), (b, Some(69), None)),
        ])
    }
    #[test]
    fn upgrade_bootstraps_and_shared_profile_isolates_ids() {
        let mut d = Db::default();
        let stamp = "2026-12-22T12:30";
        let cfg = json!({"enabled":true,"merchant_id":"600001","profile":"Profile 7","merchant_name":"甲店","checked":stamp});
        d.checks.insert(0, serde_json::from_value(cfg).unwrap());
        assert_eq!(d.due(stamp, 1), Some(0));
        let snapshot = |id: &str, name: &str, code: &str| {
            let mut rows = Report::new();
            let data = json!({"complete":true,"total":1,"items":[{"id":"110012","text":format!("{name} ID：110012 货号：{code} 现货预售混合 预览 复制链接"),"codes":[code],"sales":"0"}]});
            merge(&mut rows, &data, true).unwrap();
            Ok((id.to_string(), name.to_string(), rows))
        };
        d.finish_check(0, false, snapshot("600001", "甲店", "00010"));
        assert!(d.checks[&0].full_catalog);
        assert_eq!(d.due(&now(), 1), None);
        d.checks.entry(1).or_default().pending = "Profile 7".into();
        assert!(
            d.finish_check(1, true, snapshot("600001", "甲店", "00010"))
                .contains("已绑定")
        );
        assert_eq!(d.catalog.len(), 1);
        d.finish_check(1, true, snapshot("600002", "乙店", "B22"));
        assert_eq!(d.checks[&0].profile, d.checks[&1].profile);
        assert_eq!(d.catalog.len(), 2);
        d.finish_check(1, false, snapshot("600001", "甲店", "00010"));
        assert_eq!(d.catalog[1].sku, "B22");
        assert_eq!(d.catalog[0].sku, "00010");
        assert!(d.usable(&d.catalog[0]) && !d.usable(&d.catalog[1]));
        d.finish_check(1, false, snapshot("600002", "乙店", "B23"));
        assert_eq!(d.catalog[1].sku, "B23");
        assert!(d.usable(&d.catalog[1]));
        d.finish_check(
            0,
            false,
            Ok(("600001".into(), "甲店".into(), Report::new())),
        );
        assert_eq!(d.catalog[0].stock.state, "待核实");
        assert_eq!(d.catalog[1].stock.state, "在售");
    }
    #[test]
    fn daily_local_time_catchup_backoff_and_pause() {
        let mut d = sample();
        assert_eq!(d.due("2026-12-22T07:59", 0), None);
        assert_eq!(d.due("2026-12-22T08:00", 0), Some(0));
        d.apply_stock(0, Ok(report(true, true)), "2026-12-22T08:00", 0);
        assert_eq!(d.due("2026-12-22T21:01", 5000), None);
        assert_eq!(d.due("2026-12-23T21:01", 5000), Some(0));
        d.apply_stock(0, Err("登录失败".into()), "2026-12-23T08:00", 0);
        assert_eq!(d.due("2026-12-23T08:04", 240), None);
        assert_eq!(d.due("2026-12-23T09:00", 3600), Some(0));
        d.checks.get_mut(&0).unwrap().enabled = false;
        assert_eq!(d.due("2026-12-24T09:00", 100000), None);
    }
    #[test]
    fn sales_rank_offline_and_relisting_do_not_rewrite_confirmed() {
        let mut d = sample();
        d.apply_stock(0, Ok(report(true, true)), &now(), 0);
        d.allocate(&[1]);
        assert_eq!(d.rows[0].product, "110012");
        assert_eq!(d.catalog[2].sales, 2);
        d.rows[0].confirmed = true;
        d.apply_stock(0, Ok(report(false, true)), &now(), 0);
        d.allocate(&[1]);
        assert_eq!(d.rows[0].product, "110012");
        assert!(d.rows[0].problem(&d, false).contains("下架"));
        assert!(check_before(&d, &d.rows[0]).is_err());
        d.rows[0].confirmed = false;
        d.allocate(&[1]);
        assert_eq!(d.rows[0].product, "110013");
        d.apply_stock(0, Ok(report(true, true)), &now(), 0);
        d.allocate(&[1]);
        assert_eq!(d.rows[0].product, "110012");
    }
    #[test]
    fn missing_wrong_shop_and_inexact_units_are_not_delistings() {
        let mut d = sample();
        d.apply_stock(0, Ok(report(true, true)), &now(), 0);
        d.apply_stock(
            0,
            Ok(Report::from([("999999".into(), (false, None, None))])),
            &now(),
            0,
        );
        assert_eq!(d.catalog[0].stock.state, "在售");
        assert!(!d.usable(&d.catalog[0]));
        let mut r = Report::new();
        let data = json!({"complete":true,"total":1,"items":[{"id":"110012","sales":"1.1万","text":"商品 ID:110012","codes":[]}]});
        merge(&mut r, &data, true).unwrap();
        assert!(merge(&mut r.clone(), &data, false).is_err());
        assert!(merge(&mut r.clone(), &json!({"complete":false,"items":[]}), false).is_err());
        d.apply_stock(0, Ok(r), &now(), 0);
        assert_eq!(d.catalog[0].sales, 350);
        assert_eq!(d.catalog[1].stock.state, "待核实");
        assert!(!d.usable(&d.catalog[1]));
    }
}
