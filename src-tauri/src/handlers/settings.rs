use super::{Context, Handler, truthy};
use aixkom_contracts::BridgeReply;
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};
mod json_file;
#[cfg(test)]
mod tests;
pub(crate) mod validation;

pub(crate) const METHODS: &[(&str, Handler)] = &[
    ("save_preset", save_preset),
    ("delete_preset", delete_preset),
    ("rename_preset", rename_preset),
    ("history", list_history),
    ("update_preferences", update_preferences),
    ("save_session", save_session),
    ("save_template", save_template),
    ("load_template", load_template),
];
pub(crate) static WRITER: Mutex<()> = Mutex::new(());
type Result<T> = std::result::Result<T, String>;
fn response(value: Result<Value>) -> BridgeReply {
    super::reply(value.map_err(|e| super::invalid(&e)))
}
pub(crate) fn read(path: &Path, default: Value) -> Value {
    if validation::check_path(path).is_err()
        || !fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !m.is_symlink())
    {
        return default;
    }
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(default)
}
pub(crate) fn write(path: &Path, data: &Value) -> io::Result<()> {
    validation::check_path(path).map_err(io::Error::other)?;
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(
        serde_json::to_string_pretty(&json_file::PythonJson(data))?
            .replace('\n', "\r\n")
            .as_bytes(),
    )?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}
