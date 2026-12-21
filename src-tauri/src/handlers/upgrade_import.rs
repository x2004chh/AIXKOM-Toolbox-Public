use super::{Context, Handler};
use aixkom_contracts::BridgeReply;
use aixkom_upgrade_import::{Item, Upgrade};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};
static SERIAL: Mutex<()> = Mutex::new(());
static LISTS: LazyLock<Mutex<HashMap<PathBuf, Vec<Item>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
pub(crate) const METHODS: &[(&str, Handler)] = &[
    ("upgrade_import_status", status),
    ("upgrade_import_prepare", prepare),
    ("upgrade_import_categories", categories),
    ("upgrade_import_list", list),
    ("upgrade_import_apply", apply),
    ("upgrade_import_defer", defer),
    ("upgrade_import_decline", decline),
    ("upgrade_import_reopen", reopen),
];
// Keep the launch policy, but only inspect the old installation on a Settings request.
#[derive(Default)]
pub(crate) enum Source {
    #[default]
    Disabled,
    Explicit(PathBuf),
    Local,
}

impl Source {
    pub(crate) fn for_launch(cli_root: bool, env_root: bool) -> Self {
        if let Some(path) = std::env::var_os("AIXKOM_LEGACY_SOURCE") {
            Self::Explicit(path.into())
        } else if Upgrade::automatic_source_enabled(
            !cfg!(debug_assertions),
            cfg!(feature = "test-doubles"),
            false, // --self-test exits before the window is created
            cli_root,
            env_root,
            false,
        ) {
            Self::Local
        } else {
            Self::Disabled
        }
    }

    fn locate(&self, root: &Path) -> aixkom_store::Result<Option<PathBuf>> {
        match self {
            Self::Disabled => Ok(None),
            Self::Explicit(path) => Upgrade::read_source(path, root).map(Some),
            Self::Local => {
                let path =
                    aixkom_upgrade_import::default_source(|p| Upgrade::read_source(p, root))?;
                let name = aixkom_upgrade_import::mutex_name(&path)?;
                aixkom_upgrade_import::running(&path, &name)?;
                Ok(Some(path))
            }
        }
    }
}

fn invoke(c: &Context<'_>, f: impl FnOnce(&Upgrade) -> aixkom_store::Result<Value>) -> BridgeReply {
    let Ok(_serial) = SERIAL.lock() else {
        return super::internal("升级导入状态不可用。");
    };
    match Upgrade::new(&c.state.info.data_root).and_then(|u| f(&u)) {
        Ok(v) => BridgeReply::success(v),
        Err(e) => super::invalid(match e {
            aixkom_store::Error::Invalid("legacy source not selected") => {
                "未发现可导入的 1.11 数据，请先确认来源位置。"
            }
            aixkom_store::Error::Invalid("upgrade conflict changed; refresh list") => {
                "当前数据已变化，请刷新列表后重新确认。"
            }
            aixkom_store::Error::Invalid("select one applicable source per key") => {
                "同一项请只选择一个有效来源。"
            }
            aixkom_store::Error::Invalid("category not connected") => "该类别尚未开放导入。",
            aixkom_store::Error::Invalid("missing watermark dependency") => {
                "请一并勾选预设依赖的水印素材。"
            }
            aixkom_store::Error::Invalid("export active or unknown") => {
                "导出正在进行或状态未知，请结束导出并确认状态后再导入规格。"
            }
            _ => "导入未完成，请确认 1.11 已关闭后重试；未确认的内容不会生效。",
        }),
    }
}
fn status(c: &Context<'_>, _: &[Value]) -> BridgeReply {
    invoke(c, |u| Ok(serde_json::to_value(u.detect(None)?)?))
}
fn prepare(c: &Context<'_>, _: &[Value]) -> BridgeReply {
    invoke(c, |u| Ok(serde_json::to_value(u.prepare()?)?))
}
fn categories(c: &Context<'_>, _: &[Value]) -> BridgeReply {
    invoke(c, |_| {
        Ok(json!([
            {"id":"qianchuan","name":"千川偏好、排除商品与货号","available":true},
            {"id":"settings","name":"界面设置","available":true},
            {"id":"watermarks","name":"水印素材库和预设","available":true},
            {"id":"platform_rules","name":"自定义平台规格","available":true},
            {"id":"templates","name":"处理模板（另存文件可直接载入，不需要导入）","available":false,"not_required":true}
        ]))
    })
}
fn list(c: &Context<'_>, a: &[Value]) -> BridgeReply {
    let [Value::String(category)] = a else {
        return super::invalid("导入类别无效。");
    };
    invoke(c, |u| {
        let list = if category == "qianchuan" {
            u.list(category)?
        } else {
            documents::list(c, u, category)?
        };
        let reply = serde_json::to_value(&list)?;
        LISTS
            .lock()
            .map_err(|_| aixkom_store::Error::Invalid("upgrade list unavailable"))?
            .insert(c.state.info.data_root.clone(), list);
        Ok(reply)
    })
}
fn apply(c: &Context<'_>, a: &[Value]) -> BridgeReply {
    let [Value::String(category), ids] = a else {
        return super::invalid("导入选择无效。");
    };
    invoke(c, |u| {
        let ids: Vec<String> = serde_json::from_value(ids.clone())?;
        let lists = LISTS
            .lock()
            .map_err(|_| aixkom_store::Error::Invalid("upgrade list unavailable"))?;
        let displayed = lists
            .get(&c.state.info.data_root)
            .ok_or(aixkom_store::Error::Invalid("refresh upgrade list"))?;
        let state = if category == "qianchuan" {
            u.apply(category, &ids, displayed)?
        } else {
            documents::apply(c, u, category, &ids, displayed)?
        };
        Ok(serde_json::to_value(state)?)
    })
}
fn defer(c: &Context<'_>, _: &[Value]) -> BridgeReply {
    invoke(c, |u| Ok(serde_json::to_value(u.decision("deferred")?)?))
}
fn decline(c: &Context<'_>, _: &[Value]) -> BridgeReply {
    invoke(c, |u| Ok(serde_json::to_value(u.decision("declined")?)?))
}
fn reopen(c: &Context<'_>, _: &[Value]) -> BridgeReply {
    invoke(c, |u| {
        let source = c
            .state
            .registry
            .import_source
            .locate(&c.state.info.data_root)?;
        let state = u.decision("reopen")?;
        // A pending import belongs to the already prepared snapshot.
        let current = if state.input.is_some() || source.is_none() {
            state
        } else {
            u.detect(source.as_deref())?
        };
        Ok(serde_json::to_value(current)?)
    })
}

