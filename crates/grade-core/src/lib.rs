#![forbid(unsafe_code)]

use serde_json::{Map, Value, json};

pub const BANDS: [&str; 8] = [
    "red", "orange", "yellow", "green", "aqua", "blue", "purple", "magenta",
];

pub fn band_at(r: u8, g: u8, b: u8, alpha: u8) -> Result<&'static str, &'static str> {
    if alpha == 0 {
        return Err("这里是透明区域，请点商品上有颜色的位置。");
    }
    let [r, g, b] = [r, g, b].map(f64::from);
    let high = r.max(g).max(b);
    let chroma = high - r.min(g).min(b);
    if chroma < 8.0 || chroma < high * 0.06 {
        return Err("这里接近黑、白或灰，可用分段曲线调整明暗。");
    }
    let sector = if high == r {
        (g - b) / chroma
    } else if high == g {
        (b - r) / chroma + 2.0
    } else {
        (r - g) / chroma + 4.0
    };
    let hue = (sector * 60.0 + 360.0) % 360.0;
    let limits = [17.0, 41.0, 80.0, 164.0, 197.0, 248.0, 290.0, 341.0];
    Ok(BANDS[limits.iter().position(|limit| hue < *limit).unwrap_or(0)])
}

pub fn bounds(name: &str) -> Option<(f64, f64, f64)> {
    match name {
        "light.exposure" => Some((-5.0, 5.0, 0.0)),
        "wb.temp" => Some((2000.0, 50000.0, 6500.0)),
        "wb.tint" => Some((-150.0, 150.0, 0.0)),
        "light.contrast" | "light.highlights" | "light.shadows" | "light.whites"
        | "light.blacks" | "color.vibrance" | "color.saturation" | "effects.texture"
        | "effects.clarity" | "effects.dehaze" | "curve.shadows" | "curve.darks"
        | "curve.lights" | "curve.highlights" => Some((-100.0, 100.0, 0.0)),
        _ => {
            let (band, channel) = name.strip_prefix("mixer.")?.split_once('.')?;
            (BANDS.contains(&band) && matches!(channel, "hue" | "sat" | "lum"))
                .then_some((-100.0, 100.0, 0.0))
        }
    }
}

pub fn number(key: &str, value: &Value, low: f64, high: f64) -> Result<Value, String> {
    let n = value
        .as_f64()
        .filter(|n| (low..=high).contains(n))
        .ok_or_else(|| format!("参数 {key} 需要在 {low} 至 {high} 之间。"))?;
    if value.is_f64() {
        // Decimal formatting rounds the exact binary value to the requested precision.
        return format!("{n:.6}")
            .parse::<f64>()
            .map(|n| json!(n))
            .map_err(|e| e.to_string());
    }
    Ok(value.clone())
}

fn local(kind: &str, value: &Value) -> Result<Value, String> {
    let entries = value
        .as_array()
        .filter(|v| v.len() <= 128)
        .ok_or("局部调整列表无效，单张图片每类最多 128 项。")?;
    let mut result = Vec::new();
    for entry in entries {
        let obj = entry.as_object().ok_or("局部调整参数无效。")?;
        let mut row = Map::new();
        for key in ["x", "y"] {
            row.insert(key.into(), number(key, &entry[key], 0.0, 1.0)?);
        }
        let defaults: &[(&str, f64, f64, f64)] = if kind == "masks" {
            &[
                ("rx", 0.2, 0.01, 1.0),
                ("ry", 0.2, 0.01, 1.0),
                ("feather", 0.3, 0.0, 1.0),
                ("exposure", 0.75, -4.0, 4.0),
            ]
        } else {
            &[("size", 0.03, 0.001, 0.3)]
        };
        for &(key, default, min, max) in defaults {
            row.insert(
                key.into(),
                number(key, obj.get(key).unwrap_or(&json!(default)), min, max)?,
            );
        }
        if kind == "spots" {
            let mode = obj.get("mode").unwrap_or(&Value::Null);
            let mode = if obj.contains_key("mode") {
                mode.as_str()
            } else {
                Some("heal")
            };
            let mode = mode
                .filter(|s| matches!(*s, "heal" | "clone" | "fill" | "remove"))
                .ok_or("修复模式无效。")?;
            row.insert("mode".into(), json!(mode));
            if obj.contains_key("sx") || obj.contains_key("sy") {
                for key in ["sx", "sy"] {
                    row.insert(key.into(), number(key, &entry[key], 0.0, 1.0)?);
                }
            }
        }
        if obj.keys().any(|key| !row.contains_key(key)) {
            return Err("局部调整包含未知参数。".into());
        }
        result.push(Value::Object(row));
    }
    Ok(Value::Array(result))
}

pub fn normalize(settings: &Value) -> Result<Value, String> {
    let mut result = Map::new();
    for (key, value) in settings.as_object().ok_or("调色参数需要是一个对象。")? {
        if matches!(key.as_str(), "spots" | "masks") {
            let entries = local(key, value)?;
            if entries.as_array().is_some_and(|v| !v.is_empty()) {
                result.insert(key.clone(), entries);
            }
        } else {
            let (min, max, default) = bounds(key).ok_or_else(|| format!("未知调色参数：{key}"))?;
            let n = number(key, value, min, max)?;
            if n.as_f64() != Some(default) {
                result.insert(key.clone(), n);
            }
        }
    }
    Ok(Value::Object(result))
}

pub fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

pub fn reply(line: &str, id: u64) -> Result<Option<Value>, String> {
    let value: Map<String, Value> =
        serde_json::from_str(line).map_err(|_| "调色引擎已退出，请重试。")?;
    if value.get("id").and_then(Value::as_u64) != Some(id) {
        return Ok(None);
    }
    if let Some(err) = value.get("error") {
        return Err(format!(
            "调色引擎出错：{}",
            err["message"].as_str().unwrap_or("未知错误")
        ));
    }
    value
        .get("result")
        .cloned()
        .map(Some)
        .ok_or_else(|| "调色引擎响应无效。".into())
}

pub fn current(generation: u64, latest: u64) -> bool {
    generation == latest
}