pub(super) fn history(root: &Path) -> Value {
    let mut rows=read(&root.join("history.pending.json"),json!([]));
    let old=read(&root.join("history.json"),json!([]));
    if let Some(r)=rows.as_array_mut(){
        let pending=r.iter().filter_map(|v|v["id"].as_str().map(str::to_string)).collect::<std::collections::HashSet<_>>();
        r.extend(old.as_array().into_iter().flatten().filter(|v|v["id"].as_str().is_none_or(|id|!pending.contains(id))).cloned());
        return rows
    }
    if old.is_array(){old}else{json!([])}
}
pub(super) fn preferences(root: &Path) -> Value {
    read(
        &root.join("preferences.json"),
        json!({"theme":"light","reduce_motion":false}),
    )
}
pub(super) fn presets(root: &Path) -> Value {
    read(&root.join("watermark_presets.json"), json!([]))
}
pub(crate) fn envelope(root: &Path) -> Value {
    read(&root.join("session.json"), json!({}))
}
pub(super) fn session(root: &Path) -> Value {
    envelope(root)
        .get("session")
        .cloned()
        .unwrap_or_else(|| migrate(json!({})))
}
fn migrate(mut value: Value) -> Value {
    if !value.is_object() {
        value = json!({})
    }
    if value["tool"] == "photo-editor" {
        value["tool"] = json!("home")
    }
    if validation::number(&value["schema_version"]).unwrap_or(0.0) < 2.0 {
        if !value["watermark"].is_object() {
            value["watermark"] = json!({})
        }
        let wm = &mut value["watermark"];
        if !truthy(&wm["output_format"])
            || (wm["output_format"] == "保持原格式"
                && wm.get("jpeg_quality").is_none_or(|q| q == 95))
        {
            wm["output_format"] = json!("无损 PNG（原尺寸）")
        }
        wm.as_object_mut()
            .unwrap()
            .entry("height_percent")
            .or_insert(Value::Null);
        if !value["compressor"].is_object() {
            value["compressor"] = json!({})
        }
        let comp = value["compressor"].as_object_mut().unwrap();
        for (k, v) in [
            ("watermark_mode", json!("with")),
            ("compression_target", json!("rules")),
            ("target_percent", json!(50)),
        ] {
            comp.entry(k).or_insert(v);
        }
        value["schema_version"] = json!(2)
    }
    value
}
pub(crate) fn initialize(root: &Path) {
    let saved = envelope(root);
    let migrated = migrate(saved["session"].clone());
    if saved["session"] != migrated {
        // Startup remains usable when the existing document cannot be replaced.
        let _ = write(
            &root.join("session.json"),
            &session_document(&saved, migrated),
        );
    }
}
fn list_history(c: &Context<'_>, _: &[Value]) -> BridgeReply {
    BridgeReply::success(history(&c.state.info.data_root))
}
fn update_preferences(c: &Context<'_>, a: &[Value]) -> BridgeReply {
    response(set_preferences(&c.state.info.data_root, &a[0]))
}
fn set_preferences(root: &Path, prefs: &Value) -> Result<Value> {
    let _guard = WRITER.lock().map_err(|e| e.to_string())?;
    set_preferences_locked(root, prefs)
}
pub(crate) fn set_preferences_locked(root: &Path, prefs: &Value) -> Result<Value> {
    if !prefs.is_object() {
        return Err(format!(
            "'{}' object has no attribute 'get'",
            python_type(prefs)
        ));
    }
    let value = json!({"theme":if prefs["theme"]=="dark"{"dark"}else{"light"},"reduce_motion":truthy(&prefs["reduce_motion"])});
    write(&root.join("preferences.json"), &value).map_err(|e| e.to_string())?;
    Ok(value)
}
fn save_session(c: &Context<'_>, a: &[Value]) -> BridgeReply {
    let root = &c.state.info.data_root;
    let index = match c.state.assets.index.lock() {
        Ok(i) => i,
        Err(e) => return super::lock_error(e),
    };
    let current = latest_assets(root).then(|| json!(index.list()));
    match store_session(root, &a[0], current) {
        Ok(v) => BridgeReply::success(v),
        Err(e) => super::internal(&e),
    }
}
// R5 and the Python desktop keep their item lists in different documents.
fn latest_assets(root: &Path) -> bool {
    let modified = |name: &str| {
        fs::metadata(root.join(name))
            .and_then(|m| m.modified())
            .ok()
    };
    modified("r5-assets/index.json")
        .is_some_and(|index| modified("session.json").is_none_or(|session| index >= session))
}
fn session_document(saved: &Value, session: Value) -> Value {
    json!({
        "items":saved.get("items").cloned().unwrap_or_else(||json!([])),
        "output":saved.get("output").cloned().unwrap_or_else(||json!("")),
        "session":session,
    })
}
fn store_session(root: &Path, value: &Value, current: Option<Value>) -> Result<Value> {
    let _guard = WRITER.lock().map_err(|e| e.to_string())?;
    if !value.is_object() {
        return Err(format!(
            "'{}' object has no attribute 'setdefault'",
            python_type(value)
        ));
    }
    let mut value = value.clone();
    value
        .as_object_mut()
        .unwrap()
        .entry("schema_version")
        .or_insert(json!(2));
    let saved = current.unwrap_or_else(|| envelope(root));
    write(&root.join("session.json"), &session_document(&saved, value))
        .map_err(|e| e.to_string())?;
    Ok(Value::Null)
}
fn save_preset(c: &Context<'_>, a: &[Value]) -> BridgeReply {
    response(change_preset(
        &c.state.info.data_root,
        Some(&a[0]),
        Some(&a[1]),
        a.get(2),
    ))
}
fn rename_preset(c: &Context<'_>, a: &[Value]) -> BridgeReply {
    response(change_preset(
        &c.state.info.data_root,
        Some(&a[1]),
        None,
        Some(&a[0]),
    ))
}
fn delete_preset(c: &Context<'_>, a: &[Value]) -> BridgeReply {
    response(change_preset(
        &c.state.info.data_root,
        None,
        None,
        Some(&a[0]),
    ))
}
fn change_preset(
    root: &Path,
    name: Option<&Value>,
    config: Option<&Value>,
    id: Option<&Value>,
) -> Result<Value> {
    let _guard = WRITER.lock().map_err(|e| e.to_string())?;
    change_preset_locked(root, name, config, id, false)
}
pub(crate) fn change_preset_locked(
    root: &Path,
    name: Option<&Value>,
    config: Option<&Value>,
    id: Option<&Value>,
    import_new_id: bool,
) -> Result<Value> {
    let mut list = presets(root);
    let rows = list.as_array_mut().ok_or("预设文件格式无效。")?;
    let id = id.unwrap_or(&Value::Null);
    if let Some(name) = name {
        let existing = rows.iter().position(|p| p["id"] == *id);
        let raw = match config {
            Some(v) => v,
            None => &rows[existing.ok_or("预设不存在。")?]["config"],
        };
        let raw_name = match name {
            Value::String(s) => s.clone(),
            Value::Bool(true) => "True".to_string(),
            other if truthy(other) => other.to_string(),
            _ => String::new(),
        };
        let name = aixkom_watermark_core::validate_name(&raw_name).map_err(|e| e.to_string())?;
        let config = clean(raw, &["item_ids", "original", "_asset_snapshot"])?;
        validation::single(root, &config)?;
        let available = aixkom_watermark_core::available_asset_name(
            name,
            rows.iter()
                .filter(|p| p["id"] != *id)
                .filter_map(|p| p["name"].as_str()),
        )
        .map_err(|e| e.to_string())?;
        if available != name {
            return Err("已有同名预设，请使用其他名称或覆盖该预设。".into());
        }
        if let Some(i) = existing {
            rows[i]["name"] = json!(name);
            rows[i]["config"] = config
        } else if truthy(id) && !import_new_id {
            return Err("预设不存在。".into());
        } else {
            rows.push(
                json!({"id":if import_new_id {id.clone()} else {json!(uuid::Uuid::new_v4().simple().to_string())},"name":name,"config":config}),
            )
        }
    } else {
        rows.retain(|p| p["id"] != *id);
    }
    write(&root.join("watermark_presets.json"), &list).map_err(|e| e.to_string())?;
    Ok(json!({"presets":list}))
}
fn python_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::String(_) => "str",
        Value::Bool(_) => "bool",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
    }
}
pub(crate) fn clean(config: &Value, skip: &[&str]) -> Result<Value> {
    Ok(Value::Object(
        config
            .as_object()
            .ok_or_else(|| format!("'{}' object has no attribute 'items'", python_type(config)))?
            .iter()
            .filter(|(k, _)| !skip.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    ))
}
fn save_template(c: &Context<'_>, a: &[Value]) -> BridgeReply {
    response(save(&c.state.info.data_root, &a[0], &a[1], || {
        c.window
            .and_then(|w| tauri_plugin_aixkom_assets::save_template_json(w, "AIXKOM处理模板.json"))
    }))
}
fn save(
    root: &Path,
    tool: &Value,
    cfg: &Value,
    pick: impl FnOnce() -> Option<PathBuf>,
) -> Result<Value> {
    if !matches!(tool.as_str(), Some("watermark" | "compressor")) {
        return Err("此工具不使用图片处理模板。".into());
    }
    let config = clean(cfg, &["item_ids", "original"])?;
    validation::template(root, tool, &config)?;
    let Some(mut path) = pick() else {
        return Ok(json!({"cancelled":true}));
    };
    if !path.to_string_lossy().to_lowercase().ends_with(".json") {
        path.as_mut_os_string().push(".json")
    }
    validation::check_path(&path)?;
    write(&path, &json!({"version":1,"tool":tool,"config":config})).map_err(|e| e.to_string())?;
    Ok(json!({"path":path}))
}
fn load_template(c: &Context<'_>, _: &[Value]) -> BridgeReply {
    response(load(
        &c.state.info.data_root,
        c.window
            .and_then(tauri_plugin_aixkom_assets::open_template_json),
    ))
}
fn load(root: &Path, path: Option<PathBuf>) -> Result<Value> {
    let Some(path) = path else {
        return Ok(json!({"cancelled":true}));
    };
    validation::check_path(&path)?;
    let data: Value = serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    if !data.is_object() {
        return Err(format!(
            "'{}' object has no attribute 'get'",
            python_type(&data)
        ));
    }
    let (tool, config) = if let Some(cfg) = data.get("settings") {
        (json!("watermark"), cfg)
    } else {
        (data["tool"].clone(), &data["config"])
    };
    if !(data["version"].as_f64() == Some(1.0) || data["version"] == true)
        || !matches!(tool.as_str(), Some("watermark" | "compressor"))
        || !config.is_object()
    {
        return Err("模板格式无效。".into());
    }
    validation::template(root, &tool, config)?;
    Ok(json!({"tool":tool,"config":config}))
}
