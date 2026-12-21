#![forbid(unsafe_code)]
use qc_member::member;
use qc_types::*;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn roster(v: &Value) -> Result<Vec<Value>, String> {
    let rows = v
        .as_array()
        .ok_or("ValueError: 抖音号清单无效，请重新读取本机保存的抖音号。")?;
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for row in rows {
        let id = row["id"].as_str().unwrap_or_default();
        if !(1..=80).contains(&id.len())
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            || !seen.insert(id.to_ascii_lowercase())
        {
            return invalid("抖音号清单包含无效或重复的抖音号，请重新核对。");
        }
        let mut a = row.clone();
        if !truthy(&a["name"]) {
            a["name"] = json!(id)
        }
        out.push(a);
    }
    Ok(out)
}
pub fn combine(
    products: &Map<String, Value>,
    selected: &Value,
    owner: &str,
    universe: &Value,
    api: Result<&Value, String>,
    web: Result<&Value, String>,
) -> RuleResult {
    if !valid_id(owner, 6) {
        return invalid("同步核对前请先确认投放户。");
    }
    let universe = roster(universe)?;
    let selected = roster(selected)?;
    let known: BTreeMap<_, _> = universe
        .iter()
        .filter_map(|r| Some((r["id"].as_str()?.to_ascii_lowercase(), r)))
        .collect();
    let unknown = "ValueError: 所选抖音号不在本次登记清单中，请重新读取抖音号。";
    if selected.is_empty() {
        return Err(unknown.to_owned());
    }
    let mut picks = BTreeSet::new();
    let mut picked = Vec::new();
    for row in selected {
        let key = row["id"].as_str().unwrap_or_default().to_ascii_lowercase();
        picked.push(*known.get(&key).ok_or(unknown)?);
        picks.insert(key);
    }
    let mut warnings = Vec::new();
    let mut labels = Vec::new();
    let mut sources = Vec::new();
    let mut scopes = json!({});
    let mut limited = false;
    let mut capture = json!(0);
    for (label, reading) in [("API", api), ("千川后台", web)] {
        let result = reading.and_then(|r| {
            if !r.is_object() {
                return Err("返回的计划记录无法核实。".to_owned());
            }
            if r["advertiser_id"] != owner {
                return Err("返回的投放户与本次选择不同。".into());
            }
            let rows = r["items"].as_array().ok_or("返回的计划记录无法核实。")?;
            let mut index = BTreeMap::new();
            for row in rows {
                index.insert(row["id"].as_str().ok_or("返回的计划记录无法核实。")?, row);
            }
            if index.len() != rows.len()
                || index.len() != products.len()
                || !products.keys().all(|k| index.contains_key(k.as_str()))
            {
                return Err("返回的商品范围与本次选择不同。".into());
            }
            Ok((r, index))
        });
        match result {
            Ok((r, index)) => {
                let state = if truthy(&r["rate_limited"]) {
                    "接口限流"
                } else if truthy(&r["complete"]) {
                    "已读取"
                } else {
                    "部分读取"
                };
                labels.push(format!("{label} · {state}"));
                warnings.extend(
                    array(&r["warnings"])
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|w| format!("{label}：{w}")),
                );
                scopes[label] = r.get("scope").cloned().unwrap_or(json!(""));
                limited |= truthy(&r["rate_limited"]);
                if label == "千川后台" {
                    capture = r.get("captured_at").cloned().unwrap_or(json!(0))
                }
                sources.push((label, index));
            }
            Err(e) => {
                labels.push(format!("{label} · 未完成"));
                warnings.push(format!("{label}：{e}"));
            }
        }
    }
    if sources.is_empty() {
        return invalid(&format!("两路都未完成核对。{}", warnings.join(" ")));
    }
    let mut items = Vec::new();
    let mut complete = true;
    for (pid, name) in products {
        let mut coverage = Vec::new();
        let mut plans = BTreeSet::new();
        let mut none = false;
        let mut opts = Vec::new();
        for a in &universe {
            let id = a["id"].as_str().unwrap_or_default();
            let mut obs = Map::new();
            for (label, index) in &sources {
                let row = index[pid.as_str()];
                if let Some(m) = array(&row["coverage_accounts"])
                    .iter()
                    .chain(array(&row["accounts"]))
                    .rev()
                    .find(|m| m["id"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(id)))
                {
                    obs.insert((*label).to_owned(), m.clone());
                }
            }
            let m = member(a, &Value::Object(obs))?;
            plans.extend(
                array(&m["plan_ids"])
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned),
            );
            coverage.push(m);
        }
        let members: Vec<_> = coverage
            .iter()
            .filter(|a| {
                a["id"]
                    .as_str()
                    .is_some_and(|id| picks.contains(&id.to_ascii_lowercase()))
            })
            .collect();
        let missing: BTreeSet<_> = members
            .iter()
            .filter(|a| a["status"] == "missing")
            .filter_map(|a| a["id"].as_str())
            .collect();
        for (label, index) in &sources {
            let row = index[pid.as_str()];
            let r = &row["product_plans"];
            if r["status"] == "listed" {
                plans.extend(
                    array(&r["plan_ids"])
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|s| valid_id(s, 6))
                        .map(str::to_owned),
                );
            }
            none |= r["status"] == "none";
            if *label == "千川后台" {
                opts.extend(
                    array(&row["repair_options"])
                        .iter()
                        .filter(|o| {
                            o["advertiser_id"] == owner
                                && o["target_account_id"]
                                    .as_str()
                                    .is_some_and(|id| missing.contains(id))
                        })
                        .cloned(),
                );
            }
        }
        let product_conflict = !plans.is_empty() && none;
        let blocked = product_conflict || coverage.iter().any(|m| m["conflict"] == true);
        if blocked {
            opts.clear();
        }
        let states: BTreeSet<_> = members
            .iter()
            .filter_map(|a| a["status"].as_str())
            .collect();
        let status = if blocked || states.contains("review") {
            "review"
        } else if states.len() == 1 {
            states.first().unwrap()
        } else {
            "partial"
        };
        complete &= status != "review" && !blocked;
        let product = json!({"plan_ids":plans,"status":if !plans.is_empty(){"listed"}else if none{"none"}else{"review"},"conflict":product_conflict});
        let mut item = json!({"id":pid,"name":name,"accounts":members,"status":status,"coverage_accounts":coverage,"repair_options":opts,"coverage_account_ids":universe.iter().map(|a|&a["id"]).collect::<Vec<_>>(),"action_blocked":blocked,"product_plans":product});
        if !missing.is_empty()
            && opts.is_empty()
            && coverage.iter().any(|m| m["status"] == "covered")
        {
            item["repair_hint"] = json!("本商品已有计划，请先在千川后台核实可补号的计划。");
        }
        items.push(item);
    }
    Ok(
        json!({"items":items,"accounts":picked,"advertiser_id":owner,"total":items.len(),"scope":labels.join(" · "),"source_scopes":scopes,"complete":complete,"warnings":warnings,"rate_limited":limited,"web_captured_at":capture}),
    )
}
