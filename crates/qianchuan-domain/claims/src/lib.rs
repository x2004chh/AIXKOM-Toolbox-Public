#![forbid(unsafe_code)]
use qc_types::*;
use serde_json::{Value, json};
fn valid_handle(s: &str) -> bool {
    (1..=80).contains(&s.len())
        && !s.contains("...")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}
pub fn handles(raw: &Value) -> Value {
    let mut seen = serde_json::Map::new();
    for v in raw.as_array().into_iter().flatten() {
        let Some(s) = v.as_str().filter(|s| valid_handle(s)) else {
            return json!({});
        };
        if seen.insert(s.to_ascii_lowercase(), v.clone()).is_some() {
            return json!({});
        }
    }
    Value::Object(seen)
}
pub fn overlap(wanted: &Value, previous: &Value) -> RuleResult {
    let known = handles(previous);
    if !truthy(wanted) || !truthy(&known) {
        return Ok(json!(["原提交记录的抖音号待核实"]));
    }
    let entries = wanted.as_object().ok_or_else(|| {
        format!(
            "AttributeError: '{}' object has no attribute 'items'",
            python_type(wanted)
        )
    })?;
    Ok(Value::Array(
        entries
            .iter()
            .filter(|(k, _)| known.get(k).is_some())
            .map(|(_, v)| v.clone())
            .collect(),
    ))
}
mod verified;
pub use verified::verified_api_handles;
