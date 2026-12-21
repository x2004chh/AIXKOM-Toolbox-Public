use crate::{Provenance, Report, Result, filter::*};
use aixkom_store::LegacyRecord;
use serde_json::{Map, Value, json};
use std::path::Path;

pub const FILES: &[&str] = &[
    "preferences.json",
    "watermark_presets.json",
    "watermarks.json",
    "import_folders.json",
    "session.json",
    "history.json",
    "last_job.json",
    "platform_rules.json",
];

pub fn read(
    raw: &[u8],
    name: &str,
    template: bool,
    root: &Path,
    rows: &mut Vec<LegacyRecord>,
    report: &mut Report,
) -> Result<()> {
    let value: Value =
        match serde_json::from_slice(raw.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(raw)) {
            Ok(value) => value,
            Err(_) => {
                report.skip("invalid_json");
                return Ok(());
            }
        };
    let mut source = Provenance {
        root,
        file: name,
        table: name,
        version: "python-1.11.0",
    };
    if template {
        source.table = "template";
        if value.get("version").and_then(Value::as_u64) != Some(1) {
            report.skip("unknown_versions");
            return Ok(());
        }
        let fields = match value.get("tool").and_then(Value::as_str) {
            Some("watermark") => WM_TEMPLATE,
            Some("compressor") => COMP_TEMPLATE,
            _ => {
                report.skip("unknown_versions");
                return Ok(());
            }
        };
        if let Some(filtered) = object(&value, fields, report)
            && filtered.get("config").is_some_and(Value::is_object)
        {
            rows.push(source.record("document".into(), filtered.into(), report));
        }
        return Ok(());
    }
    if name != "platform_rules.json"
        && (value.get("version").is_some() || value.get("schema_version").is_some())
    {
        report.skip("unknown_versions");
        return Ok(());
    }
    match name {
        "preferences.json" => singleton(&source, &value, PREFERENCES, rows, report),
        "platform_rules.json" => {
            if value.get("version").and_then(Value::as_str) == Some("1.0.0") {
                singleton(&source, &value, RULES, rows, report);
            } else {
                report.skip("unknown_versions");
            }
        }
        "watermark_presets.json" => list_records(&source, &value, PRESET, rows, report),
        "watermarks.json" => list_records(&source, &value, WATERMARK_ASSET, rows, report),
        "history.json" => list_records(&source, &value, HISTORY, rows, report),
        "import_folders.json" => {
            if let Some(folders) = value.as_object() {
                for (key, value) in folders {
                    if blocked_key(key, report) {
                        continue;
                    }
                    if !crate::old_windows_path(key) {
                        report.skip("invalid_keys");
                        continue;
                    }
                    if let Some(folder) = object(value, IMPORT_FOLDER, report) {
                        rows.push(source.record(key.clone(), folder.into(), report));
                    }
                }
            } else {
                report.skip("invalid_records");
            }
        }
        "session.json" => session(source, &value, rows, report),
        "last_job.json" => {
            if let Some(mut job) = object(&value, LAST_JOB, report) {
                if job.get("running") == Some(&Value::Bool(true)) {
                    job.insert("running".into(), json!(false));
                    job.insert("interrupted".into(), json!(true));
                    job.insert("cancelled".into(), json!(true));
                }
                record_id(&source, job, rows, report);
            }
        }
        _ => unreachable!("static document allowlist"),
    }
    Ok(())
}

fn singleton(
    source: &Provenance<'_>,
    value: &Value,
    fields: &[Field],
    rows: &mut Vec<LegacyRecord>,
    report: &mut Report,
) {
    if let Some(data) = object(value, fields, report) {
        rows.push(source.record("document".into(), data.into(), report));
    }
}

fn record_id(
    source: &Provenance<'_>,
    data: Map<String, Value>,
    rows: &mut Vec<LegacyRecord>,
    report: &mut Report,
) {
    if let Some(id) = data
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| safe_id(s))
    {
        rows.push(source.record(id.into(), data.into(), report));
    } else {
        report.skip("invalid_keys");
    }
}

fn list_records(
    source: &Provenance<'_>,
    value: &Value,
    fields: &[Field],
    rows: &mut Vec<LegacyRecord>,
    report: &mut Report,
) {
    let Some(list) = value.as_array() else {
        report.skip("invalid_records");
        return;
    };
    for value in list {
        if let Some(data) = object(value, fields, report) {
            record_id(source, data, rows, report);
        }
    }
}

fn session(
    mut source: Provenance<'_>,
    value: &Value,
    rows: &mut Vec<LegacyRecord>,
    report: &mut Report,
) {
    let version = value.get("session").and_then(|v| v.get("schema_version"));
    source.version = match version {
        None => "python-1.11.0/session-0",
        Some(value) => match value.as_u64().or_else(|| value.as_str()?.parse().ok()) {
            Some(0) => "python-1.11.0/session-0",
            Some(1) => "python-1.11.0/session-1",
            Some(2) => "python-1.11.0/session-2",
            _ => {
                report.skip("unknown_versions");
                return;
            }
        },
    };
    if let Some(mut session) = object(value, SESSION_FILE, report) {
        if let Some(settings) = session
            .entry("session")
            .or_insert(json!({}))
            .as_object_mut()
        {
            if settings.get("tool").and_then(Value::as_str) == Some("photo-editor") {
                settings.insert("tool".into(), json!("home"));
            }
            if !source.version.ends_with("-2") {
                if let Some(wm) = settings
                    .entry("watermark")
                    .or_insert(json!({}))
                    .as_object_mut()
                {
                    let format = wm
                        .get("output_format")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if format.is_empty()
                        || (format == "保持原格式"
                            && wm
                                .get("jpeg_quality")
                                .is_none_or(|q| q.as_i64() == Some(95)))
                    {
                        wm.insert("output_format".into(), json!("无损 PNG（原尺寸）"));
                    }
                    wm.entry("height_percent").or_insert(Value::Null);
                }
                if let Some(comp) = settings
                    .entry("compressor")
                    .or_insert(json!({}))
                    .as_object_mut()
                {
                    comp.entry("watermark_mode").or_insert(json!("with"));
                    comp.entry("compression_target").or_insert(json!("rules"));
                    comp.entry("target_percent").or_insert(json!(50));
                }
                settings.insert("schema_version".into(), json!(2));
            }
        }
        if let Some(Value::Array(items)) = session.remove("items") {
            for item in items {
                if let Value::Object(mut item) = item {
                    item.entry("category").or_insert(json!(""));
                    record_id(
                        &Provenance {
                            table: "session_items",
                            ..source
                        },
                        item,
                        rows,
                        report,
                    );
                }
            }
        }
        rows.push(source.record("document".into(), session.into(), report));
    }
}
