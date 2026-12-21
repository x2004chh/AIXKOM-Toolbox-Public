#![forbid(unsafe_code)]
use qc_eligibility::candidate_eligibility;
use qc_types::*;
use serde_json::{Map, Value, json};
pub fn product_roster(page: &Value, owner: &str, product: &str) -> RuleResult {
    let Some(items) = page["items"].as_array() else {
        return invalid("千川 API 未返回本款候选号分页结果。");
    };
    let mut warnings: Vec<_> = page["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let mut roster_complete = page["complete"] == true && warnings.is_empty();
    let mut by_handle = Map::new();
    for person in items {
        let handle = person["show_id"].as_str().unwrap_or("");
        let aid = person["id"].as_str().unwrap_or("");
        if !(1..=80).contains(&handle.len())
            || handle.contains("...")
            || !handle
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            || !valid_id(aid, 1)
        {
            warnings.push("有候选账号缺少完整的公开抖音号或平台账号 ID。".into());
            roster_complete = false;
            continue;
        }
        let allowed = candidate_eligibility(person)?;
        let mut reason = String::new();
        if allowed.is_null() {
            let unknown: Vec<_> = [
                ("authorized", "授权状态"),
                ("eligible", "本款可投资格"),
                ("occupied", "计划占用状态"),
                ("limited", "投放限制"),
            ]
            .into_iter()
            .filter(|(key, _)| !person[key].is_boolean())
            .map(|(_, label)| label)
            .collect();
            reason = format!("千川 API 未确认{}。", unknown.join("、"));
            warnings.push(format!("{handle} · {reason}"));
        } else if allowed == false {
            let restrictions: Vec<_> = [
                (person["authorized"] == false, "未获授权"),
                (person["occupied"] == true, "已被计划占用"),
                (person["limited"] == true, "有投放限制"),
            ]
            .into_iter()
            .filter(|(active, _)| *active)
            .map(|(_, text)| text)
            .collect();
            reason = if restrictions.is_empty() {
                "千川 API 显示本款不可投。".to_owned()
            } else {
                restrictions.join("、")
            };
        }
        let key = handle.to_ascii_lowercase();
        if let Some(prev) = by_handle.get_mut(&key) {
            for k in [
                "api_id",
                "eligible",
                "mall",
                "authorized",
                "occupied",
                "limited",
            ] {
                prev[k] = Value::Null;
            }
            prev["issue"] = json!("duplicate");
            prev["reason"] = json!("同一公开抖音号出现多条候选记录，账号身份不唯一。");
            warnings.push(format!("{handle} 在本款候选列表中重复，请核对账号身份。"));
            continue;
        }
        by_handle.insert(key,json!({"id":handle,"name":if truthy(&person["name"]){person["name"].clone()}else{json!(handle)},"api_id":aid,"eligible":allowed,"reason":reason,"mall":person["mall"].as_bool(),"authorized":person["authorized"],"occupied":person["occupied"],"limited":person["limited"]}));
    }
    let eligible: Vec<_> = by_handle
        .values()
        .filter(|a| a["eligible"] == true)
        .collect();
    if !eligible.iter().any(|a| a["mall"] == true) && eligible.iter().any(|a| a["mall"].is_null()) {
        warnings.push("本款可用抖音号的商城资格尚未核实。".into());
    }
    let complete = page["complete"] == true && warnings.is_empty();
    let mut seen = std::collections::BTreeSet::new();
    warnings.retain(|w| seen.insert(w.clone()));
    let summary = if warnings.is_empty() {
        if complete {
            "已按商品 ID 读取完整候选号。"
        } else {
            "本款候选号分页尚未读全。"
        }
        .to_owned()
    } else {
        warnings.join("；")
    };
    let mut out = json!({"product_id":product,"account_id":owner,"accounts":by_handle.into_values().collect::<Vec<_>>(),"accounts_complete":complete,"roster_complete":roster_complete,"source":"api","requires_mall":true,"rate_limited":truthy(&page["rate_limited"]),"message":format!("千川 API · {summary}")});
    for k in ["permission_denied", "service_unavailable", "retry_after"] {
        if let Some(v) = page.get(k) {
            out[k] = v.clone();
        }
    }
    Ok(out)
}
