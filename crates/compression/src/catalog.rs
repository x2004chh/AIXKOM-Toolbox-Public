use crate::{DEFAULT_RULES, Error};
use aixkom_compression_core::Catalog;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Write},
    path::Path,
};
use tempfile::NamedTempFile;

pub fn read(path: &Path) -> Result<Value, Error> {
    let text = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => DEFAULT_RULES.into(),
        Err(e) => return Err(e.into()),
    };
    let data = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
    validate(&data)?;
    Ok(data)
}

fn validate(data: &Value) -> Result<(), Error> {
    let platforms = data
        .get("platforms")
        .and_then(Value::as_array)
        .ok_or("平台规则格式无效：根必须为包含 platforms 数组的对象。")?;
    for platform in platforms {
        let rules = platform
            .get("rules")
            .and_then(Value::as_array)
            .ok_or("平台规则格式无效：平台必须为包含 rules 数组的对象。")?;
        if !rules.iter().all(Value::is_object) {
            return Err("平台规则格式无效：规则必须为对象。".into());
        }
    }
    Catalog::deserialize(data).map_err(|e| format!("平台规则格式无效：{e}。"))?;
    Ok(())
}
fn key(code: &Value, r: &Value) -> String {
    format!(
        "{}|{}|{}",
        code.as_str().unwrap_or_default(),
        r["image_type"].as_str().unwrap_or_default(),
        r["folder_name"].as_str().unwrap_or_default()
    )
}
pub fn listing(data: &Value) -> Result<Vec<Value>, Error> {
    validate(data)?;
    let mut rules = Vec::new();
    for p in data["platforms"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["enabled"] != false)
    {
        for r in p["rules"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| r["enabled"] != false)
        {
            rules.push(json!({"key":key(&p["code"],r),"platform":p["name"],"platform_code":p["code"],"name":r["image_type"],"width":r["width"],"height":r["height"],"max_kb":r["max_file_kb"],"notes":r["notes"].as_str().unwrap_or("")}));
        }
    }
    Ok(rules)
}
fn save(path: &Path, data: &Value) -> Result<(), Error> {
    let dir = path.parent().ok_or("规则路径无效。")?;
    let mut file = NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut file, data)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}
pub fn update(path: &Path, id: &str, width: i64, height: i64, cap: i64) -> Result<Value, Error> {
    if !(16..=16000).contains(&width)
        || !(16..=16000).contains(&height)
        || !(1..=102400).contains(&cap)
    {
        return Err("尺寸范围 16–16000 像素，体积范围 1–102400 KB。".into());
    }
    let original = read(path)?;
    let mut data = original.clone();
    let mut found = false;
    for p in data
        .get_mut("platforms")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        let code = p["code"].clone();
        for r in p
            .get_mut("rules")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if key(&code, r) == id
                && let Some(rule) = r.as_object_mut()
            {
                rule.insert("width".into(), json!(width));
                rule.insert("height".into(), json!(height));
                rule.insert("max_file_kb".into(), json!(cap));
                rule.insert("ratio".into(), json!(format!("{width}:{height}")));
                found = true;
            }
        }
    }
    if !found {
        return Err("规则不存在。".into());
    }
    let rules = listing(&data)?;
    save(&path.with_extension("backup.json"), &original)?;
    save(path, &data)?;
    Ok(json!({"rules":rules}))
}
