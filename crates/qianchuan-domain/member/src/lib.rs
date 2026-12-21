#![forbid(unsafe_code)]
use qc_types::*;
use serde_json::{Value, json};
use std::collections::BTreeSet;
pub fn member(account: &Value, observations: &Value) -> RuleResult {
    let obs = observations.as_object().ok_or_else(|| {
        format!(
            "AttributeError: '{}' object has no attribute 'items'",
            python_type(observations)
        )
    })?;
    let mut ids = BTreeSet::new();
    let mut covered = Vec::new();
    let mut missing = Vec::new();
    let mut reasons = Vec::new();
    for (src, m) in obs {
        if !m.is_object() {
            return Err(format!(
                "AttributeError: '{}' object has no attribute 'get'",
                python_type(m)
            ));
        }
        if m["status"] == "covered" {
            let mut found = m["plan_ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|s| valid_id(s, 6))
                .peekable();
            if found.peek().is_some() {
                covered.push(src.as_str());
                ids.extend(found);
            }
        } else if m["status"] == "missing" && !truthy(&m["plan_ids"]) {
            missing.push(src.as_str());
        }
        if let Some(reason) = m["reason"].as_str().filter(|s| !s.is_empty()) {
            reasons.push(format!("{src}：{reason}"))
        }
    }
    let conflict = !covered.is_empty() && !missing.is_empty();
    let (c, m) = (covered.join("、"), missing.join("、"));
    let (status, reason) = if conflict {
        (
            "review",
            format!("两路结果不一致。{c}查到下列计划，{m}未查到。"),
        )
    } else if !covered.is_empty() {
        ("covered", format!("{c}已核实商品和抖音号。"))
    } else if !missing.is_empty() {
        ("missing", format!("{m}已查完本次范围，未找到匹配计划。"))
    } else {
        (
            "review",
            if reasons.is_empty() {
                "两路均未核实该商品和抖音号。".to_owned()
            } else {
                reasons.join(" ")
            },
        )
    };
    let mut row = account.as_object().cloned().ok_or_else(|| {
        format!(
            "TypeError: '{}' object is not a mapping",
            python_type(account)
        )
    })?;
    row.insert("status".into(), json!(status));
    row.insert("plan_ids".into(), json!(ids));
    row.insert("reason".into(), json!(reason));
    row.insert("conflict".into(), json!(conflict));
    Ok(Value::Object(row))
}
