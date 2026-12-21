use super::*;
use crate::pages::unique;
#[derive(Clone)]
pub(super) struct Sources {
    pub catalog: Value,
    pub goods: Vec<Value>,
    pub source: &'static str,
    pub batches: Vec<Value>,
}
pub(super) fn sources(ctx: &Ctx, selected: Option<&[String]>) -> Result<Sources, Error> {
    let catalog = ctx.reader.catalog();
    let sheet = ctx.sheet.lock().unwrap().clone();
    let (source, goods) = if let Some(shop) = &ctx.shop {
        (
            "抖店接口在售商品",
            shop.catalog().map_err(|e| Error::local(&e))?,
        )
    } else if !sheet.is_empty() {
        (
            "导入的抖店在售清单",
            sheet
                .iter()
                .map(|(id, name)| json!({"id":id,"name":name}))
                .collect(),
        )
    } else {
        ("千川候选商品", catalog["items"].as_array().unwrap().clone())
    };
    let mut batches = Vec::new();
    for reader in std::iter::once(&ctx.reader).chain(&ctx.compare) {
        batches.push(reader.plan_inventory(selected, false, false)?);
    }
    Ok(Sources {
        catalog,
        goods,
        source,
        batches,
    })
}
pub(super) fn scan(ctx: &Ctx, p: &Value) -> Result<Value, Error> {
    // Host accepts the imported sheet under its existing LatestRead boundary.
    let mut source = sources(ctx, None)?;
    if let Some(supplied) = p.get("shop_products")
        && ctx.shop.is_none()
    {
        source.goods = crate::products(supplied)?
            .into_iter()
            .map(|(id, name)| json!({"id":id,"name":if name.is_empty(){id.clone()}else{name}}))
            .collect();
        source.source = if source.goods.is_empty() {
            "千川候选商品"
        } else {
            "导入的抖店在售清单"
        };
        if source.goods.is_empty() {
            source.goods = source.catalog["items"].as_array().unwrap().clone();
        }
    }
    inventory(ctx, None, &[], &[], &source)
}
pub(super) fn inventory(
    ctx: &Ctx,
    selected: Option<&[String]>,
    handles: &[String],
    actors: &[String],
    source: &Sources,
) -> Result<Value, Error> {
    let main = &source.batches[0];
    let primary: Vec<_> = main["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| !deleted(p))
        .cloned()
        .collect();
    let mut deleted_ids = main["deleted_items"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| p["id"].clone())
        .collect::<Vec<_>>();
    deleted_ids.extend(
        main["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| deleted(p))
            .map(|p| p["id"].clone()),
    );
    if !deleted_ids.is_empty() {
        ctx.store
            .batch_transaction(|tx| {
                for id in &deleted_ids {
                    if !primary.iter().any(|p| p["id"] == *id) {
                        tx.delete_api_plan(Some(ctx.advertiser()), id.as_str())?;
                    }
                }
                Ok(())
            })
            .map_err(db_error)?;
    }
    ctx.store
        .batch_transaction(|tx| {
            let mut names: HashMap<&str, Vec<&Value>> = HashMap::new();
            for p in &primary {
                names
                    .entry(p["name"].as_str().unwrap())
                    .or_default()
                    .push(p);
            }
            for entries in names.values() {
                if entries.len() != 1 {
                    continue;
                }
                let p = entries[0];
                let Some(products) = p["products"].as_array().filter(|p| p.len() == 1) else {
                    continue;
                };
                let pid = products[0].as_str().unwrap();
                let name = p["name"].as_str().unwrap();
                let plan = p["id"].as_str().unwrap();
                confirm(tx, ctx.advertiser(), pid, name, plan, "", true)?;
                if p["detail_complete"] == true && truthy(&p["accounts"]) {
                    let mut accounts = p["accounts"].as_array().unwrap().clone();
                    accounts.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
                    confirm(
                        tx,
                        ctx.advertiser(),
                        pid,
                        name,
                        plan,
                        &dumps(&json!(accounts)),
                        true,
                    )?;
                }
            }
            Ok(())
        })
        .map_err(db_error)?;
    let (local, groups) = ctx
        .store
        .read_snapshot(|db| {
            Ok((
                db.creations(Some(ctx.advertiser()))?,
                db.api_plan_groups(Some(ctx.advertiser()))?,
            ))
        })
        .map_err(db_error)?;
    let mut warnings = source.catalog["warnings"].clone();
    for (i, batch) in source.batches.iter().enumerate() {
        let aid = if i == 0 {
            ctx.advertiser()
        } else {
            &ctx.compare[i - 1].advertiser
        };
        for msg in batch["warnings"].as_array().unwrap() {
            unique(
                &mut warnings,
                json!(format!("{aid} · {}", msg.as_str().unwrap())),
            );
        }
    }
    let all: Vec<_> = source
        .batches
        .iter()
        .flat_map(|b| b["items"].as_array().unwrap())
        .filter(|p| !deleted(p))
        .collect();
    let candidates = source.catalog["items"].as_array().unwrap();
    let universe = if handles.is_empty() {
        Vec::new()
    } else {
        registered(ctx, handles)?
    };
    let mut items = Vec::new();
    for good in &source.goods {
        let pid = good["id"].as_str().unwrap();
        if selected.is_some_and(|s| !s.iter().any(|s| s == pid)) {
            continue;
        }
        let plans: Vec<_> = all
            .iter()
            .filter(|p| p["products"].as_array().unwrap().contains(&json!(pid)))
            .copied()
            .collect();
        let rec = local.iter().find(|r| cell(&r.product) == pid);
        let actions: Vec<_> = if !actors.is_empty() || !handles.is_empty() {
            source
                .batches
                .iter()
                .map(|b| {
                    decision(
                        b,
                        pid,
                        if !actors.is_empty() { actors } else { handles },
                        !actors.is_empty(),
                        &universe,
                    )
                })
                .collect()
        } else {
            Vec::new()
        };
        let other = rec
            .filter(|r| {
                !actions.is_empty()
                    && actions.iter().all(|a| *a == "new")
                    && matches!(string(&r.stage).as_str(), "created" | "paused")
                    && primary.iter().any(|p| {
                        p["id"] == cell(&r.plan)
                            && p["products"].as_array().unwrap().contains(&json!(pid))
                    })
            })
            .map(|r| cell(&r.plan));
        let (mut status, mut reason) = (
            "missing".to_owned(),
            "所查账户未见该商品的商品计划".to_owned(),
        );
        let blocked = ["skip", "repair", "review"]
            .into_iter()
            .find(|k| actions.contains(k));
        if let Some(blocked) = blocked {
            status = if blocked == "review" {
                "review"
            } else {
                "covered"
            }
            .into();
            reason = action_reason(blocked).into();
        } else if actions.is_empty()
            && plans.iter().any(|p| {
                p["coverage"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["product_id"] == pid && r["mall"] == true)
            })
        {
            status = "covered".into();
            reason = "已有覆盖商城的计划（含暂停计划）".into();
        } else if let Some(rec) = rec.filter(|_| other.is_none()) {
            status = if truthy(&cell(&rec.plan)) {
                "covered"
            } else {
                "review"
            }
            .into();
            reason = match string(&rec.stage).as_str() {
                "pending" => "上次创建回执待核实，请核对后台计划",
                "pending_named" => "上次创建回执待核实，请按商品 ID 和计划名核对官方记录",
                "pause_pending" => "计划已建，暂停待完成",
                "paused" => "已建，因无可选主页视频已暂停",
                _ => "本工具已创建计划",
            }
            .into();
            if truthy(&cell(&rec.plan)) && plans.is_empty() && main["complete"] == true {
                status = "review".into();
                reason = "已记录计划 ID，当前查询未返回该计划，请核实后台状态".into();
            }
        } else if actions.is_empty() && !plans.is_empty() {
            status = "review".into();
            reason = "已存在商品计划，需核对商城资格、账号或全域占用".into();
        } else if source.catalog["complete"] != true
            || actions.is_empty() && source.batches.iter().any(|b| b["complete"] != true)
        {
            status = "review".into();
            reason = "商品或计划列表未读全".into();
        } else if let Some(candidate) = candidates.iter().find(|c| c["id"] == pid) {
            if candidate["eligible"] == false
                || truthy(&candidate["reasons"])
                || candidate["stock"] == 0
            {
                status = "review".into();
                reason = "商品库存为零或平台返回了商品不可投原因".into();
            } else if !candidate["channel_id"].is_null()
                && candidate["channel_id"] != ""
                && candidate["channel_id"] != "0"
                && candidate["channel_id"] != 0
                || truthy(&candidate["is_channel"])
            {
                status = "review".into();
                reason = "渠道商品需核对主品和投放账号".into();
            } else if actions.is_empty() && all.iter().any(|p| truthy(&p["whole_shop"])) {
                status = "review".into();
                reason = "存在全店托管计划，需核对该商品实际覆盖".into();
            } else if !actions.is_empty() {
                reason = "已按商品 ID 核实所选抖音号均未建计划".into();
            } else {
                for (i, batch) in source.batches.iter().enumerate() {
                    if batch["history_complete"] == true {
                        continue;
                    }
                    let reader = if i == 0 {
                        &ctx.reader
                    } else {
                        &ctx.compare[i - 1]
                    };
                    match reader.accounts(pid) {
                        Err(e) => {
                            status = "review".into();
                            reason =
                                format!("{} 商品占用读取失败。{}", reader.advertiser, e.message);
                            break;
                        }
                        Ok(bound) => {
                            let known: Vec<_> = bound["items"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .filter(|a| a["authorized"] != false)
                                .collect();
                            if bound["complete"] != true
                                || known.is_empty()
                                || known.iter().any(|a| {
                                    a["occupied"] != false
                                        || a["limited"] == true
                                        || truthy(&a["reasons"])
                                })
                            {
                                status = "review".into();
                                reason =
                                    format!("{} 当前计划占用不为空或无法核实", reader.advertiser);
                                break;
                            }
                        }
                    }
                }
                if status == "missing" {
                    reason = "在所查广告账户内未发现计划或已授权抖音号占用".into();
                }
            }
        } else {
            status = "review".into();
            reason = "店铺在售清单内，当前广告账户未返回可选商品".into();
        }
        let mut ids = json!([]);
        for plan in &plans {
            unique(&mut ids, plan["id"].clone());
        }
        if let Some(rec) = rec.filter(|r| truthy(&cell(&r.plan))) {
            unique(&mut ids, cell(&rec.plan));
        }
        for group in groups.iter().filter(|g| cell(&g.product) == pid) {
            if !actors.is_empty() {
                let raw = decoded(&group.actors, Value::Null);
                let listed = raw
                    .as_array()
                    .ok_or_else(|| Error::local("本机账号分组记录无效。"))?;
                if !actors.iter().any(|a| listed.contains(&json!(a))) {
                    continue;
                }
            }
            if truthy(&cell(&group.plan)) {
                unique(&mut ids, cell(&group.plan));
            }
            if status == "missing" {
                let has = truthy(&cell(&group.plan));
                status = if has { "covered" } else { "review" }.into();
                reason = if has {
                    "所选抖音号已有本机创建回执"
                } else {
                    "所选抖音号的上次提交待核实"
                }
                .into();
            }
        }
        let mut row = json!({"id":pid,"name":if truthy(&good["name"]){good["name"].clone()}else{json!(pid)},"status":status,"reason":reason,"plan_ids":ids});
        if let Some(other) = other {
            row["verified_other_plan"] = other;
        }
        items.push(row);
    }
    let mut pending: Vec<(Value, Value)> = Vec::new();
    for (plan, name, stage) in local
        .iter()
        .map(|r| (&r.plan, &r.name, &r.stage))
        .chain(groups.iter().map(|r| (&r.plan, &r.name, &r.stage)))
    {
        if cell(stage) == "pause_pending" && truthy(&cell(plan)) {
            let id = cell(plan);
            if let Some(row) = pending.iter_mut().find(|(p, _)| *p == id) {
                row.1 = cell(name);
            } else {
                pending.push((id, cell(name)));
            }
        }
    }
    let mut shown = Vec::new();
    if actors.is_empty() {
        for plan in primary {
            let mut row = plan.clone();
            let unlock = if truthy(&row["roi"]) {
                let bound = observe(ctx, &row)?.max(writer::modified_at(&row));
                if bound != 0. { bound + 3600. } else { 0. }
            } else {
                0.
            };
            row["unlock_at"] = json!(unlock);
            row["remaining_seconds"] = json!((unlock - ctx.action_now()).ceil().max(0.));
            row["pause_pending"] = json!(pending.iter().any(|(id, _)| *id == row["id"]));
            shown.push(row);
        }
    }
    for (id, name) in pending {
        if !shown.iter().any(|r| r["id"] == id) {
            shown.push(json!({"id":id,"name":name,"status":"暂停待处理","pause_pending":true,"roi":null,"budget":null,"remaining_seconds":0,"unlock_at":0}));
        }
    }
    Ok(
        json!({"items":items,"plans":shown,"warnings":warnings,"scope":format!("{} · 主投账户 {} · 已核对 {} 个账户",source.source,ctx.advertiser(),source.batches.len())}),
    )
}
fn deleted(p: &Value) -> bool {
    matches!(p["status"].as_str(), Some("DELETE" | "DELETED"))
}
pub(super) fn action_reason(action: &str) -> &'static str {
    match action {
        "skip" => "所选抖音号均已在该商品的计划中",
        "repair" => "该商品已有一个店铺号投放，请在原投放户的「处理补号」中添加缺少的抖音号",
        _ => "商品与所选抖音号的计划关系尚未读全",
    }
}
// Port of _authorized_snapshot/_evidence/plan_action for the API planning decision.
pub(super) fn decision(
    batch: &Value,
    pid: &str,
    selected: &[String],
    use_ids: bool,
    registered: &[Value],
) -> &'static str {
    let complete = batch
        .get("index_complete")
        .map(|v| *v == true)
        .unwrap_or(batch["complete"] == true && batch["history_complete"] == true);
    let related: Vec<_> = batch["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| !deleted(p) && !matches!(p["opt_status"].as_str(), Some("DELETE" | "DELETED")))
        .filter(|p| {
            let exact = p["detail_complete"] == true && !truthy(&p["whole_shop"]);
            if exact {
                p["products"].as_array().unwrap().contains(&json!(pid))
            } else {
                p.get("lookup_product_ids")
                    .is_none_or(|v| v.as_array().is_some_and(|a| a.contains(&json!(pid))))
            }
        })
        .collect();
    let norm = |s: &str| s.split_whitespace().collect::<String>().to_lowercase();
    let mut names: HashMap<String, HashSet<String>> = HashMap::new();
    for a in registered {
        if a["verified_name"] == true {
            names
                .entry(norm(a["official_name"].as_str().unwrap_or("")))
                .or_default()
                .insert(a["id"].as_str().unwrap_or("").to_ascii_lowercase());
        }
    }
    for p in batch["items"].as_array().unwrap() {
        for a in p["account_profiles"]
            .as_object()
            .into_iter()
            .flat_map(|o| o.values())
        {
            if let (Some(name), Some(handle)) = (
                a["name"].as_str(),
                a["handle"].as_str().filter(|s| !s.is_empty()),
            ) {
                names
                    .entry(norm(name))
                    .or_default()
                    .insert(handle.trim().trim_start_matches('@').to_ascii_lowercase());
            }
        }
    }
    let current = |p: &Value| {
        p["status"] != "TIME_DONE"
            && (matches!(
                p["status"].as_str(),
                Some("DISABLE" | "ENABLE" | "DELIVERY_OK" | "AUDIT" | "NO_SCHEDULE")
            ) || matches!(p["opt_status"].as_str(), Some("ENABLE" | "DISABLE")))
    };
    let listed = related.iter().any(|p| {
        current(p)
            && p["id"].as_str().is_some_and(|s| s.len() >= 6)
            && p["products"].as_array().unwrap().contains(&json!(pid))
    });
    let product_uncertain = !complete
        || related
            .iter()
            .any(|p| !current(p) || p["detail_complete"] != true || truthy(&p["whole_shop"]));
    let classify = |handle: &str| -> &'static str {
        let mut uncertain = false;
        let mut hit = false;
        for p in &related {
            let exact = p["detail_complete"] == true && !truthy(&p["whole_shop"]);
            let accounts = p["accounts"].as_array().unwrap();
            let products = p["products"].as_array().unwrap();
            let matches = |id: &str| -> Option<bool> {
                if use_ids {
                    return Some(id == handle);
                }
                let a = &p["account_profiles"][id];
                if let Some(h) = a["handle"].as_str().filter(|s| !s.is_empty()) {
                    return Some(
                        h.trim()
                            .trim_start_matches('@')
                            .eq_ignore_ascii_case(handle),
                    );
                }
                let name = norm(a["name"].as_str()?);
                if names.get(&name)?.len() != 1 {
                    return None;
                }
                let target = registered.iter().find(|a| {
                    a["id"]
                        .as_str()
                        .is_some_and(|id| id.eq_ignore_ascii_case(handle))
                })?;
                if target["verified_name"] != true
                    || !registered.iter().any(|a| {
                        a["verified_name"] == true
                            && norm(a["official_name"].as_str().unwrap_or("")) == name
                    })
                {
                    return None;
                }
                Some(norm(target["official_name"].as_str().unwrap_or("")) == name)
            };
            let pairs: Vec<_> = p["coverage"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| truthy(&r["account_id"]))
                .collect();
            let paired: Vec<_> = pairs
                .iter()
                .filter(|r| r["product_id"] == pid)
                .map(|r| matches(r["account_id"].as_str().unwrap()))
                .collect();
            if paired.contains(&Some(true)) {
                if current(p) && p["id"].as_str().is_some_and(|s| s.len() >= 6) {
                    hit = true;
                } else {
                    uncertain = true;
                }
                continue;
            }
            if paired.contains(&None) {
                uncertain = true;
                continue;
            }
            let explicit = exact
                && !pairs.is_empty()
                && (products.len() == 1 || accounts.len() == 1)
                && pairs.iter().all(|r| {
                    use_ids
                        || p["account_profiles"]
                            .get(r["account_id"].as_str().unwrap())
                            .is_some()
                })
                && (!use_ids
                    || products.iter().all(|pid| {
                        accounts.iter().all(|aid| {
                            pairs
                                .iter()
                                .any(|r| r["product_id"] == *pid && r["account_id"] == *aid)
                        })
                    }));
            if explicit
                || exact
                    && !accounts.is_empty()
                    && accounts
                        .iter()
                        .all(|a| matches(a.as_str().unwrap()) == Some(false))
            {
                continue;
            }
            uncertain = true;
        }
        if hit {
            "covered"
        } else if uncertain
            || !complete
            || batch["changed_product_ids"]
                .as_array()
                .is_some_and(|a| a.contains(&json!(pid)))
        {
            "review"
        } else {
            "missing"
        }
    };
    let states: Vec<_> = selected.iter().map(|s| classify(s)).collect();
    if states.is_empty() || states.contains(&"review") {
        return "review";
    }
    if states.contains(&"covered") {
        return if states.contains(&"missing") {
            "repair"
        } else {
            "skip"
        };
    }
    if use_ids && listed {
        return "new";
    }
    let others: Vec<_> = registered
        .iter()
        .filter_map(|a| a["id"].as_str())
        .filter(|a| !selected.iter().any(|s| s.eq_ignore_ascii_case(a)))
        .collect();
    if others.iter().any(|h| classify(h) == "covered") {
        return "repair";
    }
    if !listed && !product_uncertain {
        return "new";
    }
    if listed
        && !registered.is_empty()
        && registered
            .iter()
            .all(|a| a["id"].as_str().is_some_and(|h| classify(h) == "missing"))
        && selected
            .iter()
            .all(|s| registered.iter().any(|a| a["id"] == *s))
    {
        return "new";
    }
    "review"
}
