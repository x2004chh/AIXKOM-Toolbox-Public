#![forbid(unsafe_code)]
use qc_types::*;
use serde_json::{Value, json};
pub fn scope(owner: &Value) -> RuleResult {
    match owner.as_str() {
        Some("") => Ok(json!("lookup:unassigned")),
        Some(s) if valid_id(s, 1) => Ok(json!(format!("lookup:{s}"))),
        _ => invalid("请确认抖音号列表所属的投放户。"),
    }
}
pub fn archive_owner(owner: &Value) -> RuleResult {
    if owner.as_str().is_some_and(|s| valid_id(s, 6)) {
        Ok(owner.clone())
    } else {
        invalid("请提供存档批次所属的完整投放户 ID。")
    }
}
pub fn title(value: &Value) -> RuleResult {
    let raw = value.as_str().unwrap_or_default();
    let s = trim(raw);
    if s.is_empty() || s.chars().count() > 100 || raw.chars().any(|c| c < ' ') {
        return invalid("存档名称请填写 1 至 100 字的单行文字。");
    }
    Ok(json!(s))
}
pub fn scope_key(handles: &[String]) -> String {
    let mut sorted = handles.to_vec();
    sorted.sort();
    serde_json::to_string(&sorted).expect("string vector serializes")
}
