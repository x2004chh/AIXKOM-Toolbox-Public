#![forbid(unsafe_code)]
type RuleResult = Result<serde_json::Value, String>;
fn invalid(message: &str) -> RuleResult {
    Err(format!("ValueError: {message}"))
}
use serde_json::{Value, json};
use std::collections::BTreeSet;
pub fn validate_independent(selected: &[String], requested: &Value) -> RuleResult {
    let error = "单独建计划的抖音号须来自本次已选账号，且不能重复。";
    let Some(rows) = requested.as_array() else {
        return invalid(error);
    };
    let mut picks = BTreeSet::new();
    for row in rows {
        let Some(handle) = row.as_str() else {
            return invalid(error);
        };
        if !selected.iter().any(|s| s == handle) || !picks.insert(handle) {
            return invalid(error);
        }
    }
    Ok(json!(
        selected
            .iter()
            .filter(|s| picks.contains(s.as_str()))
            .collect::<Vec<_>>()
    ))
}
pub fn plan_groups(selected: &[String], independent: &[String]) -> Value {
    let shared: Vec<_> = selected
        .iter()
        .filter(|s| !independent.contains(s))
        .collect();
    let mut groups = Vec::new();
    if !shared.is_empty() {
        groups.push(json!(["shared", shared]))
    }
    groups.extend(
        selected
            .iter()
            .filter(|s| independent.contains(s))
            .map(|s| json!(["independent", [s]])),
    );
    Value::Array(groups)
}
pub fn group_plan_name(
    base: &str,
    handles: &[String],
    kind: &str,
    display: Option<&str>,
) -> RuleResult {
    if base.is_empty() || kind != "independent" {
        return Ok(json!(base));
    }
    let [handle] = handles else {
        return invalid("独立计划需要且只能选择一个抖音号。");
    };
    let name = format!(
        "{base} @{}",
        display.filter(|s| !s.is_empty()).unwrap_or(handle)
    );
    if name.encode_utf16().count() > 50 {
        return invalid("加上抖音号后计划名称超过 50 个字符，请缩短命名格式。");
    }
    Ok(json!(name))
}
