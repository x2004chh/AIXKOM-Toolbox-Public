use super::*;
use qc_types::Clock;
pub fn product_snapshot(
    id: &str,
    mut batch: Value,
    verified: bool,
    channel: &str,
    clock: &impl Clock,
) -> Value {
    batch["lookup"] = json!("product_filter");
    batch["filter_product_ids"] = json!([id]);
    batch["source"] = json!("workbench_current_plans");
    batch["channel"] = json!(channel);
    batch["scope_verified"] = json!(verified);
    batch["captured_at"] = json!(clock.now());
    batch
}
pub fn failed_product(
    id: &str,
    owner: &str,
    scope: &str,
    info: &Value,
    reason: &str,
    channel: &str,
    clock: &impl Clock,
) -> Value {
    product_snapshot(
        id,
        json!({"advertiser_id":owner,"scope":scope,"scope_info":info,"plans":[],"read_count":0,"total":null,"complete":false,"warnings":[reason],"exact_search_error":reason}),
        false,
        channel,
        clock,
    )
}
pub fn product_snapshot_group(
    ids: &[String],
    results: &Map<String, Value>,
    owner: &str,
    scope: &str,
    info: &Value,
    warnings: &[String],
) -> Value {
    let mut plans = Map::new();
    let mut count = 0;
    for child in results.values() {
        for p in child["plans"].as_array().into_iter().flatten() {
            if let Some(id) = p["plan_id"].as_str() {
                plans.insert(id.to_owned(), p.clone());
            }
        }
        if truthy(&child["complete"]) && truthy(&child["scope_verified"]) {
            count += 1;
        }
    }
    let summary = format!(
        "{scope} · 按商品 ID 查询 {}/{} 款，完整 {count} 款",
        results.len(),
        ids.len()
    );
    let mut reasons = warnings.to_vec();
    if count < ids.len() {
        reasons.push(format!(
            "{} 款商品的查询范围或结果尚未核实，其他商品按各自的结果判断。",
            ids.len() - count
        ));
    }
    let mut seen = BTreeSet::new();
    reasons.retain(|s| seen.insert(s.clone()));
    json!({"advertiser_id":owner,"scope":summary,"scope_info":info,"lookup":"product_filter","filter_product_ids":ids,"product_results":results,"plans":plans.values().collect::<Vec<_>>(),"read_count":plans.len(),"total":(count==ids.len()).then_some(plans.len()),"complete":count==ids.len(),"warnings":reasons})
}
