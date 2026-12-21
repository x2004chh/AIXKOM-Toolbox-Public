use super::*;
const INCOMPLETE: &str =
    "最新查询未读全该商品的跨计划关系。请在工具箱用同一广告账户重新查询这个商品 ID。";
#[derive(Debug, PartialEq)]
pub enum EvidenceError {
    Pending(String),
    Rejected(String),
}
pub struct Check {
    pub owner: String,
    pub product: String,
    pub target: String,
    pub captured: f64,
    pub options: Vec<String>,
    pub reason: String,
    pub covered: bool,
}
/// Database upserts compare captured times atomically, preferring negative evidence on ties.
pub fn observations(lookup: &Value, captured: f64, clock: &impl Clock) -> Vec<Check> {
    let Some(owner) = lookup["advertiser_id"].as_str().filter(|s| valid_id(s, 6)) else {
        return Vec::new();
    };
    if !captured.is_finite() || captured <= 0. || captured > clock.now() {
        return Vec::new();
    }
    let mut checks = Vec::new();
    for item in lookup["items"].as_array().into_iter().flatten() {
        let mut members = serde_json::Map::new();
        let mut selected = std::collections::BTreeSet::new();
        for a in item["accounts"].as_array().into_iter().flatten() {
            if let Some(id) = a["id"].as_str() {
                members.insert(id.into(), a.clone());
                selected.insert(id);
            }
        }
        for a in item["coverage_accounts"].as_array().into_iter().flatten() {
            if a["status"] == "covered"
                && truthy(&a["plan_ids"])
                && let Some(id) = a["id"].as_str()
            {
                members.insert(id.into(), a.clone());
            }
        }
        for (target, m) in members {
            let options: std::collections::BTreeSet<_> = item["repair_options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|o| {
                    o["advertiser_id"] == owner
                        && o["target_account_id"] == target
                        && selected.contains(target.as_str())
                        && m["status"] == "missing"
                })
                .filter_map(|o| o["plan_id"].as_str().map(str::to_owned))
                .collect();
            let covered = m["status"] == "covered";
            let reason = if covered {
                let plans = m["plan_ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("、");
                format!("该商品与目标抖音号已被计划 {plans} 覆盖，已取消原补号预览。")
            } else if m["status"] == "review" {
                INCOMPLETE.to_owned()
            } else {
                "最新计划关系未确认该补号候选，请重新查询。".into()
            };
            checks.push(Check {
                owner: owner.into(),
                product: item["id"].as_str().unwrap_or_default().into(),
                target,
                captured,
                options: options.into_iter().collect(),
                reason,
                covered,
            });
        }
    }
    checks
}
pub fn current_evidence(
    stored: Option<&Check>,
    plan: &str,
    clock: &impl Clock,
) -> Result<f64, EvidenceError> {
    let Some(check) = stored.filter(|e| (0.0..=120.).contains(&(clock.now() - e.captured))) else {
        return Err(EvidenceError::Pending(
            "跨计划覆盖证据已过期。请在工具箱用同一广告账户重新查询商品 ID，再核对补号。".into(),
        ));
    };
    if check.options.iter().any(|s| s == plan) {
        return Ok(check.captured);
    }
    if check.reason == INCOMPLETE {
        Err(EvidenceError::Pending(check.reason.clone()))
    } else {
        Err(EvidenceError::Rejected(check.reason.clone()))
    }
}
pub fn valid_proof(request: &Value, proof: &Value) -> bool {
    request
        .as_object()
        .is_some_and(|r| r.iter().all(|(k, v)| proof.get(k) == Some(v)))
        && proof["video_count"].as_u64().is_some_and(|n| {
            proof["added_video_ids"].as_array().is_some_and(|rows| {
                let mut unique = std::collections::BTreeSet::new();
                rows.len() as u64 <= n
                    && rows.iter().all(|v| {
                        v.as_str()
                            .is_some_and(|s| valid_id(s, 6) && unique.insert(s))
                    })
            })
        })
}
