use crate::{http::Error, pages::push, roster::eligibility, *};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};

pub(crate) fn accounts(ctx: &Ctx, p: &Value) -> Result<Value, Error> {
    let mut items = Vec::<Value>::new();
    for (pid, _) in products(&p["product_ids"])? {
        let page = ctx.reader.accounts(&pid)?;
        if page["complete"] != true {
            return Err(Error::local(&format!(
                "可投抖音号未读全。{}",
                page["warnings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            )));
        }
        for a in page["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| eligibility(a) == Some(true))
        {
            let pos = items
                .iter()
                .position(|r| r["id"] == a["id"])
                .unwrap_or_else(|| {
                    items.push(json!({"id":a["id"],"name":a["name"],"eligible":[],"mall":false}));
                    items.len() - 1
                });
            let r = &mut items[pos];
            if let Some(h) = a["show_id"].as_str().filter(|s| !s.is_empty()) {
                let h = h.trim();
                r["show_id"] = json!(if r["show_id"].as_str().is_none_or(|s| s == h) {
                    h
                } else {
                    ""
                })
            }
            push(&mut r["eligible"], json!(pid));
            if a["mall"] == true {
                r["mall"] = json!(true)
            }
        }
    }
    Ok(json!({"items":items}))
}
pub(crate) fn scan(ctx: &Ctx, p: &Value) -> Result<Value, Error> {
    ctx.action("scan", p)
}

fn current(plan: &Value) -> bool {
    plan["status"] != "TIME_DONE"
        && (matches!(
            plan["status"].as_str(),
            Some("DISABLE" | "ENABLE" | "DELIVERY_OK" | "AUDIT" | "NO_SCHEDULE")
        ) || matches!(plan["opt_status"].as_str(), Some("ENABLE" | "DISABLE")))
}
pub(crate) fn lookup(ctx: &Ctx, p: &Value) -> Result<Value, Error> {
    let ids = handles(&p["account_ids"], false)?;
    let selected: Vec<_> = ctx
        .registered
        .iter()
        .filter(|a| {
            ids.iter().any(|s| {
                a["id"]
                    .as_str()
                    .is_some_and(|id| id.eq_ignore_ascii_case(s))
            })
        })
        .cloned()
        .collect();
    if selected.len() != ids.len() {
        return Err(Error::local("请勾选需要查询的抖音号。"));
    }
    let goods = products(
        p.get("shop_products")
            .filter(|v| v.as_array().is_some_and(|a| !a.is_empty()))
            .unwrap_or(&p["product_ids"]),
    )?;
    if goods.is_empty() || goods.iter().any(|(s, _)| s.len() < 6) {
        return Err(Error::local(
            "商品 ID 须为完整数字文本，逐个粘贴或从在售清单选择。",
        ));
    }
    let selected_products = goods.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
    let batch = ctx.reader.plan_inventory(
        Some(&selected_products),
        p["single_product_only"] == true,
        p["fresh_details"] == true,
    )?;
    let owner = &ctx.reader.advertiser;
    let mut items = Vec::new();
    let plans = batch["items"].as_array().unwrap();
    let universe = &ctx.registered;
    let norm = |s: &str| s.split_whitespace().collect::<String>().to_lowercase();
    let mut names = std::collections::HashMap::<String, HashSet<String>>::new();
    for a in universe {
        if let Some(n) = a["official_name"]
            .as_str()
            .filter(|_| a["verified_name"] == true)
        {
            names
                .entry(norm(n))
                .or_default()
                .insert(a["id"].as_str().unwrap().to_ascii_lowercase());
        }
    }
    for plan in plans {
        for a in plan["account_profiles"]
            .as_object()
            .into_iter()
            .flat_map(|o| o.values())
        {
            if let (Some(n), Some(h)) = (
                a["name"].as_str(),
                a["handle"].as_str().filter(|s| !s.is_empty()),
            ) {
                names
                    .entry(norm(n))
                    .or_default()
                    .insert(h.trim().trim_start_matches('@').to_ascii_lowercase());
            }
        }
    }
    for (pid, name) in goods {
        let mut members = Vec::new();
        let mut coverage = Vec::new();
        let mut found = BTreeSet::new();
        let mut uncertain_product = batch["index_complete"] != true;
        for a in universe {
            let handle = a["id"].as_str().unwrap();
            let mut hits = BTreeSet::new();
            let mut uncertain = batch["changed_product_ids"]
                .as_array()
                .is_some_and(|a| a.contains(&json!(pid)));
            for plan in plans {
                let exact = plan["detail_complete"] == true && plan["whole_shop"] == false;
                let listed = plan["products"].as_array().unwrap().contains(&json!(pid));
                if exact && !listed
                    || !exact
                        && plan["lookup_product_ids"]
                            .as_array()
                            .is_some_and(|a| !a.contains(&json!(pid)))
                {
                    continue;
                }
                if listed
                    && current(plan)
                    && plan["id"]
                        .as_str()
                        .is_some_and(|s| (6..=20).contains(&s.len()))
                {
                    found.insert(plan["id"].as_str().unwrap());
                } else {
                    uncertain_product = true
                }
                let matches = |aid: &str| -> Option<bool> {
                    let actor = &plan["account_profiles"][aid];
                    if let Some(h) = actor["handle"].as_str().filter(|s| !s.is_empty()) {
                        return Some(
                            h.trim()
                                .trim_start_matches('@')
                                .eq_ignore_ascii_case(handle),
                        );
                    }
                    let n = norm(actor["name"].as_str()?);
                    if a["verified_name"] != true
                        || names.get(&n)?.len() != 1
                        || !universe.iter().any(|a| {
                            a["verified_name"] == true
                                && a["official_name"].as_str().is_some_and(|s| norm(s) == n)
                        })
                    {
                        return None;
                    }
                    Some(a["official_name"].as_str().is_some_and(|s| norm(s) == n))
                };
                let relations: Vec<_> = plan["coverage"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|r| r["account_id"].is_string())
                    .collect();
                let paired: Vec<_> = relations
                    .iter()
                    .filter(|r| r["product_id"] == pid)
                    .map(|r| matches(r["account_id"].as_str().unwrap()))
                    .collect();
                if paired.contains(&Some(true)) {
                    if current(plan) && plan["id"].as_str().unwrap().len() >= 6 {
                        hits.insert(plan["id"].as_str().unwrap());
                    } else {
                        uncertain = true
                    }
                    continue;
                }
                let actors = plan["accounts"].as_array().unwrap();
                let explicit = exact
                    && !relations.is_empty()
                    && (actors.len() == 1 || plan["products"].as_array().unwrap().len() == 1)
                    && relations.iter().all(|r| {
                        plan["account_profiles"]
                            .get(r["account_id"].as_str().unwrap())
                            .is_some()
                    });
                if paired.contains(&None)
                    || !(explicit
                        || exact
                            && !actors.is_empty()
                            && actors
                                .iter()
                                .all(|x| matches(x.as_str().unwrap()) == Some(false)))
                {
                    uncertain = true
                }
            }
            let (state, reason) = if !hits.is_empty() {
                (
                    "covered",
                    "已按商品 ID 和抖音号匹配现有计划，暂停计划计入。",
                )
            } else if uncertain || batch["index_complete"] != true {
                (
                    "review",
                    if batch["rate_limited"] == true {
                        "千川接口限流，本商品与该抖音号的计划关系还没有核实。"
                    } else if uncertain {
                        "有关计划的商品与抖音号关系尚未读全。"
                    } else {
                        "本次未读全该商品的计划范围。"
                    },
                )
            } else {
                (
                    "missing",
                    "本次查询范围内，未找到同时包含本商品和这个抖音号的计划。",
                )
            };
            coverage.push(json!({"id":handle,"status":state,"plan_ids":hits}));
            if selected.contains(a) {
                let mut m = a.clone();
                m["status"] = json!(state);
                m["reason"] = json!(reason);
                m["plan_ids"] = json!(hits);
                members.push(m)
            }
        }
        let states: HashSet<_> = members
            .iter()
            .filter_map(|a| a["status"].as_str())
            .collect();
        let state = if states.contains("review") {
            "review"
        } else if states.len() == 1 {
            states.iter().next().unwrap()
        } else {
            "partial"
        };
        let mut row = json!({
            "id":pid,
            "name":if name.is_empty(){&pid}else{&name},
            "status":state,
            "accounts":members,
            "repair_options":[],
            "product_plans":{"status":if !found.is_empty(){"listed"}else if uncertain_product{"review"}else{"none"},"plan_ids":found},
            "coverage_accounts":coverage,
            "coverage_account_ids":universe.iter().map(|a|&a["id"]).collect::<Vec<_>>(),
        });
        if members.iter().any(|a| a["status"] == "missing")
            && coverage.iter().any(|a| a["status"] == "covered")
        {
            row["repair_hint"] = json!("请用登录态查询核实当前计划及广告账户后补号。")
        }
        items.push(row)
    }
    let mut r = json!({
        "source":"api",
        "accounts":selected,
        "items":items,
        "scope":format!("千川开放平台 · 投放户 {owner}"),
        "complete":batch["complete"]==true&&batch["history_complete"]==true,
        "advertiser_id":owner,
        "warnings":batch["warnings"],
        "total":items.len(),
        "plans_read":plans.len(),
        "rate_limited":batch["rate_limited"],
    });
    if let Some(e) = batch.get("exact_search_error") {
        r["exact_search_error"] = e.clone()
    }
    Ok(r)
}