mod documents {
    use super::*;
    use crate::handlers::{compression, export, settings, watermark};
    use aixkom_store::{Error, Result};
    use aixkom_upgrade_import::{State, document_item};
    use sha2::{Digest, Sha256};
    use std::{
        collections::{BTreeMap, BTreeSet},
        fs,
    };

    fn failure(_: impl std::fmt::Display) -> Error {
        Error::Invalid("upgrade document validation failed")
    }
    fn bridge_failure(reply: BridgeReply) -> Error {
        let message = export::message(&reply);
        if message == export::BUSY || message == "无法取得批量任务状态。" {
            return Error::Invalid("export active or unknown");
        }
        Error::Invalid("upgrade document validation failed")
    }
    fn same_path(a: &Value, b: &Value) -> bool {
        a.as_str().zip(b.as_str()).is_some_and(|(a, b)| {
            aixkom_assets::path_key(Path::new(a)) == aixkom_assets::path_key(Path::new(b))
        })
    }
    fn output_current(c: &Context<'_>, index: &Value) -> Value {
        let saved = settings::envelope(&c.state.info.data_root);
        json!({"index":index,"session":saved.get("output").cloned().unwrap_or(json!(""))})
    }
    fn preference_value(key: &str, value: &Value) -> Value {
        if key == "theme" {
            json!(if value == "dark" { "dark" } else { "light" })
        } else {
            json!(crate::handlers::truthy(value))
        }
    }
    fn equal(item: &Item) -> bool {
        let Some(current) = &item.current else {
            return false;
        };
        match item.table.as_str() {
            "watermarks.json" => current["sha256"] == item.payload["sha256"],
            "session.json" => {
                same_path(&current["index"], &item.payload)
                    && same_path(&current["session"], &item.payload)
            }
            _ => current == &item.payload,
        }
    }
    fn finish(u: &Upgrade, mut items: Vec<Item>) -> Result<Vec<Item>> {
        let state = u.state()?;
        let mut recovered = Vec::new();
        for item in &mut items {
            item.applied = state.applied.contains(&item.id) || (item.applicable && equal(item));
            if item.applied && !state.applied.contains(&item.id) {
                recovered.push(item.id.clone());
            }
            item.selected =
                item.applicable && !item.conflict && !item.applied && item.reason != "路径不存在";
        }
        for i in 0..items.len() {
            if items[i].dependencies.iter().any(|dep| {
                !items
                    .iter()
                    .any(|a| a.id == *dep && (a.selected || a.applied))
            }) {
                items[i].selected = false;
            }
            if items
                .iter()
                .filter(|other| {
                    other.table == items[i].table && other.key == items[i].key && !other.applied
                })
                .count()
                > 1
            {
                items[i].conflict = true;
                items[i].selected = false;
            }
        }
        if !recovered.is_empty() {
            u.acknowledge(&recovered)?;
        }
        Ok(items)
    }

    pub(super) fn list(c: &Context<'_>, u: &Upgrade, category: &str) -> Result<Vec<Item>> {
        let root = &c.state.info.data_root;
        let rows = match category {
            "settings" => {
                let index = c.state.assets.index.lock().map_err(failure)?;
                let _writer = settings::WRITER.lock().map_err(failure)?;
                settings_items(c, u, &json!(index.output))?
            }
            "watermarks" => {
                let _library = watermark::EDIT_LIBRARY.lock().map_err(failure)?;
                let _writer = settings::WRITER.lock().map_err(failure)?;
                watermark_items(c, u)?
            }
            "platform_rules" => {
                let _catalog = compression::CATALOG.read().map_err(failure)?;
                let current = aixkom_compression::catalog::read(
                    &compression::path(c).map_err(bridge_failure)?,
                )
                .map_err(failure)?;
                rule_items(u, &current)?
            }
            _ => return Err(Error::Invalid("category not connected")),
        };
        let _ = root;
        finish(u, rows)
    }

    fn settings_items(c: &Context<'_>, u: &Upgrade, output: &Value) -> Result<Vec<Item>> {
        let root = &c.state.info.data_root;
        let prefs = settings::preferences(root);
        let mut rows = Vec::new();
        for record in u.documents("preferences.json")? {
            for (key, default) in [("theme", json!("light")), ("reduce_motion", json!(false))] {
                if let Some(source) = record.payload.get(key) {
                    let value = if key == "theme" {
                        json!(if source == "dark" { "dark" } else { "light" })
                    } else {
                        json!(crate::handlers::truthy(source))
                    };
                    let mut item = document_item(record.clone(), key.into(), value)?;
                    let current = preference_value(key, &prefs[key]);
                    item.conflict = current != default && current != item.payload;
                    item.current = Some(current);
                    rows.push(item);
                }
            }
        }
        for record in u.documents("session.json")? {
            if let Some(value) = record.payload.get("output").filter(|v| v.is_string()) {
                let mut item = document_item(record.clone(), "output".into(), value.clone())?;
                let raw = value.as_str().unwrap_or_default();
                let lexical = raw.replace('/', "\\").to_ascii_lowercase();
                item.current = Some(output_current(c, output));
                item.conflict = item.current.as_ref().is_some_and(|current| {
                    ["index", "session"].iter().any(|key| {
                        !current[*key].as_str().unwrap_or_default().is_empty()
                            && !same_path(&current[*key], value)
                    })
                });
                if lexical.starts_with("\\\\") && !lexical.starts_with("\\\\?\\")
                    || lexical.starts_with("\\\\?\\unc\\")
                {
                    item.applicable = false;
                    item.reason = "网络路径不适用".into();
                } else if raw.is_empty() || !Path::new(raw).is_absolute() {
                    item.applicable = false;
                    item.reason = "输出路径无效".into();
                } else {
                    // Guard before exists: never inspect a protected production directory.
                    match c.state.assets.guard.resolve(Some(Path::new(raw))) {
                        Err(_) => {
                            item.applicable = false;
                            item.reason = "输出路径不适用".into();
                        }
                        Ok(path) if !path.is_dir() => item.reason = "路径不存在".into(),
                        _ => (),
                    }
                }
                rows.push(item);
            }
        }
        Ok(rows)
    }

