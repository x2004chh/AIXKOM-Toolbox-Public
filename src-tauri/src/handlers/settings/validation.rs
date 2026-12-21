use super::{Result, read, session, truthy};
use aixkom_watermark_core::{Asset, Selection, Settings, resolve_selection};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
pub(super) fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.trim().parse().ok())
        .or_else(|| v.as_bool().map(|b| u8::from(b) as f64))
}
fn integer(v: &Value) -> Result<i64> {
    if let Some(s) = v.as_str() {
        return s
            .trim()
            .parse()
            .map_err(|_| format!("invalid literal for int() with base 10: '{s}'"));
    }
    number(v).map(|v| v as i64).ok_or_else(|| {
        format!(
            "int() argument must be a string, a bytes-like object or a real number, not '{}'",
            super::python_type(v)
        )
    })
}
fn float(v: &Value) -> Result<f64> {
    number(v).ok_or_else(|| match v.as_str() {
        Some(s) => format!("could not convert string to float: '{s}'"),
        None => format!(
            "float() argument must be a string or a real number, not '{}'",
            super::python_type(v)
        ),
    })
}
fn settings(v: &Value) -> Result<Settings> {
    let mut v = v.clone();
    let obj = v.as_object_mut().ok_or("水印参数必须是对象。")?;
    for key in ["opacity", "margin", "angle", "jpeg_quality"] {
        if let Some(n) = obj.get_mut(key) {
            *n = json!(i32::try_from(integer(n)?).map_err(|_| format!("{key} 超出允许范围。"))?);
        }
    }
    for key in ["width_percent", "height_percent", "x_percent", "y_percent"] {
        if let Some(n) = obj.get_mut(key) {
            if key == "height_percent" && n.is_null() {
                continue;
            }
            let f = float(n)?;
            if !f.is_finite() {
                return Err(if matches!(key, "width_percent" | "height_percent") {
                    "水印宽高占比必须在 0.1–100% 之间。"
                } else {
                    "水印坐标必须在 0–100% 之间。"
                }
                .into());
            }
            *n = json!(f);
        }
    }
    for key in ["tiled", "remove_white", "trim"] {
        if let Some(b) = obj.get_mut(key) {
            *b = json!(truthy(b))
        }
    }
    serde_json::from_value(v).map_err(|e| e.to_string())
}
fn assets(root: &Path) -> Vec<Asset> {
    let mut assets = vec![Asset {
        id: "builtin".into(),
        name: "AIXKOM".into(),
        path: "__builtin__".into(),
    }];
    if let Some(rows) = read(&root.join("watermarks.json"), json!([])).as_array() {
        assets.extend(rows.iter().filter_map(|r| {
            let id = r["id"].as_str()?;
            (id != "builtin").then_some(Asset {
                id: id.into(),
                name: r["name"].as_str()?.into(),
                path: root
                    .join("watermarks")
                    .join(Path::new(r["file"].as_str()?).file_name()?),
            })
        }));
    }
    assets
}
fn prepare(mut s: Settings) -> Result<()> {
    s.validate().map_err(|e| e.to_string())?;
    let font = if s.kind == "文字水印" {
        crate::handlers::watermark::system_fonts_dir().and_then(|dir| {
            [
                "msyh.ttc",
                "msyh.ttf",
                "simhei.ttf",
                "simsun.ttc",
                "arial.ttf",
            ]
            .iter()
            .find_map(|f| fs::read(dir.join(f)).ok())
        })
    } else {
        None
    };
    let mut builtin;
    if s.kind == "图片水印"
        && (s.image_path.as_os_str().is_empty() || s.image_path == Path::new("__builtin__"))
    {
        builtin = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
        builtin
            .write_all(include_bytes!("../../../../source/assets/默认水印.png"))
            .map_err(|e| e.to_string())?;
        s.image_path = builtin.path().into();
    } else if s.kind == "图片水印" {
        check_path(&s.image_path)?;
    }
    aixkom_watermark::prepare_watermark(&s, font.as_deref())
        .map(|_| ())
        .map_err(|e| e.to_string())
}
// The shell guard validates directories. Validate the selected file's parent and
// reject redirected files before reading a supplied image or processing template.
pub(super) fn check_path(path: &Path) -> Result<()> {
    let known = crate::data_root::known_local_app_data().map_err(|e| e.to_string())?;
    let local = std::env::var_os("LOCALAPPDATA").map_or_else(|| known.clone(), PathBuf::from);
    let guard = crate::data_root::DataRootGuard::new(&local, &known).map_err(|e| e.to_string())?;
    let path = std::path::absolute(path).map_err(|e| e.to_string())?;
    guard.resolve(path.parent()).map_err(|e| e.to_string())?;
    if fs::symlink_metadata(&path).is_ok_and(|m| m.is_symlink()) {
        return Err("所选文件路径已变化。".into());
    }
    Ok(())
}
fn resolve(root: &Path, v: &Value) -> Result<Settings> {
    let mut s = settings(v)?;
    if v.get("image_path").is_some_and(|path| path == "")
        && !truthy(&v["watermark_id"])
        && s.kind != "文字水印"
    {
        return Err("水印图片不存在，请重新选择水印素材。".into());
    }
    if s.kind != "文字水印" && !truthy(&v["_asset_snapshot"]) && truthy(&v["watermark_id"]) {
        s.image_path = assets(root)
            .into_iter()
            .find(|a| v["watermark_id"] == a.id)
            .ok_or("选中的水印素材不存在，请重新选择。")?
            .path;
    }
    Ok(s)
}
pub(crate) fn single(root: &Path, v: &Value) -> Result<()> {
    prepare(resolve(root, v)?)
}
pub(super) fn template(root: &Path, tool: &Value, v: &Value) -> Result<()> {
    if tool == "compressor" {
        return compressor(root, v);
    }
    let assets = assets(root);
    let marks = if let Some(configs) = v.get("watermark_configs") {
        let rows = configs.as_array().ok_or("多水印参数必须是列表。")?;
        let pairs = rows
            .iter()
            .map(|row| {
                Ok((
                    row["watermark_id"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .ok_or("每套水印参数都必须选择素材库中的水印。")?
                        .to_string(),
                    settings(row)?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        resolve_selection(Selection::Independent(&pairs), &assets)
    } else if let Some(ids) = v.get("watermark_ids") {
        let ids: Vec<String> =
            serde_json::from_value(ids.clone()).map_err(|_| "水印选择必须是素材 ID 列表。")?;
        if ids.iter().any(String::is_empty) {
            return Err("水印选择必须是素材 ID 列表。".into());
        }
        resolve_selection(
            Selection::Shared {
                ids: &ids,
                settings: &settings(v)?,
            },
            &assets,
        )
    } else {
        return single(root, v);
    }
    .map_err(|e| e.to_string())?;
    for mark in marks {
        prepare(mark.settings)?
    }
    Ok(())
}
fn compressor(root: &Path, c: &Value) -> Result<()> {
    let supplied = &c["watermark"];
    let mut wm = session(root)["watermark"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    if truthy(&supplied["_asset_snapshot"]) {
        wm.clear()
    }
    if let Some(fields) = supplied.as_object() {
        wm.extend(fields.clone())
    }
    let wm = Value::Object(wm);
    if wm["kind"] != "文字水印"
        && !truthy(&wm["_asset_snapshot"])
        && truthy(&wm["watermark_id"])
        && !assets(root).iter().any(|a| wm["watermark_id"] == a.id)
    {
        return Err("选中的水印素材不存在，请重新选择。".into());
    }
    let mode = c.get("output_mode").map_or(Some("platform"), Value::as_str);
    if !matches!(mode, Some("platform" | "compression" | "both")) {
        return Err("输出模式无效。".into());
    }
    let keys = &c["rule_keys"];
    if mode != Some("compression") && !truthy(keys) {
        return Err("请至少选择一种输出规格。".into());
    }
    if truthy(keys) {
        let path = root.join("platform_rules.json");
        check_path(&path)?;
        let catalog = aixkom_compression::catalog::read(&path).unwrap_or(Value::Null);
        let rules = aixkom_compression::catalog::listing(&catalog).unwrap_or_default();
        if !keys
            .as_array()
            .is_some_and(|keys| keys.iter().all(|k| rules.iter().any(|r| r["key"] == *k)))
        {
            return Err("规格已不存在，请重新选择。".into());
        }
    }
    let mode = c.get("watermark_mode").map_or(Some("with"), Value::as_str);
    if !matches!(mode, Some("with" | "without" | "both")) {
        return Err("请选择有水印、无水印或两种版本。".into());
    }
    if !matches!(
        c.get("compression_target")
            .map_or(Some("rules"), Value::as_str),
        Some("rules" | "percent" | "kb")
    ) {
        return Err("压缩体积方式无效。".into());
    }
    if !(1.0..=100.0).contains(
        &c.get("target_percent")
            .map(float)
            .transpose()?
            .unwrap_or(50.0),
    ) {
        return Err("目标体积百分比必须在 1–100% 之间。".into());
    }
    for key in ["width", "height"] {
        if truthy(&c[key]) && !(0..=16000).contains(&integer(&c[key])?) {
            return Err("尺寸必须在 0 至 16000 像素之间。".into());
        }
    }
    if truthy(&c["target_kb"]) && !(1.0..=102400.0).contains(&float(&c["target_kb"])?) {
        return Err("目标文件体积必须在 1 至 102400 KB 之间。".into());
    }
    if mode != Some("without") {
        single(root, &wm)?
    }
    Ok(())
}
