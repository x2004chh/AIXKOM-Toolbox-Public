#![forbid(unsafe_code)]
pub use qc_types::Clock;
use qc_types::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub fn repair_request(data: &Value, universe: &Value) -> RuleResult {
    if !data.is_object() {
        return invalid("请从查漏结果选择要补号的已有计划。");
    }
    let mut request = json!({});
    for key in ["advertiser_id", "product_id", "plan_id"] {
        if !data[key].as_str().is_some_and(|s| valid_id(s, 6)) {
            return invalid("广告账户、商品和已有计划须提供完整 ID。");
        }
        request[key] = data[key].clone();
    }
    let rows = universe
        .as_array()
        .ok_or_else(|| "ValueError: 抖音号清单无效，请重新读取本机保存的抖音号。".to_owned())?;
    let mut known = BTreeMap::new();
    for row in rows {
        let s = row["id"].as_str().unwrap_or_default();
        if s.is_empty()
            || s.len() > 80
            || !s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            || known.insert(s.to_ascii_lowercase(), s).is_some()
        {
            return invalid("抖音号清单包含无效或重复的抖音号，请重新核对。");
        }
    }
    let bad = "请分别选择当前已有的抖音号和需要补入的抖音号。";
    for key in ["source_account_id", "target_account_id"] {
        let Some(id) = data[key]
            .as_str()
            .and_then(|s| known.get(&s.to_ascii_lowercase()))
        else {
            return invalid(bad);
        };
        request[key] = json!(id);
    }
    if request["source_account_id"] == request["target_account_id"] {
        return invalid(bad);
    }
    Ok(request)
}
pub mod checks;