    fn media(u: &Upgrade, item: &Item) -> Result<PathBuf> {
        let path = u.media_path(&item.record)?;
        if !aixkom_store::check_plain_file(&path)? {
            return Err(Error::Invalid("missing media"));
        }
        let file = fs::File::open(&path)?;
        aixkom_store::check_single_link(&file)?;
        if file.metadata()?.len() > 20 * 1024 * 1024 {
            return Err(Error::Invalid("media too large"));
        }
        let digest = format!("{:x}", Sha256::digest(fs::read(&path)?));
        if digest
            != item.payload["sha256"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase()
        {
            return Err(Error::Invalid("corrupt media"));
        }
        watermark::prepare_file(&path).map_err(bridge_failure)?;
        Ok(path)
    }

    fn mapping(root: &Path, assets: &[Item]) -> BTreeMap<String, String> {
        let current = watermark::records(root);
        let mut map: BTreeMap<_, _> = current
            .iter()
            .map(|r| (r.id.clone(), r.id.clone()))
            .collect();
        for item in assets {
            if let Some(existing) = current
                .iter()
                .find(|r| r.sha256 == item.payload["sha256"].as_str().unwrap_or_default())
            {
                map.insert(item.key.clone(), existing.id.clone());
            } else if current.iter().any(|r| r.id == item.key) {
                // An id collision does not establish that the source preset's image exists.
                map.remove(&item.key);
            }
        }
        map
    }

    fn watermark_items(c: &Context<'_>, u: &Upgrade) -> Result<Vec<Item>> {
        let root = &c.state.info.data_root;
        let existing = watermark::records(root);
        let mut rows = Vec::new();
        for record in u.documents("watermarks.json")? {
            if record.payload["id"] == "builtin" {
                continue;
            }
            let key = record.payload["id"].as_str().unwrap_or_default().to_owned();
            let mut payload = record.payload.clone();
            if let Some(sha) = payload["sha256"].as_str() {
                payload["sha256"] = json!(sha.to_ascii_lowercase());
            }
            let mut item = document_item(record, key, payload)?;
            item.current = existing
                .iter()
                .find(|r| r.sha256 == item.payload["sha256"].as_str().unwrap_or_default())
                .or_else(|| existing.iter().find(|r| r.id == item.key))
                .map(serde_json::to_value)
                .transpose()?;
            item.conflict = item
                .current
                .as_ref()
                .is_some_and(|v| v["sha256"] != item.payload["sha256"]);
            if media(u, &item).is_err() && !equal(&item) {
                item.applicable = false;
                item.reason = "图片缺失或已损坏".into();
            }
            if aixkom_watermark_core::validate_name(
                item.payload["name"].as_str().unwrap_or_default(),
            )
            .is_err()
            {
                item.applicable = false;
                item.reason = "素材名称无效".into();
            }
            rows.push(item);
        }
        let ids = mapping(root, &rows);
        let presets = settings::presets(root);
        for record in u.documents("watermark_presets.json")? {
            let key = record.payload["id"].as_str().unwrap_or_default().to_owned();
            let mut payload = record.payload.clone();
            let cleaned = settings::clean(
                &payload["config"],
                &["item_ids", "original", "_asset_snapshot"],
            )
            .map_err(failure);
            let mut config = cleaned.unwrap_or(Value::Null);
            let dependency = if config["kind"] != "文字水印" {
                config["watermark_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            } else {
                None
            };
            let mut dependencies = Vec::new();
            let mut validation = config.clone();
            let mut valid = true;
            if let Some(dep) = &dependency {
                if let Some(mapped) = ids.get(dep) {
                    config["watermark_id"] = json!(mapped);
                    validation = config.clone();
                } else if let Some(asset) = rows.iter().find(|i| {
                    i.key == *dep
                        && i.applicable
                        && Path::new(&i.record.source_path).parent()
                            == Path::new(&record.source_path).parent()
                }) {
                    dependencies.push(asset.id.clone());
                    if let Ok(path) = media(u, asset) {
                        validation["watermark_id"] = Value::Null;
                        validation["image_path"] = json!(path);
                    } else {
                        valid = false;
                    }
                } else {
                    valid = false;
                }
            }
            valid &= settings::validation::single(root, &validation).is_ok();
            valid &=
                aixkom_watermark_core::validate_name(payload["name"].as_str().unwrap_or_default())
                    .is_ok();
            payload["config"] = config;
            let mut item = document_item(record, key, payload)?;
            item.dependencies = dependencies;
            item.applicable = valid;
            if !valid {
                item.reason = "预设无效或缺少依赖素材".into();
            }
            item.current = presets
                .as_array()
                .into_iter()
                .flatten()
                .find(|p| p["id"] == item.payload["id"])
                .cloned();
            item.conflict = item.current.as_ref().is_some_and(|v| v != &item.payload);
            rows.push(item);
        }
        Ok(rows)
    }

    fn editable(rule: &Value) -> Value {
        json!({"width":rule["width"],"height":rule["height"],"max_kb":rule["max_kb"]})
    }
    fn rule_items(u: &Upgrade, current: &Value) -> Result<Vec<Item>> {
        let baseline: Value = serde_json::from_str(aixkom_compression::DEFAULT_RULES)?;
        let baseline = aixkom_compression::catalog::listing(&baseline).map_err(failure)?;
        let current = aixkom_compression::catalog::listing(current).map_err(failure)?;
        let mut rows = Vec::new();
        for record in u.documents("platform_rules.json")? {
            for rule in aixkom_compression::catalog::listing(&record.payload).map_err(failure)? {
                let Some(base) = baseline.iter().find(|b| b["key"] == rule["key"]) else {
                    continue;
                };
                let payload = editable(&rule);
                if editable(base) == payload {
                    continue;
                }
                let key = rule["key"].as_str().unwrap_or_default().to_owned();
                let mut item = document_item(record.clone(), key, payload)?;
                item.current = current
                    .iter()
                    .find(|r| r["key"] == rule["key"])
                    .map(editable);
                item.conflict = item
                    .current
                    .as_ref()
                    .is_some_and(|v| v != &editable(base) && v != &item.payload);
                item.applicable = item.current.is_some()
                    && ["width", "height", "max_kb"].iter().all(|k| {
                        item.payload[k].as_i64().is_some_and(|v| {
                            if *k == "max_kb" {
                                (1..=102400).contains(&v)
                            } else {
                                (16..=16000).contains(&v)
                            }
                        })
                    });
                rows.push(item);
            }
        }
        Ok(rows)
    }

    fn check(item: &Item, shown: &[Item]) -> Result<()> {
        if item.applied || equal(item) {
            return Ok(());
        }
        if !item.applicable {
            return Err(Error::Invalid("select one applicable source per key"));
        }
        let prior = shown
            .iter()
            .find(|p| p.id == item.id)
            .ok_or(Error::Invalid("refresh upgrade list"))?;
        if prior.current != item.current {
            if item.table == "session.json"
                && ["index", "session"].iter().all(|key| {
                    item.current.as_ref().is_some_and(|c| {
                        same_path(&c[*key], &item.payload)
                            || prior.current.as_ref().is_some_and(|p| p[*key] == c[*key])
                    })
                })
            {
                return Ok(());
            }
            return Err(Error::Invalid("upgrade conflict changed; refresh list"));
        }
        Ok(())
    }
    pub(super) fn apply(
        c: &Context<'_>,
        u: &Upgrade,
        category: &str,
        ids: &[String],
        shown: &[Item],
    ) -> Result<State> {
        let items = list(c, u, category)?;
        let mut keys = BTreeSet::new();
        for id in ids {
            let item = items
                .iter()
                .find(|i| &i.id == id)
                .ok_or(Error::Invalid("unknown upgrade item"))?;
            check(item, shown)?;
            if !keys.insert((&item.table, &item.key)) {
                return Err(Error::Invalid("select one applicable source per key"));
            }
            if item
                .dependencies
                .iter()
                .any(|dep| !ids.contains(dep) && !items.iter().any(|i| &i.id == dep && i.applied))
            {
                return Err(Error::Invalid("missing watermark dependency"));
            }
        }
        match category {
            "settings" => {
                for item in items.iter().filter(|i| ids.contains(&i.id) && !i.applied) {
                    apply_setting(c, u, item, shown)?;
                }
            }
            "watermarks" => {
                let _library = watermark::EDIT_LIBRARY.lock().map_err(failure)?;
                let _writer = settings::WRITER.lock().map_err(failure)?;
                let current = watermark_items(c, u)?;
                for item in current.iter().filter(|i| ids.contains(&i.id)) {
                    check(item, shown)?;
                }
                for item in current
                    .iter()
                    .filter(|i| ids.contains(&i.id) && i.table == "watermarks.json" && !equal(i))
                {
                    apply_asset(c, u, item)?;
                    u.acknowledge(std::slice::from_ref(&item.id))?;
                }
                let map = mapping(&c.state.info.data_root, &current);
                for item in current
                    .iter()
                    .filter(|i| ids.contains(&i.id) && i.table == "watermark_presets.json")
                {
                    let mut p = item.payload.clone();
                    if let Some(id) = p["config"]["watermark_id"]
                        .as_str()
                        .and_then(|id| map.get(id))
                    {
                        p["config"]["watermark_id"] = json!(id);
                    }
                    let actual = settings::presets(&c.state.info.data_root);
                    if !actual.as_array().into_iter().flatten().any(|v| v == &p) {
                        settings::change_preset_locked(
                            &c.state.info.data_root,
                            Some(&p["name"]),
                            Some(&p["config"]),
                            Some(&p["id"]),
                            true,
                        )
                        .map_err(failure)?;
                    }
                    u.acknowledge(std::slice::from_ref(&item.id))?;
                }
            }
            "platform_rules" => {
                export::job_state(c)
                    .map_err(bridge_failure)?
                    .while_idle(|| {
                        let _guard = compression::CATALOG
                            .write()
                            .map_err(crate::handlers::lock_error)?;
                        let path = compression::path(c)?;
                        let current = aixkom_compression::catalog::read(&path)
                            .map_err(|e| crate::handlers::invalid(&e.to_string()))?;
                        let current = rule_items(u, &current)
                            .map_err(|_| crate::handlers::invalid("无法读取导入规则。"))?;
                        for item in current.iter().filter(|i| ids.contains(&i.id)) {
                            check(item, shown).map_err(|_| {
                                crate::handlers::invalid("当前数据已变化，请刷新列表后重新确认。")
                            })?;
                            if !equal(item) {
                                let p = &item.payload;
                                aixkom_compression::catalog::update(
                                    &path,
                                    &item.key,
                                    p["width"].as_i64().unwrap_or_default(),
                                    p["height"].as_i64().unwrap_or_default(),
                                    p["max_kb"].as_i64().unwrap_or_default(),
                                )
                                .map_err(|e| crate::handlers::invalid(&e.to_string()))?;
                            }
                            u.acknowledge(std::slice::from_ref(&item.id))
                                .map_err(|_| crate::handlers::internal("无法记录导入状态。"))?;
                        }
                        Ok(())
                    })
                    .map_err(bridge_failure)?;
            }
            _ => return Err(Error::Invalid("category not connected")),
        }
        u.acknowledge(ids)?;
        let mut complete = u
            .list("qianchuan")?
            .iter()
            .all(|i| i.applied || !i.applicable);
        for category in ["settings", "watermarks", "platform_rules"] {
            complete &= list(c, u, category)?
                .iter()
                .all(|i| i.applied || !i.applicable);
        }
        if complete {
            u.complete_documents()
        } else {
            u.state()
        }
    }

    fn apply_setting(c: &Context<'_>, u: &Upgrade, item: &Item, shown: &[Item]) -> Result<()> {
        let root = &c.state.info.data_root;
        if item.table == "preferences.json" {
            let _guard = settings::WRITER.lock().map_err(failure)?;
            let mut prefs = settings::preferences(root);
            if !prefs.is_object() {
                return Err(Error::Invalid("invalid preferences document"));
            }
            let mut latest = item.clone();
            latest.current = Some(preference_value(&item.key, &prefs[&item.key]));
            check(&latest, shown)?;
            if !equal(&latest) {
                prefs[&item.key] = item.payload.clone();
                settings::set_preferences_locked(root, &prefs).map_err(failure)?;
            }
        } else {
            let source = &item.payload;
            let commit = |index: &Value| -> Result<()> {
                let _writer = settings::WRITER.lock().map_err(failure)?;
                let current = output_current(c, index);
                let prior = shown
                    .iter()
                    .find(|s| s.id == item.id)
                    .ok_or(Error::Invalid("refresh upgrade list"))?;
                for key in ["index", "session"] {
                    if !same_path(&current[key], source)
                        && prior
                            .current
                            .as_ref()
                            .is_none_or(|p| p[key] != current[key])
                    {
                        return Err(Error::Invalid("upgrade conflict changed; refresh list"));
                    }
                }
                if !same_path(&current["session"], source) {
                    let mut saved = settings::envelope(root);
                    if !saved.is_object() {
                        return Err(Error::Invalid("invalid session envelope"));
                    }
                    saved["output"] = source.clone();
                    settings::write(&root.join("session.json"), &saved)?;
                }
                Ok(())
            };
            let index = c.state.assets.index.lock().map_err(failure)?;
            if same_path(&json!(index.output), source) {
                commit(&json!(index.output))?;
            } else {
                drop(index);
                c.state
                    .assets
                    .change(|index| {
                        commit(&json!(index.output)).map_err(std::io::Error::other)?;
                        index.output = PathBuf::from(source.as_str().unwrap_or_default());
                        Ok(())
                    })
                    .map_err(bridge_failure)?;
            }
        }
        u.acknowledge(std::slice::from_ref(&item.id))?;
        Ok(())
    }

    fn apply_asset(c: &Context<'_>, u: &Upgrade, item: &Item) -> Result<()> {
        let root = &c.state.info.data_root;
        let path = media(u, item)?;
        let mut records = watermark::records(root);
        if records
            .iter()
            .any(|r| r.sha256 == item.payload["sha256"].as_str().unwrap_or_default())
        {
            return Ok(());
        }
        let name = aixkom_watermark_core::available_asset_name(
            item.payload["name"].as_str().unwrap_or_default(),
            records.iter().filter(|r| r.id != item.key).map(|r| &r.name),
        )
        .map_err(failure)?;
        let directory = root.join("watermarks");
        export::checked_dir(c, &directory).map_err(bridge_failure)?;
        fs::create_dir_all(&directory)?;
        let file = format!(
            "{}.{}",
            uuid::Uuid::new_v4().simple(),
            path.extension().and_then(|s| s.to_str()).unwrap_or("png")
        );
        let target = directory.join(&file);
        export::atomic_bytes(&target, &fs::read(&path)?, false)?;
        records.retain(|r| r.id != item.key);
        records.push(watermark::Record {
            id: item.key.clone(),
            name,
            file,
            sha256: item.payload["sha256"].as_str().unwrap_or_default().into(),
        });
        if let Err(error) = export::atomic_json(&root.join("watermarks.json"), &records) {
            let _ = fs::remove_file(target);
            return Err(error.into());
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::handlers::tests::{isolated_state, synthetic_asset, write_test_png};
        fn fixture(
            alter: impl FnOnce(&Path, &Path),
        ) -> (tempfile::TempDir, crate::ShellState, Upgrade) {
            let temp = tempfile::tempdir().unwrap();
            let source = temp.path().join("legacy");
            fs::create_dir_all(source.join("watermarks")).unwrap();
            let output = temp.path().join("output");
            fs::create_dir(&output).unwrap();
            write_test_png(&source.join("watermarks/mark.png"));
            let digest = format!(
                "{:x}",
                Sha256::digest(fs::read(source.join("watermarks/mark.png")).unwrap())
            );
            let save = |name: &str, value: Value| {
                fs::write(source.join(name), serde_json::to_vec(&value).unwrap()).unwrap()
            };
            save(
                "preferences.json",
                json!({"theme":"dark","reduce_motion":true}),
            );
            save(
                "session.json",
                json!({"output":output,"items":[{"id":"legacy","path":"C:/old/image.png"}],"session":{"schema_version":2}}),
            );
            save(
                "watermarks.json",
                json!([{"id":"legacy-mark","name":"Mark","file":"mark.png","sha256":digest}]),
            );
            save(
                "watermark_presets.json",
                json!([{"id":"preset","name":"Preset","config":{"kind":"图片水印","watermark_id":"legacy-mark","image_path":"__builtin__","opacity":65}}]),
            );
            let mut rules: Value = serde_json::from_str(aixkom_compression::DEFAULT_RULES).unwrap();
            rules["platforms"][0]["rules"][0]["width"] = json!(1234);
            save("platform_rules.json", rules);
            alter(&source, temp.path());
            let state = isolated_state(temp.path());
            let u = Upgrade::new(&state.info.data_root).unwrap();
            u.detect(Some(&source)).unwrap();
            u.prepare().unwrap();
            (temp, state, u)
        }
        fn context(state: &crate::ShellState) -> Context<'_> {
            Context {
                state,
                window: None,
            }
        }
        fn selected(rows: &[Item]) -> Vec<String> {
            rows.iter()
                .filter(|i| i.selected)
                .map(|i| i.id.clone())
                .collect()
        }
        fn forget(u: &Upgrade, root: &Path) {
            let mut state = u.state().unwrap();
            state.applied.clear();
            aixkom_store::Store::open(&root.join("qianchuan"))
                .unwrap()
                .update_documents(&[(
                    aixkom_store::DocumentKind::Setting,
                    "upgrade_import:v1",
                    Some(&serde_json::to_value(state).unwrap()),
                )])
                .unwrap();
        }
        #[test]
        fn settings_defaults_conflicts_and_explicit_overwrite() {
            let (_temp, state, u) = fixture(|_, _| {});
            let c = context(&state);
            let rows = list(&c, &u, "settings").unwrap();
            assert_eq!(selected(&rows).len(), 3);
            crate::handlers::settings::write(
                &state.info.data_root.join("preferences.json"),
                &json!({"theme":"light","reduce_motion":false}),
            )
            .unwrap();
            let other = state.info.data_root.join("other");
            state
                .assets
                .change(|index| {
                    index.output = other;
                    Ok(())
                })
                .unwrap();
            let rows = list(&c, &u, "settings").unwrap();
            let output = rows.iter().find(|i| i.key == "output").unwrap();
            assert!(output.conflict && !output.selected);
            apply(
                &c,
                &u,
                "settings",
                &rows.iter().map(|i| i.id.clone()).collect::<Vec<_>>(),
                &rows,
            )
            .unwrap();
            assert_eq!(
                settings::preferences(&state.info.data_root),
                json!({"theme":"dark","reduce_motion":true})
            );
            assert_eq!(
                state.assets.index.lock().unwrap().output,
                Path::new(output.payload.as_str().unwrap())
            );
        }
        #[test]
        fn nondefault_preferences_conflict_and_explicit_defaults_replace_them() {
            let (_temp, state, u) = fixture(|source, _| {
                fs::write(
                    source.join("preferences.json"),
                    json!({"theme":"light","reduce_motion":false}).to_string(),
                )
                .unwrap();
            });
            let c = context(&state);
            settings::write(
                &state.info.data_root.join("preferences.json"),
                &json!({"theme":"dark","reduce_motion":true}),
            )
            .unwrap();
            let rows = list(&c, &u, "settings").unwrap();
            let prefs: Vec<_> = rows
                .iter()
                .filter(|i| i.table == "preferences.json")
                .collect();
            assert!(prefs.iter().all(|i| i.conflict && !i.selected));
            apply(
                &c,
                &u,
                "settings",
                &prefs.iter().map(|i| i.id.clone()).collect::<Vec<_>>(),
                &rows,
            )
            .unwrap();
            assert_eq!(
                settings::preferences(&state.info.data_root),
                json!({"theme":"light","reduce_motion":false})
            );
        }
        #[test]
        fn missing_output_is_unchecked_and_unc_is_inapplicable() {
            for (raw, applicable, reason) in [
                ("missing", true, "路径不存在"),
                (r"\\server\share\never-probe", false, "网络路径不适用"),
            ] {
                let (_temp, state, u) = fixture(|source, root| {
                    let output = if raw == "missing" {
                        json!(root.join("does-not-exist"))
                    } else {
                        json!(raw)
                    };
                    fs::write(
                        source.join("session.json"),
                        json!({"output":output}).to_string(),
                    )
                    .unwrap();
                });
                let rows = list(&context(&state), &u, "settings").unwrap();
                let item = rows.iter().find(|i| i.key == "output").unwrap();
                assert_eq!(item.applicable, applicable);
                assert!(!item.selected);
                assert_eq!(item.reason, reason);
            }
        }
        #[test]
        fn json_written_before_accounting_recovers_without_rewrite() {
            let (_temp, state, u) = fixture(|_, _| {});
            let c = context(&state);
            for category in ["settings", "watermarks"] {
                let rows = list(&c, &u, category).unwrap();
                apply(&c, &u, category, &selected(&rows), &rows).unwrap();
            }
            forget(&u, &state.info.data_root);
            let names = [
                "preferences.json",
                "session.json",
                "watermarks.json",
                "watermark_presets.json",
                "r5-assets/index.json",
            ];
            let before: Vec<_> = names
                .iter()
                .map(|n| {
                    let p = state.info.data_root.join(n);
                    (
                        fs::read(&p).unwrap(),
                        fs::metadata(p).unwrap().modified().unwrap(),
                    )
                })
                .collect();
            for category in ["settings", "watermarks"] {
                let rows = list(&c, &u, category).unwrap();
                assert!(rows.iter().all(|i| i.applied));
                apply(
                    &c,
                    &u,
                    category,
                    &rows.iter().map(|i| i.id.clone()).collect::<Vec<_>>(),
                    &rows,
                )
                .unwrap();
            }
            for (name, prior) in names.iter().zip(before) {
                let p = state.info.data_root.join(name);
                assert_eq!(
                    (
                        fs::read(&p).unwrap(),
                        fs::metadata(p).unwrap().modified().unwrap()
                    ),
                    prior
                );
            }
        }
        #[test]
        fn partial_output_commit_recovers_each_side_and_keeps_current_items() {
            for index_first in [true, false] {
                let (_temp, state, u) = fixture(|_, _| {});
                let c = context(&state);
                let rows = list(&c, &u, "settings").unwrap();
                let output = rows.iter().find(|i| i.key == "output").unwrap();
                let image = state.info.data_root.join("current.png");
                write_test_png(&image);
                state
                    .assets
                    .change(|i| {
                        i.items.push(synthetic_asset(&image, "current"));
                        if index_first {
                            i.output = PathBuf::from(output.payload.as_str().unwrap());
                        }
                        Ok(())
                    })
                    .unwrap();
                settings::write(&state.info.data_root.join("session.json"),&json!({"items":[{"id":"current-session"}],"session":{"tool":"home"},"output":if index_first {json!("")}else{output.payload.clone()}})).unwrap();
                apply(&c, &u, "settings", std::slice::from_ref(&output.id), &rows).unwrap();
                assert_eq!(state.assets.index.lock().unwrap().items[0].id, "current");
                let saved = settings::envelope(&state.info.data_root);
                assert_eq!(saved["items"][0]["id"], "current-session");
                assert_eq!(saved["session"]["tool"], "home");
                assert_eq!(saved["output"], output.payload);
            }
        }
        #[test]
        fn ordinary_preferences_writer_and_import_merge_under_same_lock() {
            let (_temp, state, u) = fixture(|_, _| {});
            let c = context(&state);
            let rows = list(&c, &u, "settings").unwrap();
            let motion = rows.iter().find(|i| i.key == "reduce_motion").unwrap();
            std::thread::scope(|scope| {
                let held = settings::WRITER.lock().unwrap();
                let (tx, rx) = std::sync::mpsc::channel();
                let (done_tx, done_rx) = std::sync::mpsc::channel();
                let state = &state;
                let c = &c;
                let importing = scope
                    .spawn(|| apply(c, &u, "settings", std::slice::from_ref(&motion.id), &rows));
                let worker = scope.spawn(move || {
                    tx.send(()).unwrap();
                    let request = aixkom_contracts::BridgeRequest {
                        method: "update_preferences".into(),
                        args: vec![json!({"theme":"dark","reduce_motion":true})],
                        request_id: "normal".into(),
                    };
                    let reply = state.registry.dispatch(c, &request);
                    done_tx.send(()).unwrap();
                    reply
                });
                rx.recv().unwrap();
                assert!(
                    done_rx
                        .recv_timeout(std::time::Duration::from_millis(30))
                        .is_err()
                );
                drop(held);
                assert_eq!(
                    serde_json::to_value(worker.join().unwrap()).unwrap()["ok"],
                    true
                );
                importing.join().unwrap().unwrap();
            });
            assert_eq!(
                settings::preferences(&state.info.data_root),
                json!({"theme":"dark","reduce_motion":true})
            );
        }
        #[test]
        fn concurrent_field_change_requires_new_confirmation() {
            let (_temp, state, u) = fixture(|_, _| {});
            let c = context(&state);
            let rows = list(&c, &u, "settings").unwrap();
            let output = rows.iter().find(|i| i.key == "output").unwrap();
            state
                .assets
                .change(|i| {
                    i.output = state.info.data_root.join("new-choice");
                    Ok(())
                })
                .unwrap();
            assert!(apply(&c, &u, "settings", std::slice::from_ref(&output.id), &rows).is_err());
        }
        #[test]
        fn assets_missing_corrupt_traversal_and_bad_decode_are_unavailable() {
            for mode in ["missing", "hash", "traversal", "decode"] {
                let (_temp, state, u) = fixture(|source, _| {
                    let path = source.join("watermarks/mark.png");
                    if mode == "missing" {
                        fs::remove_file(&path).unwrap();
                    }
                    let mut rows: Value =
                        serde_json::from_slice(&fs::read(source.join("watermarks.json")).unwrap())
                            .unwrap();
                    if mode == "hash" {
                        rows[0]["sha256"] = json!("0".repeat(64));
                    }
                    if mode == "traversal" {
                        rows[0]["file"] = json!("../mark.png");
                    }
                    if mode == "decode" {
                        fs::write(&path, b"not an image").unwrap();
                        rows[0]["sha256"] = json!(format!("{:x}", Sha256::digest(b"not an image")));
                    }
                    fs::write(source.join("watermarks.json"), rows.to_string()).unwrap();
                });
                let rows = list(&context(&state), &u, "watermarks").unwrap();
                assert!(rows.iter().all(|i| !i.applicable && !i.selected), "{mode}");
            }
        }
        #[test]
        fn asset_hash_dedup_rewrites_preset_id_without_second_file() {
            let (_temp, state, u) = fixture(|_, _| {});
            let c = context(&state);
            let rows = list(&c, &u, "watermarks").unwrap();
            let asset = rows.iter().find(|i| i.table == "watermarks.json").unwrap();
            let directory = state.info.data_root.join("watermarks");
            fs::create_dir(&directory).unwrap();
            fs::copy(media(&u, asset).unwrap(), directory.join("existing.png")).unwrap();
            settings::write(&state.info.data_root.join("watermarks.json"),&json!([{"id":"existing","name":"Existing","file":"existing.png","sha256":asset.payload["sha256"]}])).unwrap();
            let rows = list(&c, &u, "watermarks").unwrap();
            let preset = rows
                .iter()
                .find(|i| i.table == "watermark_presets.json")
                .unwrap();
            assert_eq!(preset.payload["config"]["watermark_id"], "existing");
            apply(
                &c,
                &u,
                "watermarks",
                std::slice::from_ref(&preset.id),
                &rows,
            )
            .unwrap();
            assert_eq!(
                settings::presets(&state.info.data_root)[0]["config"]["watermark_id"],
                "existing"
            );
            assert_eq!(fs::read_dir(directory).unwrap().count(), 1);
        }
        #[test]
        fn preset_without_selected_dependency_is_rejected_before_writes() {
            let (_temp, state, u) = fixture(|_, _| {});
            let c = context(&state);
            let rows = list(&c, &u, "watermarks").unwrap();
            let preset = rows
                .iter()
                .find(|i| i.table == "watermark_presets.json")
                .unwrap();
            assert_eq!(preset.dependencies.len(), 1);
            assert!(
                apply(
                    &c,
                    &u,
                    "watermarks",
                    std::slice::from_ref(&preset.id),
                    &rows
                )
                .is_err()
            );
            assert!(!state.info.data_root.join("watermarks.json").exists());
        }
        #[test]
        fn same_id_conflicts_require_explicit_asset_and_preset_selection() {
            let (_temp, state, u) = fixture(|_, _| {});
            let c = context(&state);
            settings::write(&state.info.data_root.join("watermarks.json"),&json!([{"id":"legacy-mark","name":"Other","file":"other.png","sha256":"0".repeat(64)}])).unwrap();
            settings::write(
                &state.info.data_root.join("watermark_presets.json"),
                &json!([{"id":"preset","name":"Other","config":{"opacity":20}}]),
            )
            .unwrap();
            let rows = list(&c, &u, "watermarks").unwrap();
            assert!(rows.iter().all(|i| i.conflict && !i.selected));
            let preset = rows
                .iter()
                .find(|i| i.table == "watermark_presets.json")
                .unwrap();
            assert_eq!(preset.dependencies.len(), 1);
            assert!(
                apply(
                    &c,
                    &u,
                    "watermarks",
                    std::slice::from_ref(&preset.id),
                    &rows
                )
                .is_err()
            );
            apply(
                &c,
                &u,
                "watermarks",
                &rows.iter().map(|i| i.id.clone()).collect::<Vec<_>>(),
                &rows,
            )
            .unwrap();
            assert_eq!(
                settings::presets(&state.info.data_root)[0]["name"],
                "Preset"
            );
        }
        #[test]
        fn only_changed_rules_list_and_unknown_export_state_rejects_apply() {
            let (_temp, state, u) = fixture(|_, _| {});
            let c = context(&state);
            let rows = list(&c, &u, "platform_rules").unwrap();
            assert_eq!(rows.len(), 1);
            assert!(rows[0].selected);
            assert!(apply(&c, &u, "platform_rules", &selected(&rows), &rows).is_err());
            assert!(!state.info.data_root.join("platform_rules.json").exists());
            let mut rules: Value = serde_json::from_str(aixkom_compression::DEFAULT_RULES).unwrap();
            rules["platforms"][0]["rules"][0]["width"] = json!(1200);
            settings::write(&state.info.data_root.join("platform_rules.json"), &rules).unwrap();
            let rows = list(&c, &u, "platform_rules").unwrap();
            assert!(rows[0].conflict && !rows[0].selected);
            rules["platforms"][0]["rules"][0]["width"] = json!(1234);
            settings::write(&state.info.data_root.join("platform_rules.json"), &rules).unwrap();
            let rows = list(&c, &u, "platform_rules").unwrap();
            assert!(rows[0].applied);
        }
        #[test]
        fn media_survives_restart_and_defer_then_decline_cleans_it() {
            let (_temp, state, u) = fixture(|_, _| {});
            let rows = list(&context(&state), &u, "watermarks").unwrap();
            let path = media(&u, &rows[0]).unwrap();
            u.decision("deferred").unwrap();
            drop(u);
            aixkom_upgrade_import::cleanup_staging(&state.info.data_root).unwrap();
            assert!(path.exists());
            let u = Upgrade::new(&state.info.data_root).unwrap();
            u.decision("declined").unwrap();
            assert!(!path.exists());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn new_handlers_persist_decisions_and_validate_arguments_without_legacy_access() {
        use crate::{
            AppInfo, ShellState,
            data_root::DataRootGuard,
            modules::{Assembly, Host},
        };
        use aixkom_contracts::{BridgeRequest, ShutdownCoordinator};
        let dir = tempfile::tempdir().unwrap();
        let guard = DataRootGuard::new(dir.path(), dir.path()).unwrap();
        let root = dir.path().join("data");
        let assembly = Assembly::production().unwrap();
        let registry = super::super::Registry::new(&assembly, &root, Host::Isolated).unwrap();
        let methods = assembly.methods;
        let state = ShellState {
            registry,
            assets: super::super::AssetContext::new(root.join("assets"), guard).unwrap(),
            events: Default::default(),
            info: AppInfo::from_methods(root.clone(), &methods),
            methods,
            shutdown: Mutex::new(ShutdownCoordinator::new(std::time::Duration::from_secs(10))),
        };
        let context = Context {
            state: &state,
            window: None,
        };
        let call = |method: &str, args: Vec<Value>| {
            serde_json::to_value(state.registry.dispatch(
                &context,
                &BridgeRequest {
                    method: format!("upgrade_import_{method}"),
                    args,
                    request_id: "r18-test".into(),
                },
            ))
            .unwrap()
        };
        assert_eq!(call("status", vec![])["data"]["phase"], "undetected");
        assert_eq!(
            call("categories", vec![])["data"].as_array().unwrap().len(),
            5
        );
        assert_eq!(call("list", vec![json!("qianchuan")])["data"], json!([]));
        assert_eq!(call("prepare", vec![])["ok"], false);
        assert_eq!(call("defer", vec![])["data"]["phase"], "deferred");
        assert_eq!(call("decline", vec![])["data"]["declined"], true);
        assert_eq!(call("reopen", vec![])["data"]["declined"], false);
        assert_eq!(
            call("apply", vec![json!("missing"), json!([])])["ok"],
            false
        );
        assert_eq!(call("status", vec![Value::Null])["code"], "invalid_args");
        LISTS.lock().unwrap().remove(&root);
    }
}
