//! Original archive preferences and cooperative pause; never an alternate submission ledger.
use super::dedicated_workbench_batch::{err, text, transaction, truth};
use aixkom_dedicated_session::session::{Result, valid_id};
use aixkom_store::{BatchTable, BatchWrite, ReadSnapshot, Store};
use chrono::DateTime;
use serde_json::{Value, json};

pub(super) fn validate(read: &ReadSnapshot<'_>, batch: &str, owner: &str) -> Result<Value> {
    if !valid_id(owner) {
        return Err(err("请提供存档批次所属的完整投放户 ID。"));
    }
    if batch.is_empty() {
        return Err(err("请选择确切的本机批次。"));
    }
    let meta = read
        .batch_row(BatchTable::Batch, &[json!(batch)])
        .map_err(err)?;
    match meta {
        Some(meta) if meta["account"] == owner => Ok(Value::Object(meta)),
        _ => Err(err("本批次与指定投放户不同，未更改任何批次。")),
    }
}
pub(super) fn read(read: &ReadSnapshot<'_>, batch: &str, owner: &str) -> Result<Value> {
    let value = read
        .preference(Some(&format!("workbench_archive:{owner}")), Some(batch))
        .map_err(err)?;
    let Some(value) = value else {
        return Ok(json!({}));
    };
    serde_json::from_str::<Value>(&value)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| err("本批存档记录无法读取，请保留现有文件并核对。"))
}
pub(super) fn write(tx: &BatchWrite<'_>, batch: &str, owner: &str, value: &Value) -> Result<()> {
    validate(&tx.read(), batch, owner)?;
    tx.replace_preference(
        Some(&format!("workbench_archive:{owner}")),
        Some(batch),
        &aixkom_qianchuan_library::dumps(value),
    )
    .map_err(err)?;
    Ok(())
}
pub(super) fn process(pid: &Value) -> (bool, Option<u64>) {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, FILETIME, GetLastError},
        System::Threading::{
            GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
        },
    };
    let Some(pid) = pid.as_u64().filter(|n| *n > 0) else {
        return (false, None);
    };
    // The original DWORD parameter has the same low-32-bit conversion.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | 0x100000, 0, pid as u32);
        if handle.is_null() {
            return (GetLastError() != 87, None);
        }
        let result = if WaitForSingleObject(handle, 0) == 0 {
            (false, None)
        } else {
            let mut stamps: [FILETIME; 4] = std::mem::zeroed();
            let [first, exit, kernel, user] = &mut stamps;
            let stamp = (GetProcessTimes(handle, first, exit, kernel, user) != 0)
                .then(|| (u64::from(first.dwHighDateTime) << 32) | u64::from(first.dwLowDateTime));
            (true, stamp)
        };
        CloseHandle(handle);
        result
    }
}
pub(super) fn running(value: &Value) -> bool {
    if !truth(&value["run_token"]) {
        return false;
    }
    let (alive, stamp) = process(&value["run_pid"]);
    alive
        && (stamp.is_none() || value["run_stamp"].is_null() || stamp == value["run_stamp"].as_u64())
}
pub(super) fn stopped(read_view: &ReadSnapshot<'_>, batch: &str, owner: &str) -> Result<bool> {
    let value = read(read_view, batch, owner)?;
    Ok(value["archived"] == true || value["pause_requested"] == true)
}
pub(super) fn public(value: &Value, meta: &Value, total: usize, activity: &Value) -> Result<Value> {
    let mut activity = activity.clone();
    if !truth(&activity) && running(value) {
        activity = json!({"phase":"running_elsewhere","product_id":"","item_id":"","position":0,"total":total,
            "started_at":value["run_started"],"updated_at":value["updated_at"]});
    }
    let archived = value["archived"] == true;
    let pausing = archived
        && truth(&activity)
        && (value["pause_requested"] == true || truth(&value["run_token"]));
    let created = meta["created"]
        .as_f64()
        .ok_or_else(|| err("批次创建时间无法读取。"))?;
    let seconds = (created + 8.0 * 3600.0).floor() as i64;
    let date = DateTime::from_timestamp(seconds, 0)
        .ok_or_else(|| err("批次创建时间超出范围。"))?
        .format("%Y-%m-%d %H:%M")
        .to_string();
    Ok(
        json!({"title":if truth(&value["title"]) {value["title"].clone()} else {json!(format!("{date} · {total} 条计划"))},
        "created_at":created,"updated_at":value.get("updated_at").unwrap_or(&meta["created"]),
        "archived":archived,"pause_requested":pausing,"paused":archived && !truth(&activity),
        "archived_at":value["archived_at"],"archive_message":if pausing {"正在暂停并存档：当前已发出的提交和回执核对结束后停止。"}else if archived {"已暂停并存档；商品、抖音号、设置和已提交回执均已保留。"}else{""},
        "activity":activity,"stop_reason":if archived {"merchant_pause"}else{""}}),
    )
}
fn clear_run(value: &mut Value) {
    for key in ["run_token", "run_pid", "run_stamp", "run_started"] {
        value.as_object_mut().unwrap().remove(key);
    }
}
pub(super) fn change(
    store: &Store,
    batch: &str,
    owner: &str,
    action: &str,
    label: Option<&Value>,
    activity: &Value,
    clock: &dyn Fn() -> f64,
) -> Result<()> {
    transaction(store, |tx| {
        validate(&tx.read(), batch, owner)?;
        let mut value = read(&tx.read(), batch, owner)?;
        let active = truth(activity) || running(&value);
        match action {
            "archive" => {
                value["archived"] = json!(true);
                value["pause_requested"] = json!(active);
                value["archived_at"] = json!(clock());
                value["stop_reason"] = json!("merchant_pause");
                if let Some(label) = label.filter(|v| !v.is_null()) {
                    value["title"] = qianchuan_domain::title(label).map_err(err)?;
                }
            }
            "restore" => {
                if active {
                    return Err(err("本批仍在结束当前提交或回执，请等暂停完成后再恢复。"));
                }
                value["archived"] = json!(false);
                value["pause_requested"] = json!(false);
                value["restored_at"] = json!(clock());
                value["stop_reason"] = json!("");
                clear_run(&mut value);
            }
            "rename" => {
                value["title"] =
                    qianchuan_domain::title(label.unwrap_or(&Value::Null)).map_err(err)?;
            }
            _ => return Err(err("无法识别存档操作。")),
        }
        value["updated_at"] = json!(clock());
        write(tx, batch, owner, &value)
    })
}
pub(super) fn run<T>(
    store: &Store,
    batch: &str,
    owner: &str,
    token: &str,
    clock: &dyn Fn() -> f64,
    action: impl FnOnce() -> Result<T>,
) -> Result<T> {
    transaction(store, |tx| {
        validate(&tx.read(), batch, owner)?;
        let mut value = read(&tx.read(), batch, owner)?;
        if truth(&value["archived"]) || truth(&value["pause_requested"]) {
            return Err(err("本批已存档，请先恢复，再确认本次要发布的范围。"));
        }
        if running(&value) {
            return Err(err("本批仍在处理中，请等待当前进度完成。"));
        }
        let pid = std::process::id();
        value["run_token"] = json!(token);
        value["run_pid"] = json!(pid);
        value["run_stamp"] = json!(process(&json!(pid)).1);
        value["run_started"] = json!(clock());
        value["updated_at"] = json!(clock());
        write(tx, batch, owner, &value)
    })?;
    let result = action();
    transaction(store, |tx| {
        let mut value = read(&tx.read(), batch, owner)?;
        if text(&value["run_token"]) == token {
            clear_run(&mut value);
            value["pause_requested"] = json!(false);
            value["updated_at"] = json!(clock());
            write(tx, batch, owner, &value)?;
        }
        Ok(())
    })?;
    result
}
