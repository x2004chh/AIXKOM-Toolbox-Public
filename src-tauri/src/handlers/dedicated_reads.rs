use super::{Context, Handler};
use aixkom_contracts::{BridgeErrorCode, BridgeReply};
use aixkom_dedicated_session::session::{Error, relation_reader::PlanOptions};
use aixkom_qianchuan_http::errors::{Evidence, WriteState, diagnostic};
use serde_json::{Value, json};
use std::{os::windows::fs::OpenOptionsExt, sync::Arc};
pub(crate) const METHODS: &[(&str, Handler)] = &[
    ("read_qianchuan_product_view", product_view),
    ("qianchuan_workbench_lookup", lookup),
];
pub(crate) trait RelationMemory: Send + Sync {
    fn remember(&self, result: &Value, captured: f64) -> Result<(), String>;
}
#[derive(Default)]
pub(crate) struct Readers {
    pub memory: Option<Arc<dyn RelationMemory>>,
}
pub(crate) struct StoreMemory(pub aixkom_store::Store);
impl RelationMemory for StoreMemory {
    fn remember(&self, result: &Value, captured: f64) -> Result<(), String> {
        self.remember_at(
            result,
            captured,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs_f64(),
        )
    }
}
impl StoreMemory {
    pub(crate) fn remember_at(
        &self,
        result: &Value,
        captured: f64,
        now: f64,
    ) -> Result<(), String> {
        use aixkom_store::{RelationCheckRow, SqlCell};
        let owner = text(&result["advertiser_id"]);
        if !aixkom_dedicated_session::session::valid_id(owner)
            || !captured.is_finite()
            || captured <= 0.0
            || captured > now
        {
            return Ok(());
        }
        self.0.batch_transaction(|tx| {
            for item in array(&result["items"]) {
                let mut selected = serde_json::Map::new();
                for a in array(&item["accounts"]) { selected.insert(text(&a["id"]).into(), a.clone()); }
                let mut members = selected.clone();
                for a in array(&item["coverage_accounts"]) {
                    if a["status"] == "covered" && qianchuan_domain::truthy(&a["plan_ids"]) {
                        members.insert(text(&a["id"]).into(), a.clone());
                    }
                }
                for (target, member) in members {
                    let plans: std::collections::BTreeSet<_> = array(&item["repair_options"]).iter()
                        .filter(|o| o["advertiser_id"] == owner && o["target_account_id"] == target
                            && selected.contains_key(&target) && member["status"] == "missing")
                        .map(|o| text(&o["plan_id"]).to_owned()).collect();
                    let covered = member["status"] == "covered";
                    let reason = if covered {
                        format!("该商品与目标抖音号已被计划 {} 覆盖，已取消原补号预览。", array(&member["plan_ids"]).iter().map(text).collect::<Vec<_>>().join("、"))
                    } else if member["status"] == "review" {
                        "最新查询未读全该商品的跨计划关系。请在工具箱用同一广告账户重新查询这个商品 ID。".into()
                    } else { "最新计划关系未确认该补号候选，请重新查询。".into() };
                    // json.dumps defaults to ASCII escaping and spaced separators.
                    let raw = aixkom_qianchuan_library::dumps(&json!(plans));
                    let mut options = String::new();
                    for c in raw.chars() {
                        if c.is_ascii() { options.push(c); } else {
                            use std::fmt::Write;
                            for unit in c.encode_utf16(&mut [0; 2]) { write!(options, "\\u{unit:04x}").unwrap(); }
                        }
                    }
                    let product = item["id"].as_str().ok_or(aixkom_store::Error::Invalid("missing product identity"))?;
                    tx.remember_relation(&RelationCheckRow {
                        advertiser: SqlCell::Text(owner.into()), product: SqlCell::Text(product.into()),
                        target: SqlCell::Text(target), captured: SqlCell::Real(captured),
                        options: SqlCell::Text(options), reason: SqlCell::Text(reason),
                    }, covered)?;
                }
            }
            Ok(())
        }).map_err(|e| e.to_string())
    }
}
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn normal_name(v: &Value) -> String {
    casefold(
        &text(v)
            .chars()
            .filter(|c| !qianchuan_domain::whitespace(*c))
            .collect::<String>(),
    )
}
fn verified_name(v: &Value) -> String {
    let name = normal_name(&v["official_name"]);
    if name.is_empty() || v["verified_name"] == false {
        return String::new();
    }
    if v["verified_name"] == true
    {
        name
    } else {
        String::new()
    }
}
fn handle(v: &Value) -> String {
    casefold(
        text(&v["handle"])
            .trim_matches(qianchuan_domain::whitespace)
            .strip_prefix('@')
            .unwrap_or(text(&v["handle"]).trim_matches(qianchuan_domain::whitespace)),
    )
}
fn actor_match(
    actor: &Value,
    account: &Value,
    conflicts: &std::collections::BTreeSet<String>,
    universe: &Value,
) -> Option<bool> {
    if !actor.is_object() {
        return None;
    }
    if qianchuan_domain::truthy(&account["platform_id"]) {
        return if qianchuan_domain::truthy(&actor["id"]) {
            Some(actor["id"] == account["id"])
        } else {
            None
        };
    }
    let mut h = handle(actor);
    let internal = casefold(text(&actor["id"]).trim_matches(qianchuan_domain::whitespace));
    if h.is_empty()
        && !internal.chars().all(|c| c.is_numeric())
        && array(universe)
            .iter()
            .any(|a| casefold(text(&a["id"])) == internal)
    {
        h = internal;
    }
    if !h.is_empty() {
        return Some(h == casefold(text(&account["id"])));
    }
    let name = normal_name(&actor["name"]);
    let own = verified_name(account);
    if name.is_empty()
        || conflicts.contains(&name)
        || own.is_empty()
        || !array(universe).iter().any(|a| verified_name(a) == name)
    {
        None
    } else {
        Some(name == own)
    }
}
/// Complete live comparison was not exercised while R15b blocked scan/dual.
/// Keep the export helper unchanged; live identity and repair evidence follow the original.
pub(crate) fn live_compare(
    products: &Value,
    selected: &[Value],
    snapshot: &Value,
    universe: &Value,
) -> Result<Value, String> {
    use std::collections::{BTreeMap, BTreeSet};
    let owner = text(&snapshot["advertiser_id"]);
    let owner = if aixkom_dedicated_session::session::valid_id(owner) {
        owner
    } else {
        ""
    };
    if snapshot.get("product_results").is_some() {
        let children = snapshot["product_results"]
            .as_object()
            .ok_or("按商品 ID 查询未返回逐款计划记录。")?;
        let mut items = Vec::new();
        let mut complete = true;
        for (pid, name) in products.as_object().unwrap() {
            let mut child = children.get(pid).cloned().unwrap_or(Value::Null);
            if !child.is_object()
                || owner.is_empty()
                || child["advertiser_id"] != owner
                || child["source"] != "workbench_current_plans"
                || child["lookup"] != "product_filter"
                || child["filter_product_ids"] != json!([pid])
                || child.get("product_results").is_some()
            {
                child = json!({"plans":[],"complete":false,"advertiser_id":owner,"source":"workbench_current_plans","lookup":"product_filter","filter_product_ids":[],"warnings":["该商品尚未取得当前投放户的独立查询结果。"]});
            } else if snapshot["scope_verified"] != true
                || child["scope_info"] != snapshot["scope_info"]
            {
                child["complete"] = json!(false);
                child["scope_verified"] = json!(false);
            }
            let answer = live_compare(&json!({pid:name}), selected, &child, universe)?;
            let mut row = answer["items"][0].clone();
            let reason = if qianchuan_domain::truthy(&child["exact_search_error"]) {
                child["exact_search_error"].clone()
            } else {
                array(&child["warnings"])
                    .first()
                    .cloned()
                    .unwrap_or(json!(""))
            };
            if qianchuan_domain::truthy(&reason) && answer["complete"] != true {
                for m in row["accounts"].as_array_mut().unwrap() {
                    if m["status"] == "review" {
                        m["reason"] = reason.clone();
                    }
                }
            }
            if qianchuan_domain::truthy(&child["captured_at"]) {
                row["checked_at"] = child["captured_at"].clone();
            }
            row["source_scope"] = child.get("scope").cloned().unwrap_or(json!(""));
            complete = complete && answer["complete"] == true && row["status"] != "review";
            items.push(row);
        }
        return Ok(
            json!({"accounts":selected,"items":items,"scope":snapshot.get("scope").cloned().unwrap_or(json!("")),"complete":complete,"advertiser_id":owner,"warnings":array(&snapshot["warnings"]),"total":items.len(),"plans_read":snapshot.get("read_count").cloned().unwrap_or(json!(0))}),
        );
    }
    let raw = snapshot["plans"]
        .as_array()
        .filter(|p| p.iter().all(Value::is_object))
        .ok_or("计划明细没有返回有效列表。")?;
    let capture = snapshot["captured_at"].as_f64().unwrap_or(0.);
    let ids: BTreeSet<_> = raw.iter().map(|p| text(&p["plan_id"])).collect();
    let repair_scope = !owner.is_empty()
        && capture.is_finite()
        && capture > 0.
        && snapshot["complete"] == true
        && snapshot["scope_verified"] == true
        && ["plan_index", "product_filter"].contains(&text(&snapshot["lookup"]))
        && snapshot["total"].as_u64() == Some(raw.len() as u64)
        && snapshot["read_count"].as_u64() == Some(raw.len() as u64)
        && ids.len() == raw.len()
        && ids
            .iter()
            .all(|id| aixkom_dedicated_session::session::valid_id(id))
        && raw.iter().all(|p| p["advertiser_id"] == owner);
    let plans: Vec<_> = raw
        .iter()
        .filter(|p| !owner.is_empty() && p["advertiser_id"] == owner)
        .collect();
    let mut warnings = array(&snapshot["warnings"]).to_vec();
    let mut complete = snapshot["complete"] == true;
    if plans.len() != raw.len() {
        complete = false;
        warnings.push(json!("部分计划的广告账户无法与当前登录账户核实。"));
    }
    if complete && !repair_scope {
        complete = false;
        warnings.push(json!("未能完整核实本次登录态查询的计划范围、条数或快照。"));
    }
    let mut names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for a in array(universe) {
        let n = verified_name(a);
        if !n.is_empty() {
            names.entry(n).or_default().insert(casefold(text(&a["id"])));
        }
    }
    for p in &plans {
        for a in array(&p["accounts"]) {
            if qianchuan_domain::truthy(&a["name"]) && qianchuan_domain::truthy(&a["handle"]) {
                names
                    .entry(normal_name(&a["name"]))
                    .or_default()
                    .insert(handle(a));
            }
        }
    }
    let conflicts: BTreeSet<_> = names
        .into_iter()
        .filter(|(_, ids)| ids.len() > 1)
        .map(|(n, _)| n)
        .collect();
    let mut items = Vec::new();
    for (pid, name) in products.as_object().unwrap() {
        let in_scope = snapshot["lookup"] != "product_filter"
            || array(&snapshot["filter_product_ids"]).contains(&json!(pid));
        let related: Vec<_> = plans
            .iter()
            .copied()
            .filter(|p| {
                if p["products_complete"] == true {
                    array(&p["products"]).contains(&json!(pid))
                } else if p.get("lookup_product_ids").is_some() {
                    array(&p["lookup_product_ids"]).contains(&json!(pid))
                } else {
                    true
                }
            })
            .collect();
        let changed = array(&snapshot["changed_product_ids"]).contains(&json!(pid));
        let mut coverage = Vec::new();
        for account in array(universe) {
            let mut hits = BTreeSet::new();
            let mut uncertain = false;
            for p in &related {
                if p["status"] == "deleted"
                    || p["products_complete"] == true
                        && !array(&p["products"]).contains(&json!(pid))
                {
                    continue;
                }
                let pairs: Vec<_> = array(&p["relations"])
                    .iter()
                    .filter(|r| r["product_id"] == *pid)
                    .map(|r| actor_match(&r["account"], account, &conflicts, universe))
                    .collect();
                if pairs.contains(&Some(true)) {
                    if ["active", "paused", "current"].contains(&text(&p["status"]))
                        && aixkom_dedicated_session::session::valid_id(text(&p["plan_id"]))
                    {
                        hits.insert(text(&p["plan_id"]).to_owned());
                    } else {
                        uncertain = true;
                    }
                } else if pairs.contains(&None)
                    || p["relations_complete"] != true
                        && !(p["accounts_complete"] == true
                            && array(&p["accounts"]).iter().all(|a| {
                                actor_match(a, account, &conflicts, universe) == Some(false)
                            }))
                {
                    uncertain = true;
                }
            }
            let (status, reason) = if !hits.is_empty() {
                (
                    "covered",
                    "已按商品 ID 和抖音号匹配现有计划，暂停计划计入。",
                )
            } else if changed {
                ("review", "两次读取之间计划列表有变化，请重新核对这个商品。")
            } else if uncertain || !complete || !in_scope {
                (
                    "review",
                    if qianchuan_domain::truthy(&snapshot["rate_limited"]) {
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
            let mut a = account.clone();
            a["status"] = json!(status);
            a["reason"] = json!(reason);
            a["plan_ids"] = json!(hits);
            coverage.push(a);
        }
        let members: Vec<_> = coverage
            .iter()
            .filter(|a| {
                selected
                    .iter()
                    .any(|s| text(&s["id"]).eq_ignore_ascii_case(text(&a["id"])))
            })
            .cloned()
            .collect();
        let states: BTreeSet<_> = members.iter().map(|a| text(&a["status"])).collect();
        let status = if states.contains("review") {
            "review"
        } else if states.len() == 1 {
            *states.first().unwrap()
        } else {
            "partial"
        };
        let mut options = Vec::new();
        if repair_scope && in_scope {
            let mut exact = Vec::new();
            let mut valid = true;
            let official: BTreeMap<_, _> = array(universe)
                .iter()
                .filter_map(|a| {
                    let n = verified_name(a);
                    if n.is_empty() {
                        None
                    } else {
                        Some((casefold(text(&a["id"])), n))
                    }
                })
                .collect();
            for p in related.iter().filter(|p| p["status"] != "deleted") {
                let roster = array(&p["accounts"]);
                let pairs: Vec<_> = array(&p["relations"])
                    .iter()
                    .filter(|r| r["product_id"] == *pid)
                    .map(|r| &r["account"])
                    .collect();
                let all: BTreeSet<_> = roster.iter().map(handle).collect();
                let observed: BTreeSet<_> = pairs.iter().map(|a| handle(a)).collect();
                let products: BTreeSet<_> = array(&p["products"]).iter().map(text).collect();
                if !["active", "paused"].contains(&text(&p["status"]))
                    || qianchuan_domain::truthy(&p["dynamic_products"])
                    || [
                        "products_complete",
                        "accounts_complete",
                        "relations_complete",
                    ]
                    .iter()
                    .any(|k| p[*k] != true)
                    || roster.is_empty()
                    || pairs.is_empty()
                    || all.contains("")
                    || observed.contains("")
                    || !observed.is_subset(&all)
                    || products == BTreeSet::from([pid.as_str()]) && observed != all
                    || roster.iter().chain(pairs.iter().copied()).any(|a| {
                        let n = normal_name(&a["name"]);
                        let h = handle(a);
                        !n.is_empty()
                            && (conflicts.contains(&n)
                                || official.get(&h).is_some_and(|o| o != &n)
                                || official.values().any(|o| o == &n)
                                    && official.get(&h) != Some(&n))
                    })
                {
                    valid = false;
                    break;
                }
                exact.push((*p, observed));
            }
            if valid {
                for target in &members {
                    let h = casefold(text(&target["id"]));
                    if target["status"] != "missing"
                        || exact.iter().any(|(_, ids)| ids.contains(&h))
                    {
                        continue;
                    }
                    for (p, observed) in &exact {
                        if let Some(source) = array(universe).iter().find(|a| {
                            casefold(text(&a["id"])) != h
                                && observed.contains(&casefold(text(&a["id"])))
                        }) && array(&p["products"]).iter().all(|v| v == pid)
                            && array(&p["relations"])
                                .iter()
                                .all(|r| r["product_id"] == *pid)
                        {
                            options.push(json!({"plan_id":p["plan_id"],"advertiser_id":owner,"source_account_id":source["id"],"source_name":source["name"],"target_account_id":target["id"],"target_name":target["name"]}));
                        }
                    }
                }
            }
        }
        let mut pids = BTreeSet::new();
        let mut uncertain = !(complete && in_scope && !changed);
        for p in &related {
            if p["status"] == "deleted" {
                continue;
            }
            let listed = array(&p["products"]).contains(&json!(pid))
                || array(&p["relations"])
                    .iter()
                    .any(|r| r["product_id"] == *pid);
            if listed
                && ["active", "paused", "current"].contains(&text(&p["status"]))
                && aixkom_dedicated_session::session::valid_id(text(&p["plan_id"]))
            {
                pids.insert(text(&p["plan_id"]));
            } else if listed || p["products_complete"] != true {
                uncertain = true;
            }
        }
        items.push(json!({"id":pid,"name":name,"status":status,"accounts":members,"repair_options":options,"product_plans":{"status":if !pids.is_empty(){"listed"}else if uncertain{"review"}else{"none"},"plan_ids":pids},"coverage_accounts":coverage.iter().map(|a|json!({"id":a["id"],"status":a["status"],"plan_ids":a["plan_ids"]})).collect::<Vec<_>>(),"coverage_account_ids":array(universe).iter().map(|a|&a["id"]).collect::<Vec<_>>()}));
    }
    Ok(
        json!({"accounts":selected,"items":items,"scope":snapshot.get("scope").cloned().unwrap_or(json!("")),"complete":complete,"advertiser_id":owner,"warnings":warnings,"total":items.len(),"plans_read":plans.len()}),
    )
}
fn clock() -> aixkom_qianchuan_library::Clock {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    aixkom_qianchuan_library::Clock {
        seconds: n.as_secs() as i64,
        micros: n.as_micros() as i64,
    }
}
fn store(ctx: &Context<'_>) -> Result<aixkom_store::Store, String> {
    aixkom_store::Store::open(&ctx.state.info.data_root.join("qianchuan"))
        .map_err(|e| e.to_string())
}
pub(super) fn access(ctx: &Context<'_>) -> Result<std::fs::File, Error> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(ctx.state.info.data_root.join("workbench.lock"))
        .map_err(|_| Error::new("工作台正在核对其他商品，请等该次操作结束。", "", ""))
}
fn failure(
    ctx: &Context<'_>,
    e: &Error,
    stage: &str,
    payload: &Value,
    notice: &str,
    sequence: Option<u64>,
) -> BridgeReply {
    let mut detail = diagnostic(
        &Evidence {
            message: &e.message,
            reported: &e.code,
            kind: &e.kind,
            ..Default::default()
        },
        stage,
        payload,
        WriteState::None,
    );
    if let Some(sequence) = sequence {
        detail["query_seq"] = json!(sequence);
    }
    let reason = text(&detail["reason"]);
    if !notice.is_empty() {
        super::dedicated_session::sink(ctx).notify(
            notice,
            &format!(
                "{}{}{}",
                reason,
                if text(&detail["recovery"]).is_empty() {
                    ""
                } else {
                    " "
                },
                text(&detail["recovery"])
            ),
        );
    }
    BridgeReply::failure(
        if ["login_required", "login_verification", "session_busy"].contains(&text(&detail["code"]))
        {
            BridgeErrorCode::Busy
        } else {
            BridgeErrorCode::InvalidArgs
        },
        reason,
        Some(detail.clone()),
    )
}
fn product_view(ctx: &Context<'_>, args: &[Value]) -> BridgeReply {
    let payload = args.first().unwrap_or(&Value::Null);
    let latest = ctx.state.registry.qianchuan.latest_reads();
    let seq = latest.begin("product_view");
    let result = (|| {
        let items = payload["shop_products"]
            .as_array()
            .filter(|r| !r.is_empty())
            .ok_or_else(|| Error::new("请先读取或导入本店的在售商品。", "", ""))?;
        let _lock = access(ctx)?;
        super::dedicated_session::get(ctx)
            .product_view(items, payload["expected_account_id"].as_str())
    })();
    latest.finish("product_view", seq, || match result {
        Ok(v) => {
            super::dedicated_session::sink(ctx).notify(
                "商品计划核对结束",
                &format!(
                    "已核对 {} 款商品，结果可在工具箱查看。",
                    array(&payload["shop_products"]).len()
                ),
            );
            BridgeReply::success(v).with_query_seq(seq)
        }
        Err(e) => failure(
            ctx,
            &e,
            "product_view",
            payload,
            "商品计划核对未完成",
            Some(seq),
        ),
    })
}
fn inputs(payload: &Value, universe: &Value) -> Result<(Value, Vec<Value>), String> {
    let picks = payload["account_ids"]
        .as_array()
        .filter(|a| {
            !a.is_empty()
                && a.iter().all(|s| {
                    s.as_str().is_some_and(|s| {
                        array(universe)
                            .iter()
                            .any(|a| text(&a["id"]).eq_ignore_ascii_case(s))
                    })
                })
        })
        .ok_or("请勾选需要查询的抖音号。")?;
    let raw = if qianchuan_domain::truthy(&payload["shop_products"]) {
        &payload["shop_products"]
    } else {
        &payload["product_ids"]
    };
    let raw = raw
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or("请粘贴完整商品 ID，或先读取在售商品清单。")?;
    let mut products = json!({});
    for item in raw {
        let id = if item.is_object() { &item["id"] } else { item };
        let id = id
            .as_str()
            .filter(|s| aixkom_dedicated_session::session::valid_id(s))
            .ok_or("商品 ID 须为完整数字文本，逐个粘贴或从在售清单选择。")?;
        if products.get(id).is_none() {
            products[id] = if qianchuan_domain::truthy(&item["name"]) {
                item["name"].clone()
            } else {
                json!(id)
            };
        }
    }
    let selected = array(universe)
        .iter()
        .filter(|a| {
            picks
                .iter()
                .any(|s| text(s).eq_ignore_ascii_case(text(&a["id"])))
        })
        .cloned()
        .collect();
    Ok((products, selected))
}
fn save_accounts(
    store: &aixkom_store::Store,
    owner: &Value,
    values: &Value,
) -> Result<Value, String> {
    let scope =
        aixkom_qianchuan_library::scope(owner).map_err(|_| "请确认抖音号列表所属的投放户。")?;
    let previous=store.read_snapshot(|db|aixkom_qianchuan_library::load_accounts(&db,owner)).map_err(|e|e.to_string())?;
    let defaults=array(&previous).iter().filter(|a|a["verified_name"]==true).cloned().collect::<Vec<_>>();
    let entries = qianchuan_domain::registry::entries(values, &defaults)?;
    store
        .batch_transaction(|tx| {
            let selected = {
                let db = tx.read();
                let previous =
                    aixkom_qianchuan_library::load_accounts(&db, owner).unwrap_or(json!([]));
                let prior = db.preference(Some(&scope), Some("authors"))?;
                qianchuan_domain::registry::selected_handles(
                    array(&entries),
                    array(&previous),
                    prior.as_deref(),
                )
            };
            tx.replace_preference(
                Some(&scope),
                Some("douyin_accounts"),
                &aixkom_qianchuan_library::dumps(&entries),
            )?;
            tx.replace_preference(
                Some(&scope),
                Some("authors"),
                &aixkom_qianchuan_library::dumps(&json!(selected)),
            )?;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    Ok(entries)
}
fn lookup(ctx: &Context<'_>, args: &[Value]) -> BridgeReply {
    let action = args.first().and_then(Value::as_str).unwrap_or_default();
    let original = args.get(1).unwrap_or(&Value::Null);
    let ports = &ctx.state.registry.dedicated_reads;
    let latest = ctx.state.registry.qianchuan.latest_reads();
    let seq = if ["scan", "dual"].contains(&action) {
        Some(latest.begin("lookup"))
    } else {
        None
    };
    let mut accepted = None;
    let mut scan_failure = None;
    let result = (|| -> Result<Value, String> {
        if !original.is_null() && !original.is_object() {
            return Err("抖音号查询参数无效。".into());
        }
        let mut payload = if original.is_null() {
            json!({})
        } else {
            original.clone()
        };
        let owner = payload.get("owner").cloned().unwrap_or_else(|| {
            if qianchuan_domain::truthy(&payload["expected_account_id"]) {
                payload["expected_account_id"].clone()
            } else {
                json!(ctx.state.registry.qianchuan.primary_advertiser())
            }
        });
        let store = store(ctx)?;
        if action == "accounts" {
            return Ok(
                json!({"accounts":store.read_snapshot(|db|aixkom_qianchuan_library::load_accounts(db,&owner)).map_err(|e|aixkom_qianchuan_library::error_message(&e))?}),
            );
        }
        if action == "save_accounts" {
            return Ok(json!({"accounts":save_accounts(&store,&owner,&payload["accounts"])?}));
        }
        let universe = store
            .read_snapshot(|db| aixkom_qianchuan_library::load_accounts(db, &owner))
            .map_err(|e| aixkom_qianchuan_library::error_message(&e))?;
        payload = aixkom_qianchuan_library::lookup_payload(&store, &payload)
            .map_err(|e| aixkom_qianchuan_library::error_message(&e))?;
        let (products, selected) = inputs(&payload, &universe)?;
        if action == "import" {
            let Some(path) = super::qianchuan::file_choice(ctx, true) else {
                return Ok(Value::Null);
            };
            let snapshot = aixkom_qianchuan_library::import::read_export(&path.to_string_lossy())?;
            let owners = array(&snapshot["advertiser_ids"]);
            let expected = payload["expected_account_id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    if owners.len() == 1 {
                        owners[0].as_str()
                    } else {
                        None
                    }
                })
                .unwrap_or_default();
            let snapshot =
                aixkom_qianchuan_library::import::scope_export(snapshot.clone(), expected)?;
            let mut r = aixkom_qianchuan_library::import::compare(
                &products, &selected, &snapshot, &universe,
            );
            if array(&snapshot["advertiser_ids"]).len() == 1 {
                r["file_owner"] = snapshot["advertiser_ids"][0].clone();
                let mut evidence = r.clone();
                evidence["advertiser_id"] = snapshot["advertiser_ids"][0].clone();
                if aixkom_qianchuan_library::save_review(
                    &store,
                    &evidence,
                    None,
                    true,
                    false,
                    clock(),
                )
                .is_ok()
                {
                    r["saved_import"] = json!(true);
                } else {
                    r["warnings"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!("导入结果可在当前窗口查看，本机保存失败。"));
                }
            }
            return Ok(r);
        }
        if !["scan", "dual"].contains(&action) {
            return Err("请选择读取已有计划或导入计划明细。".into());
        }
        let expected = payload["expected_account_id"]
            .as_str()
            .filter(|s| !s.is_empty());
        let web = || -> Result<Value, Error> {
            let _lock = access(ctx)?;
            let ids = products
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>();
            let snapshot = super::dedicated_session::get(ctx).plan_relations(
                &selected,
                &ids,
                expected,
                &PlanOptions {
                    prefer_product_filter: payload["purpose"] == "repair",
                    ..Default::default()
                },
                None,
            )?;
            let mut r = live_compare(&products, &selected, &snapshot, &universe)
                .map_err(|s| Error::new(s, "", ""))?;
            r["captured_at"] = snapshot.get("captured_at").cloned().unwrap_or(json!(0));
            Ok(r)
        };
        let mut result = if action == "dual" {
            if !expected.is_some_and(aixkom_dedicated_session::session::valid_id) {
                return Err("同步核对前请先确认投放户。".into());
            }
            let mut api_payload = payload.clone();
            api_payload["expected_advertiser_id"] = json!(expected);
            let (api_result, web_result) = std::thread::scope(|s| {
                let task = s.spawn(|| {
                    ctx.state
                        .registry
                        .qianchuan_lookup_plans(&ctx.state.info.data_root, &api_payload)
                });
                let web_result = web();
                (
                    task.join().unwrap_or_else(|_| {
                        Err(aixkom_qianchuan_http::http::Error {
                            category: "platform",
                            message: "返回的计划记录无法核实。".into(),
                            status: None,
                            business_code: None,
                            retry_after: None,
                            request_id: None,
                        })
                    }),
                    web_result,
                )
            });
            qianchuan_domain::lookup::combine(
                products.as_object().unwrap(),
                &json!(selected),
                text(&payload["expected_account_id"]),
                &universe,
                api_result.as_ref().map_err(|error| {
                    let detail = diagnostic(
                        &Evidence {
                            message: &error.message,
                            category: error.category,
                            ..Default::default()
                        },
                        "lookup",
                        &api_payload,
                        WriteState::None,
                    );
                    text(&detail["reason"]).to_owned()
                }),
                web_result.as_ref().map_err(|e| e.message.clone()),
            )?
        } else {
            web().map_err(|e| {
                let message = e.message.clone();
                scan_failure = Some(e);
                message
            })?
        };
        result["source"] = if action == "scan" {
            json!("scan")
        } else {
            let scopes = &result["source_scopes"];
            json!(match (
                scopes.get("API").is_some(),
                scopes.get("千川后台").is_some()
            ) {
                (true, true) => "dual",
                (true, false) => "api",
                (false, true) => "web",
                _ => "legacy",
            })
        };
        let accept = || -> Result<Value, String> {
            let capture = if action == "dual" {
                &result["web_captured_at"]
            } else {
                &result["captured_at"]
            };
            if qianchuan_domain::truthy(capture) || action == "scan" {
                if let Some(memory) = ports.memory.as_deref() {
                    memory.remember(&result, capture.as_f64().unwrap_or(0.0))?;
                } else {
                    StoreMemory(store.clone()).remember_at(
                        &result,
                        capture.as_f64().unwrap_or(0.0),
                        super::dedicated_session::get(ctx).roi_clock().wall(),
                    )?;
                }
            }
            if aixkom_qianchuan_library::save_review(
                &store,
                &result,
                None,
                false,
                payload["supplement"] == true,
                clock(),
            )
            .is_err()
            {
                result["warnings"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!("本次结果可在当前窗口查看，本机未能保存这份核对表。"));
            }
            let total = array(&result["items"]).len();
            let pending = array(&result["items"])
                .iter()
                .filter(|r| r["status"] == "review")
                .count();
            super::dedicated_session::sink(ctx).notify(
                "商品计划查漏结束",
                &format!(
                    "共 {total} 款，已核实 {} 款，待核对 {pending} 款。",
                    total - pending
                ),
            );
            Ok(result)
        };
        // Acceptance happens below under the shared LatestRead mutex, including all writes.
        let reply = latest.finish("lookup", seq.unwrap(), || match accept() {
            Ok(v) => BridgeReply::success(v).with_query_seq(seq.unwrap()),
            Err(s) => failure(
                ctx,
                &Error::new(s, "", ""),
                "lookup",
                original,
                "商品计划查漏未完成",
                seq,
            ),
        });
        accepted = Some(reply);
        Ok(Value::Null)
    })();
    if let Some(reply) = accepted {
        return reply;
    }
    match result {
        Ok(v) => BridgeReply::success(v),
        Err(s) => {
            let s = s.strip_prefix("ValueError: ").unwrap_or(&s).to_owned();
            let error = scan_failure.unwrap_or_else(|| Error::new(s, "", ""));
            let f = || {
                failure(
                    ctx,
                    &error,
                    if seq.is_some() { "lookup" } else { "import" },
                    original,
                    if seq.is_some() {
                        "商品计划查漏未完成"
                    } else {
                        ""
                    },
                    seq,
                )
            };
            if let Some(seq) = seq {
                latest.finish("lookup", seq, f)
            } else {
                f()
            }
        }
    }
}

pub(crate) use aixkom_qianchuan_http::jobs::casefold;

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "test-doubles")]
    #[test]
    fn accepted_scan_and_dual_remember_before_review_and_notification() {
        use aixkom_dedicated_session::{session::Session, test_doubles::fixture};
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Memory {
            store: aixkom_store::Store,
            count: Arc<AtomicUsize>,
            fail: bool,
        }
        impl RelationMemory for Memory {
            fn remember(&self, result: &Value, capture: f64) -> Result<(), String> {
                assert!(
                    self.store
                        .read_snapshot(
                            |db| db.preference(Some("lookup:100001"), Some("last_review"))
                        )
                        .unwrap()
                        .is_none()
                );
                self.count.fetch_add(1, Ordering::SeqCst);
                if self.fail {
                    Err("synthetic remember failure".into())
                } else {
                    StoreMemory(self.store.clone()).remember_at(result, capture, 2e9)
                }
            }
        }
        struct Notice {
            store: aixkom_store::Store,
            memory: Arc<AtomicUsize>,
            notices: Arc<AtomicUsize>,
            fail: bool,
        }
        impl crate::notice::NoticeSink for Notice {
            fn notify(&self, title: &str, _: &str) {
                assert_eq!(self.memory.load(Ordering::SeqCst), 1);
                assert_eq!(
                    self.store
                        .read_snapshot(
                            |db| db.preference(Some("lookup:100001"), Some("last_review"))
                        )
                        .unwrap()
                        .is_some(),
                    !self.fail
                );
                assert_eq!(
                    title,
                    if self.fail {
                        "商品计划查漏未完成"
                    } else {
                        "商品计划查漏结束"
                    }
                );
                self.notices.fetch_add(1, Ordering::SeqCst);
            }
        }
        for (action, fail) in [("scan", false), ("dual", false), ("scan", true)] {
            let temp = tempfile::tempdir().unwrap();
            let mut state = super::super::tests::isolated_state(temp.path());
            let store = aixkom_store::Store::open(&state.info.data_root.join("qianchuan")).unwrap();
            save_accounts(&store, &json!("100001"), &json!([{"id":"x"}])).unwrap();
            let count = Arc::new(AtomicUsize::new(0));
            let notices = Arc::new(AtomicUsize::new(0));
            state.registry.dedicated_reads.memory = Some(Arc::new(Memory {
                store: store.clone(),
                count: count.clone(),
                fail,
            }));
            assert!(
                state
                    .registry
                    .notice
                    .set(Arc::new(Notice {
                        store,
                        memory: count,
                        notices: notices.clone(),
                        fail
                    }))
                    .is_ok()
            );
            let root = state.info.data_root.join("千川专用会话");
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(
                root.join("verified.json"),
                br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000}}"#,
            )
            .unwrap();
            let cases: Vec<Value> =
                serde_json::from_str(include_str!("../../../migration/r15b/reader-cases.json"))
                    .unwrap();
            let (factory, clock, _) = fixture(
                cases
                    .iter()
                    .find(|c| c["case"]["name"] == "plans-index-0")
                    .unwrap()["case"]["fixture"]
                    .clone(),
            );
            state
                .registry
                .dedicated
                .install_fixture(Session::new(root, factory, clock));
            let ctx = Context {
                state: &state,
                window: None,
            };
            let reply = lookup(
                &ctx,
                &[
                    json!(action),
                    json!({"owner":"100001","expected_account_id":"100001","account_ids":["x"],"product_ids":["100001","100002","100003","100004"]}),
                ],
            );
            assert_eq!(serde_json::to_value(reply).unwrap()["ok"], !fail);
            assert_eq!(notices.load(Ordering::SeqCst), 1);
        }
    }
    #[cfg(feature = "test-doubles")]
    #[test]
    fn stale_lookup_cannot_remember_save_or_notify() {
        use aixkom_dedicated_session::{session::Session, test_doubles::fixture};
        use std::sync::{
            Barrier,
            atomic::{AtomicUsize, Ordering},
        };
        struct Memory(Arc<AtomicUsize>);
        impl RelationMemory for Memory {
            fn remember(&self, _: &Value, _: f64) -> Result<(), String> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let mut state = super::super::tests::isolated_state(temp.path());
        let count = Arc::new(AtomicUsize::new(0));
        state.registry.dedicated_reads.memory = Some(Arc::new(Memory(count.clone())));
        let root = state.info.data_root.join("千川专用会话");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("verified.json"),
            br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000}}"#,
        )
        .unwrap();
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../../../migration/r15b/reader-cases.json"))
                .unwrap();
        let (factory, clock, _) = fixture(
            cases
                .iter()
                .find(|c| c["case"]["name"] == "plans-index-0")
                .unwrap()["case"]["fixture"]
                .clone(),
        );
        let started = Arc::new(Barrier::new(2));
        let released = Arc::new(Barrier::new(2));
        let a = started.clone();
        let b = released.clone();
        let session = Session::new(
            root,
            Arc::new(move |p, cb| {
                a.wait();
                b.wait();
                factory(p, cb)
            }),
            clock,
        );
        state.registry.dedicated.install_fixture(session);
        let ctx = Context {
            state: &state,
            window: None,
        };
        let store = store(&ctx).unwrap();
        save_accounts(&store, &json!("100001"), &json!([{"id":"x"}])).unwrap();
        std::thread::scope(|s| {
            let old=s.spawn(||lookup(&ctx,&[json!("scan"),json!({"owner":"100001","account_ids":["x"],"product_ids":["100001","100002","100003","100004"]})]));
            started.wait();
            state.registry.qianchuan.latest_reads().begin("lookup");
            released.wait();
            assert_eq!(
                serde_json::to_value(old.join().unwrap()).unwrap()["stale"],
                true
            );
        });
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert!(
            store
                .read_snapshot(|db| db.preference(Some("lookup:100001"), Some("last_review")))
                .unwrap()
                .is_none()
        );
        assert!(!state.info.data_root.join("r15a-notices.jsonl").exists());
    }
    #[cfg(feature = "test-doubles")]
    #[test]
    fn stale_product_read_cannot_emit_success_after_a_newer_failure() {
        use aixkom_dedicated_session::{session::Session, test_doubles::fixture};
        use std::sync::Barrier;
        let temp = tempfile::tempdir().unwrap();
        let state = super::super::tests::isolated_state(temp.path());
        let root = state.info.data_root.join("千川专用会话");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("verified.json"),
            br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000}}"#,
        )
        .unwrap();
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../../../migration/r15b/reader-cases.json"))
                .unwrap();
        let config = cases
            .iter()
            .find(|r| r["case"]["name"] == "product-one")
            .unwrap()["case"]["fixture"]
            .clone();
        let (factory, clock, _host) = fixture(config);
        let entered = Arc::new(Barrier::new(2));
        let released = Arc::new(Barrier::new(2));
        let start = entered.clone();
        let finish = released.clone();
        let s = Session::new(
            root,
            Arc::new(move |root, callback| {
                start.wait();
                finish.wait();
                factory(root, callback)
            }),
            clock,
        );
        state.registry.dedicated.install_fixture(s);
        std::thread::scope(|scope| {
            let old = scope.spawn(|| {
                let context = Context {
                    state: &state,
                    window: None,
                };
                serde_json::to_value(product_view(
                    &context,
                    &[json!({"shop_products":[{"id":"100001"}]})],
                ))
                .unwrap()
            });
            entered.wait();
            let context = Context {
                state: &state,
                window: None,
            };
            let fresh = serde_json::to_value(product_view(&context, &[Value::Null])).unwrap();
            released.wait();
            assert_eq!(fresh["ok"], false);
            assert_eq!(fresh["diagnostic"]["query_seq"], 2);
            assert_eq!(
                old.join().unwrap(),
                json!({"ok":true,"data":null,"stale":true,"query_seq":1})
            );
        });
        let notices =
            std::fs::read_to_string(state.info.data_root.join("r15a-notices.jsonl")).unwrap();
        assert_eq!(notices.lines().count(), 1);
        assert!(notices.contains("商品计划核对未完成"));
    }
    #[test]
    fn production_memory_allows_normal_validation_and_query_sequences() {
        let root = tempfile::tempdir().unwrap();
        let state = super::super::tests::isolated_state(root.path());
        let context = Context {
            state: &state,
            window: None,
        };
        for action in ["scan", "dual"] {
            let r = serde_json::to_value(lookup(
                &context,
                &[json!(action), json!({"owner":"100001"})],
            ))
            .unwrap();
            assert_ne!(r["diagnostic"]["code"], "dependency_not_ready");
            assert!(r["diagnostic"]["query_seq"].as_u64().is_some());
        }
        assert!(state.info.data_root.join("qianchuan").exists());
        assert!(!state.info.data_root.join("千川专用会话").exists());
        assert!(state.info.data_root.join("r15a-notices.jsonl").exists());
        assert!(!state.info.data_root.join("workbench.lock").exists());
        assert_eq!(state.registry.qianchuan.latest_reads().begin("lookup"), 3);
    }
    #[test]
    fn account_save_prunes_authors_and_uses_one_transaction() {
        let root = tempfile::tempdir().unwrap();
        let store = aixkom_store::Store::open(&root.path().join("qianchuan")).unwrap();
        let owner = json!("100001");
        assert_eq!(store.read_snapshot(|db|aixkom_qianchuan_library::load_accounts(&db,&owner)).unwrap(),json!([]));
        store.batch_transaction(|tx|tx.replace_preference(Some("lookup:100001"),Some("douyin_accounts"),r#"[{"id":"a","verified_name":true,"official_name":"原名"}]"#)).unwrap();
        save_accounts(&store, &owner, &json!([{"id":"a"},{"id":"b","verified_name":true,"official_name":"未核对"}])).unwrap();
        let restored=store.read_snapshot(|db|aixkom_qianchuan_library::load_accounts(&db,&owner)).unwrap();
        assert_eq!(restored[0]["official_name"],"原名");
        assert_eq!(restored[1]["verified_name"],false);
        store
            .batch_transaction(|tx| {
                tx.replace_preference(Some("lookup:100001"), Some("authors"), "[\"b\"]")?;
                Ok(())
            })
            .unwrap();
        save_accounts(&store, &owner, &json!([{"id":"B"},{"id":"c"}])).unwrap();
        assert_eq!(
            store
                .read_snapshot(|db| db.preference(Some("lookup:100001"), Some("authors")))
                .unwrap()
                .unwrap(),
            "[\"B\", \"c\"]"
        );
        assert!(save_accounts(&store, &owner, &json!([{"id":"c"},{"id":"C"}])).is_err());
        let saved = store
            .read_snapshot(|db| db.preference(Some("lookup:100001"), Some("douyin_accounts")))
            .unwrap()
            .unwrap();
        assert!(saved.contains("\"B\""));
    }
    #[test]
    fn primary_getter_does_not_initialize_engine_or_create_authorization_root() {
        let root = tempfile::tempdir().unwrap();
        let state = super::super::tests::isolated_state(root.path());
        let primary = state.registry.qianchuan_primary();
        assert_eq!(primary(), None);
        assert_eq!(primary(), None);
        assert!(!root.path().join("qianchuan").exists());
    }
    #[test]
    fn prepared_lookup_preserves_session_error_and_dual_validates_before_io() {
        struct RejectMemory;
        impl RelationMemory for RejectMemory {
            fn remember(&self, _: &Value, _: f64) -> Result<(), String> {
                panic!("no successful read may reach remember in this test")
            }
        }
        let root = tempfile::tempdir().unwrap();
        let mut state = super::super::tests::isolated_state(root.path());
        let store=aixkom_store::Store::open(&state.info.data_root.join("qianchuan")).unwrap();
        save_accounts(&store,&json!(""),&json!([{"id":"demo030"}])).unwrap();
        drop(store);
        state.registry.dedicated_reads.memory = Some(Arc::new(RejectMemory));
        let context = Context {
            state: &state,
            window: None,
        };
        let payload =
            json!({"account_ids":["demo030"],"product_ids":["100001"],"expected_account_id":""});
        let dual =
            serde_json::to_value(lookup(&context, &[json!("dual"), payload.clone()])).unwrap();
        assert!(text(&dual["error"]).contains("同步核对前请先确认投放户"));
        assert!(!root.path().join("workbench.lock").exists());
        assert!(!root.path().join("千川专用会话").exists());
        let scan = serde_json::to_value(lookup(&context, &[json!("scan"), payload])).unwrap();
        assert_eq!(scan["diagnostic"]["code"], "login_required");
        assert_eq!(scan["diagnostic"]["query_seq"], 2);
    }
}
