//! Per-workspace view preferences. No access to business commands or files named by the caller.
use crate::handlers::settings;
use serde_json::{Value, json};
use std::{path::Path, sync::Mutex};
use tauri::{Manager, WebviewWindow};
static LOCK: Mutex<()> = Mutex::new(());

pub(crate) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn update(root: &Path, req: Value) -> Result<Value, String> {
    let _lock = LOCK.lock().map_err(|_| "记录设置繁忙")?;
    let file = root.join("record-views.json");
    let mut data = if file.try_exists().map_err(|_| "无法读取记录设置")? {
        settings::read(&file, Value::Null)
    } else {
        json!({"auto":true,"publish":true,"days":30,"failed":false,"removed":{},"archive":{}})
    };
    if !data["removed"].is_object() || !data["archive"].is_object() {
        return Err("记录设置损坏，已保留原文件".into());
    }
    match req["action"].as_str().unwrap_or_default() {
        "read" => {
            data["historyIssue"]=json!(crate::handlers::export::history_issue(root));
            return Ok(data)
        },
        "set" => {
            let key = req["key"].as_str().ok_or("缺少设置")?;
            let v = &req["value"];
            if !match key {
                "auto" | "publish" | "failed" => v.is_boolean(),
                "days" => matches!(v.as_u64(), Some(7 | 30 | 90 | 0)),
                _ => false,
            } {
                return Err("记录设置无效".into());
            }
            data[key] = v.clone();
        }
        op @ ("remove" | "restore" | "archive" | "unarchive") => {
            let keys = req["keys"]
                .as_array()
                .filter(|v| !v.is_empty() && v.len() <= 50000)
                .ok_or("请选择记录")?;
            let map = data[if matches!(op, "remove" | "restore") {
                "removed"
            } else {
                "archive"
            }]
            .as_object_mut()
            .unwrap();
            let stamp = json!(now());
            for key in keys {
                let id = key
                    .as_str()
                    .filter(|s| {
                        s.len() < 512
                            && ["img:", "pub:", "qc:", "media:", "cut:"]
                                .iter()
                                .any(|p| s.starts_with(p))
                    })
                    .ok_or("记录类型无效")?;
                if matches!(op, "remove" | "archive") {
                    map.insert(id.into(), stamp.clone());
                } else {
                    map.remove(id);
                }
            }
        }
        _ => return Err("记录操作无效".into()),
    }
    if matches!(req["action"].as_str(),Some("remove"|"archive")) &&
        (data["archive"].as_object().unwrap().len()+data["removed"].as_object().unwrap().len()>50000 ||
        serde_json::to_vec_pretty(&data).map_or(true,|x|x.len()>8*1024*1024)) {
        return Err("累计移除和归档标记已达上限，请先恢复部分记录，原记录未改动".into())
    }
    settings::write(&file, &data).map_err(|_| "未能保存记录设置")?;
    data["historyIssue"]=json!(crate::handlers::export::history_issue(root));
    Ok(data)
}

#[tauri::command]
pub(crate) async fn record_center(window: WebviewWindow, request: Value) -> Result<Value, String> {
    if window.label() != "main" {
        return Err("仅工作台可用".into());
    }
    let root = window.state::<crate::ShellState>().info.data_root.clone();
    tauri::async_runtime::spawn_blocking(move || match request["action"].as_str() {
        Some("olderImages") => crate::handlers::export::older_images(&root,request["page"].as_u64().unwrap_or(0)),
        Some("inspect") => crate::douyin_publish::player::cache_info(&root, false),
        Some("clearPreview") if request["confirmed"] == true => {
            crate::douyin_publish::player::cache_info(&root, true)
        }
        _ => update(&root, request),
    })
    .await
    .map_err(|_| "记录服务暂时无法使用")?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reversible_isolated_validated() {
        let d = tempfile::tempdir().unwrap();
        let call = |r| update(d.path(), r);
        assert_eq!(call(json!({"action":"read"})).unwrap()["days"], 30);
        call(json!({"action":"remove","keys":["pub:1","qc:2","img:3"]})).unwrap();
        assert!(call(json!({"action":"restore","keys":["pub:1","../unknown"]})).is_err());
        assert!(call(json!({"action":"set","key":"days","value":-1})).is_err());
        assert!(call(json!({"action":"read"})).unwrap()["removed"]["pub:1"].is_number());
        assert_eq!(
            call(json!({"action":"restore","keys":["pub:1"]})).unwrap()["removed"]
                .as_object()
                .unwrap()
                .len(),
            2
        );
        let p = d.path().join("record-views.json");
        std::fs::write(&p, "invalid").unwrap();
        assert!(call(json!({"action":"remove","keys":["img:2"]})).is_err());
        assert_eq!(std::fs::read_to_string(p).unwrap(), "invalid");
    }
}
