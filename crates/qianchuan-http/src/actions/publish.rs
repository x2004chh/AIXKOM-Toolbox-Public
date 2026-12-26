use super::inventory::{self, Sources};
use super::*;
type Target = (String, String, Vec<String>);
fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}
fn held(db: &ReadSnapshot<'_>, account: &str) -> aixkom_store::Result<HashSet<String>> {
    Ok(db
        .unresolved_creation_rows(account)?
        .iter()
        .map(|r| string(&r.product))
        .collect())
}
fn web_conflicts(
    db: &ReadSnapshot<'_>,
    account: &str,
    pid: &str,
    selected: &Value,
) -> aixkom_store::Result<bool> {
    let evidence = db.workbench_creation_evidence(account, pid, None)?;
    let wanted = qianchuan_domain::handles(selected);
    let overlap = |previous: &Value| {
        qianchuan_domain::overlap(&wanted, previous)
            .map(|v| truthy(&v))
            .map_err(|_| aixkom_store::Error::Invalid("invalid handles"))
    };
    for row in evidence.items {
        let previous = if row.handles == SqlCell::Null {
            let cfg = decoded(&row.config, json!({}));
            if truthy(&cfg["product_accounts"][pid]) {
                cfg["product_accounts"][pid].clone()
            } else {
                cfg["account_ids"].clone()
            }
        } else {
            let handles = decoded(&row.handles, json!([]));
            if truthy(&handles) {
                handles
            } else {
                decoded(&row.targets, json!([]))
            }
        };
        if overlap(&previous)? {
            return Ok(true);
        }
    }
    for raw in evidence.loose_authors {
        if overlap(&decoded(&raw, json!([])))? {
            return Ok(true);
        }
    }
    Ok(false)
}
fn row_handles(options: &Value, actors: &[String]) -> Vec<String> {
    if truthy(&options["handle_by_id"]) {
        actors
            .iter()
            .filter_map(|a| options["handle_by_id"][a].as_str().map(str::to_owned))
            .collect()
    } else {
        strings(&options["lookup_handles"])
    }
}
fn build_row(
    ctx: &Ctx,
    item: &Value,
    actors: &[String],
    options: &Value,
) -> Result<(Value, Value), Error> {
    let pid = item["id"].as_str().unwrap();
    let mut row = json!({"id":pid,"name":item["name"],"action":"skip","reason":item["reason"],"accounts":actors,"videos":0});
    if item["status"] != "missing" {
        return Ok((row, json!({})));
    }
    if ctx
        .store
        .read_snapshot(|db| held(db, ctx.advertiser()))
        .map_err(db_error)?
        .contains(pid)
    {
        row["reason"] = json!("同商品已有待核实的提交回执，核对原回执后再处理其他分组");
        return Ok((row, json!({})));
    }
    let roster = if let Some(rows) = options.get("candidate_roster") {
        rows.as_array().cloned().unwrap_or_default()
    } else {
        full(&ctx.reader.accounts(pid)?, "可投抖音号")?
    };
    let eligible: HashMap<_, _> = actors
        .iter()
        .filter_map(|aid| {
            let records: Vec<_> = roster.iter().filter(|r| r["id"] == *aid).collect();
            if records.len() == 1 && crate::roster::eligibility(records[0]) == Some(true) {
                Some((aid, records[0]))
            } else {
                None
            }
        })
        .collect();
    for aid in actors {
        if eligible.contains_key(aid) {
            continue;
        }
        let records: Vec<_> = roster.iter().filter(|r| r["id"] == *aid).collect();
        let label = options["handle_by_id"][aid].as_str().unwrap_or(aid);
        row["reason"] = if records.len() != 1 {
            json!(format!(
                "{label} · 千川返回本商品对应的账号记录 {} 条，请重新核对选号",
                records.len()
            ))
        } else {
            let a = records[0];
            let mut reasons = Vec::new();
            for (flag, text) in [
                (a["authorized"] == false, "未获授权"),
                (a["occupied"] == true, "已有投放占用"),
                (a["limited"] == true, "有投放限制"),
            ] {
                if flag {
                    reasons.push(text.to_owned());
                }
            }
            reasons.extend(strings(&a["reasons"]));
            let explanation = if reasons.is_empty() {
                if a["eligible"] == false {
                    "千川标记本款不可投"
                } else {
                    "千川尚未确认本款可投资格"
                }
                .into()
            } else {
                reasons.join("、")
            };
            json!(format!(
                "{} · {explanation}",
                a["show_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(label)
            ))
        };
        return Ok((row, json!({})));
    }
    if !actors.iter().any(|a| eligible[a]["mall"] == true) {
        row["reason"] = json!(if actors.iter().all(|a| eligible[a]["mall"] == false) {
            "本组抖音号均未获得本款的商城可投资格"
        } else {
            "千川尚未确认本组抖音号的商城可投资格"
        });
        return Ok((row, json!({})));
    }
    row["public_handles"] = qianchuan_domain::verified_api_handles(
        &roster,
        &actors.iter().map(|a| json!(a)).collect::<Vec<_>>(),
    );
    let expected = row_handles(options, actors);
    if !expected.is_empty()
        && strings(&row["public_handles"])
            .iter()
            .map(|s| s.to_ascii_lowercase())
            .collect::<Vec<_>>()
            != expected
                .iter()
                .map(|s| s.to_ascii_lowercase())
                .collect::<Vec<_>>()
    {
        row["reason"] = json!("本款授权列表中的公开抖音号与所选账号未能唯一对应，请核对选号");
        return Ok((row, json!({})));
    }
    if ctx
        .store
        .read_snapshot(|db| web_conflicts(db, ctx.advertiser(), pid, &row["public_handles"]))
        .map_err(db_error)?
    {
        row["reason"] = json!("网页登录已登记同款相关抖音号的发布，请先核对该批回执");
        return Ok((row, json!({})));
    }
    let mut videos = json!({});
    let mut count = 0;
    if options["include_videos"] == true || options["pause_when_empty"] == true {
        for aid in actors {
            let mut selected = Vec::new();
            for v in full(&ctx.reader.videos(pid, aid)?, "主页视频")? {
                let id = identifier(&v["id"])?;
                if !selected.contains(&id) {
                    selected.push(id);
                }
            }
            count += selected.len();
            videos[aid] = json!(selected);
        }
    }
    let pause = options["pause_when_empty"] == true && count == 0;
    row["videos"] = json!(count);
    row["action"] = json!(if pause { "pause" } else { "active" });
    row["reason"] = json!(if pause {
        "所选号均无该商品的可选主页视频"
    } else {
        "建后保持开启"
    });
    Ok((
        row,
        if options["include_videos"] == true {
            videos
        } else {
            json!({})
        },
    ))
}
fn planning(
    ctx: &Ctx,
    targets: &[Target],
    options: &Value,
) -> Result<HashMap<(String, Vec<String>), Value>, Error> {
    let mut products = targets.iter().map(|t| t.0.clone()).collect::<Vec<_>>();
    products.sort();
    products.dedup();
    let grouped = options["grouped"] == true;
    let handles = strings(&options["lookup_handles"]);
    let source = inventory::sources(
        ctx,
        if grouped || !handles.is_empty() {
            Some(&products)
        } else {
            None
        },
    )?;
    let mut rows = HashMap::new();
    if !grouped {
        let answer = inventory::inventory(ctx, Some(&products), &handles, &[], &source)?;
        for (pid, _, actors) in targets {
            if let Some(row) = answer["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["id"] == *pid)
            {
                rows.insert((pid.clone(), actors.clone()), row.clone());
            }
        }
    } else {
        let mut groups: Vec<(Vec<String>, Vec<String>)> = Vec::new();
        for (pid, _, actors) in targets {
            if let Some((_, products)) = groups.iter_mut().find(|(a, _)| a == actors) {
                if !products.contains(pid) {
                    products.push(pid.clone());
                }
            } else {
                groups.push((actors.clone(), vec![pid.clone()]));
            }
        }
        for (actors, products) in groups {
            let answer = inventory::inventory(ctx, Some(&products), &[], &actors, &source)?;
            for row in answer["items"].as_array().unwrap() {
                rows.insert(
                    (row["id"].as_str().unwrap().into(), actors.clone()),
                    row.clone(),
                );
            }
        }
    }
    Ok(rows)
}
struct NamingClock(f64);
impl qianchuan_domain::Clock for NamingClock {
    fn now(&self) -> f64 {
        self.0
    }
}
pub(super) fn preview(ctx: &Ctx, state: &mut State, p: &Value) -> Result<Value, Error> {
    let pids = ids(&p["product_ids"])?;
    let aids = ids(&p["account_ids"])?;
    if pids.is_empty() || !(1..=30).contains(&aids.len()) {
        return Err(Error::local("请选择商品及 1 至 30 个已授权抖音号。"));
    }
    let independent = qianchuan_domain::validate_independent(
        &aids,
        p.get("independent_account_ids").unwrap_or(&json!([])),
    )
    .map_err(rule_error)?;
    let independent = strings(&independent);
    let mut options = json!({"commission":p["commission"]==true,"aigc":p["aigc"]==true,"include_videos":p["include_videos"]==true,"pause_when_empty":p["pause_when_empty"]==true,"grouped":!independent.is_empty()});
    if let Some(handles) = p.get("lookup_handles") {
        let handles = strings(handles);
        let universe = registered(ctx, &[])?;
        if handles.is_empty()
            || handles.iter().any(|h| {
                !universe.iter().any(|r| {
                    r["id"]
                        .as_str()
                        .is_some_and(|id| id.eq_ignore_ascii_case(h))
                })
            })
        {
            return Err(Error::local("请勾选需要查询的抖音号。"));
        }
        let checked = universe
            .iter()
            .filter(|r| {
                handles.iter().any(|h| {
                    r["id"]
                        .as_str()
                        .is_some_and(|id| id.eq_ignore_ascii_case(h))
                })
            })
            .count();
        if handles.is_empty() || checked == 0 {
            return Err(Error::local("请勾选需要查询的抖音号。"));
        }
        if handles.len() != aids.len() || checked != aids.len() {
            return Err(Error::local("计划核对的抖音号与所选授权账号数量不一致。"));
        }
        options["lookup_handles"] = json!(handles);
        options["handle_by_id"] = Value::Object(
            aids.iter()
                .zip(&handles)
                .map(|(id, h)| (id.clone(), json!(h)))
                .collect(),
        );
    }
    options["roi"] = json!(amount(&p["roi"], "ROI")?);
    options["budget"] = json!(amount(&p["budget"], "预算")?);
    for k in ["start_date", "end_date"] {
        if truthy(&p[k]) {
            options[k] = p[k].clone();
        }
    }
    writer::schedule(&options, ctx.action_now()).map_err(|e| Error::local(&e.message))?;
    let mut names = HashMap::new();
    if let Some(naming) = p.get("naming") {
        let answer = qianchuan_domain::names::preview_names(naming, &NamingClock(ctx.action_now()))
            .map_err(rule_error)?;
        for row in answer["rows"].as_array().unwrap() {
            names.insert(row["product_id"].as_str().unwrap().to_owned(), row.clone());
        }
        if names.len() != pids.len() || !pids.iter().all(|pid| names.contains_key(pid)) {
            return Err(Error::local("名称预览与所选商品不一致，请重新核对。"));
        }
    }
    let empty = json!({});
    let per = p
        .get("product_target_accounts")
        .unwrap_or(&empty)
        .as_object()
        .filter(|o| o.keys().all(|k| pids.contains(k)))
        .ok_or_else(|| Error::local("各款的目标账号与本批商品不一致。"))?;
    let mut targets = Vec::new();
    for pid in &pids {
        let actors = if let Some(requested) = per.get(pid) {
            strings(&qianchuan_domain::validate_independent(&aids, requested).map_err(rule_error)?)
        } else {
            aids.clone()
        };
        for group in qianchuan_domain::plan_groups(&actors, &independent)
            .as_array()
            .unwrap()
        {
            targets.push((
                pid.clone(),
                group[0].as_str().unwrap().to_owned(),
                strings(&group[1]),
            ));
        }
    }
    if targets.is_empty() {
        return Err(Error::local("这些商品本次需创建的抖音号都已取消勾选。"));
    }
    let held = ctx
        .store
        .read_snapshot(|db| held(db, ctx.advertiser()))
        .map_err(db_error)?;
    let available = targets
        .iter()
        .filter(|t| !held.contains(&t.0))
        .cloned()
        .collect::<Vec<_>>();
    let inventory = if available.is_empty() {
        HashMap::new()
    } else {
        planning(ctx, &available, &options)?
    };
    let mut rows = Vec::new();
    let mut materials = Vec::new();
    let mut rosters = HashMap::new();
    for (pid, kind, actors) in targets {
        let mut item = inventory
            .get(&(pid.clone(), actors.clone()))
            .cloned()
            .unwrap_or(
                json!({"id":pid,"name":pid,"status":"review","reason":"商品已不在当前清单"}),
            );
        if held.contains(&pid) {
            item["status"] = json!("review");
            item["reason"] = json!("同商品已有待核实的提交回执，核对原回执后再处理其他分组");
        }
        let mut row_options = options.clone();
        let result = (|| {
            if options["grouped"] == true && item["status"] == "missing" {
                let roster = rosters.entry(pid.clone()).or_insert_with(|| {
                    ctx.reader
                        .accounts(&pid)
                        .unwrap_or_else(|e| json!({"complete":false,"warnings":[e.message]}))
                });
                row_options["candidate_roster"] = json!(full(roster, "可投抖音号")?);
            }
            build_row(ctx, &item, &actors, &row_options)
        })();
        let (mut row,vids)=result.unwrap_or_else(|e|(json!({"id":pid,"name":item["name"],"action":"skip","reason":e.message,"accounts":actors,"videos":0}),json!({})));
        row["group_kind"] = json!(kind);
        let labels = actors
            .iter()
            .map(|a| {
                options["handle_by_id"][a]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| {
                        row_options["candidate_roster"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .find(|r| r["id"] == *a)
                            .and_then(|r| r["show_id"].as_str())
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                    })
                    .unwrap_or(a.clone())
            })
            .collect::<Vec<_>>();
        row["account_labels"] = json!(labels);
        if let Some(name) = names.get(&pid) {
            match qianchuan_domain::group_plan_name(
                name["plan_name"].as_str().unwrap_or(""),
                &actors,
                &kind,
                labels.first().map(String::as_str),
            ) {
                Ok(value) => row["plan_name"] = value,
                Err(e) => {
                    row["action"] = json!("skip");
                    row["reason"] = json!(rule_error(e).message);
                }
            }
            if name["status"] != "ready" {
                row["action"] = json!("skip");
                row["reason"] = name["reason"].clone();
            }
        }
        rows.push(row);
        materials.push(json!({"id":pid,"actors":actors,"videos":vids}));
    }
    let total = rows.iter().filter(|r| r["action"] == "active").count() as f64
        * options["budget"].as_f64().unwrap();
    let created = rows.iter().filter(|r| r["action"] != "skip").count() as f64
        * options["budget"].as_f64().unwrap();
    let ticket = state.ticket("create", json!([rows, materials, options]));
    Ok(
        json!({"preview_id":ticket,"rows":rows,"daily_total":(total*100.).round_ties_even()/100.,"created_daily_total":(created*100.).round_ties_even()/100.}),
    )
}
pub(super) fn reserve(
    tx: &BatchWrite<'_>,
    account: &str,
    row: &Value,
    name: &str,
    item: &Value,
    grouped: bool,
    handles: &Value,
) -> aixkom_store::Result<String> {
    let pid = row["id"].as_str().unwrap();
    let actors = strings(&row["accounts"]);
    if tx
        .read()
        .excluded_ids()?
        .iter()
        .any(|id| id.as_deref() == Some(pid))
    {
        return Ok("该商品已加入排除清单".into());
    }
    if held(&tx.read(), account)?.contains(pid) {
        return Ok("同商品已有待核实的提交回执，请先核对，其他商品可继续处理".into());
    }
    if web_conflicts(&tx.read(), account, pid, handles)? {
        return Ok("网页登录刚登记了同款相关抖音号的发布，请先核对该批回执".into());
    }
    for prior in tx.read().api_group_actors(account, pid)? {
        let previous: Vec<String> = serde_json::from_str(&string(&prior))?;
        if !grouped || actors.iter().any(|a| previous.contains(a)) {
            return Ok("该商品已有相关抖音号的提交记录，请核对回执".into());
        }
    }
    let prior = item["verified_other_plan"].as_str();
    let stage = if truthy(&row["plan_name"]) {
        "pending_named"
    } else {
        "pending"
    };
    let pause = SqlCell::Integer(i64::from(row["action"] == "pause"));
    let mut sorted = actors.clone();
    sorted.sort();
    let actors = if grouped {
        dumps(&json!(sorted))
    } else {
        String::new()
    };
    if grouped {
        if let Some(old) = tx.read().api_creation(Some(account), Some(pid))?
            && (!matches!(string(&old.stage).as_str(), "created" | "paused")
                || cell(&old.plan).as_str() != prior)
        {
            return Ok("本款另有创建记录，请核对上次回执".into());
        }
        tx.insert_api_group(&ApiPlanGroupRow {
            account: text(account),
            product: text(pid),
            actors: text(&actors),
            name: text(name),
            plan: SqlCell::Null,
            stage: text(stage),
            pause,
        })?;
    } else {
        if let Some(prior) = prior.filter(|s| !s.is_empty()) {
            tx.archive_api_creation(account, pid, prior)?;
        }
        if tx.insert_api_creation(&CreationRow {
            account: text(account),
            product: text(pid),
            name: text(name),
            plan: SqlCell::Null,
            stage: text(stage),
            pause,
        })? == 0
        {
            return Ok("该商品的创建记录已存在，请刷新".into());
        }
    }
    tx.replace_api_scope(&ApiScopeRow {
        account: text(account),
        product: text(pid),
        actors: text(&actors),
        name: text(name),
        plan: text(""),
        handles: text(&dumps(handles)),
    })?;
    Ok(String::new())
}
fn final_group(ctx: &Ctx, pid: &str, actors: &[String], catalog: &Sources) -> Result<Value, Error> {
    let mut source = catalog.clone();
    source.batches.clear();
    for reader in std::iter::once(&ctx.reader).chain(&ctx.compare) {
        let page = reader.plan_inventory(Some(&[pid.into()]), true, true)?;
        if page["rate_limited"] == true {
            return Ok(
                json!({"status":"review","reason":"千川计划查询已限流，本轮剩余计划暂缓提交","rate_limited":true}),
            );
        }
        if truthy(&page["exact_search_error"]) || page["complete"] != true {
            return Ok(
                json!({"status":"review","reason":if truthy(&page["exact_search_error"]){page["exact_search_error"].clone()}else{json!("本款计划未能读全，请稍后核对这一组")}}),
            );
        }
        source.batches.push(page);
    }
    let answer = inventory::inventory(ctx, Some(&[pid.into()]), &[], actors, &source)?;
    Ok(answer["items"]
        .as_array()
        .unwrap()
        .first()
        .cloned()
        .unwrap_or(json!({"status":"review","reason":"商品已不在当前清单"})))
}
pub(super) fn publish(ctx: &Ctx, state: &mut State, p: &Value) -> Result<Value, Error> {
    let ticket = state.consume(p, "create")?;
    let rows = ticket[0].as_array().unwrap();
    let materials = ticket[1].as_array().unwrap();
    let options = &ticket[2];
    let grouped = options["grouped"] == true;
    let pending: Vec<Target> = rows
        .iter()
        .filter(|r| r["action"] != "skip")
        .map(|r| {
            (
                r["id"].as_str().unwrap().into(),
                r["group_kind"].as_str().unwrap().into(),
                strings(&r["accounts"]),
            )
        })
        .collect();
    // The grouped preflight reads only the catalog, never an additional plans inventory.
    let catalog = if !pending.is_empty() && grouped {
        let catalog = ctx.reader.catalog();
        let sheet = ctx.sheet.lock().unwrap().clone();
        let goods = if let Some(shop) = &ctx.shop {
            shop.catalog().map_err(|e| Error::local(&e))?
        } else if !sheet.is_empty() {
            sheet
                .iter()
                .map(|(id, name)| json!({"id":id,"name":name}))
                .collect()
        } else {
            catalog["items"].as_array().unwrap().clone()
        };
        Some(Sources {
            catalog,
            goods,
            source: if ctx.shop.is_some() {
                "抖店接口在售商品"
            } else if !sheet.is_empty() {
                "导入的抖店在售清单"
            } else {
                "千川候选商品"
            },
            batches: Vec::new(),
        })
    } else {
        None
    };
    let inventory = if !pending.is_empty() && !grouped {
        planning(ctx, &pending, options)?
    } else {
        HashMap::new()
    };
    let mut limit = String::new();
    let mut log=Progress::start(ctx,"create",rows)?;
    let mut receipts = Vec::new();
    for row in rows {
        let pid = row["id"].as_str().unwrap();
        let actors = strings(&row["accounts"]);
        let mut receipt = json!({"id":pid,"name":row["name"],"plan_name":row.get("plan_name").unwrap_or(&Value::Null),"accounts":row["account_labels"],"plan_id":"","status":"skipped","message":row["reason"]});
        if row["action"] == "skip" {
            receipts.push(receipt);
            continue;
        }
        if !limit.is_empty() {
            receipt["message"] = json!(limit);
            receipts.push(receipt);
            continue;
        }
        let item = if let Some(catalog) = &catalog {
            catalog.goods.iter().find(|r| r["id"] == pid).map(
                |_| json!({"id":pid,"name":row["name"],"status":"missing","reason":row["reason"]}),
            )
        } else {
            inventory.get(&(pid.into(), actors.clone())).cloned()
        };
        if item.as_ref().is_none_or(|r| r["status"] != "missing") {
            receipt["message"] = item
                .map(|r| r["reason"].clone())
                .unwrap_or(json!("商品已不在当前清单，请重新核对"));
            receipts.push(receipt);
            continue;
        }
        let mut item = item.unwrap();
        let result = (|| -> Result<(), Error> {
            let (fresh, vids) = build_row(ctx, &item, &actors, options)?;
            let saved = materials
                .iter()
                .find(|m| m["id"] == pid && strings(&m["actors"]) == actors)
                .unwrap();
            if fresh["action"] != row["action"] || saved["videos"] != vids {
                receipt["message"] = if fresh["action"] == "skip" {
                    fresh["reason"].clone()
                } else {
                    json!("本款主页视频或建后状态已变，请重新预览")
                };
                return Ok(());
            }
            if let Some(catalog) = &catalog {
                item = final_group(ctx, pid, &actors, catalog)?;
                if item["status"] != "missing" {
                    receipt["message"] = item["reason"].clone();
                    if item["rate_limited"] == true {
                        limit = item["reason"].as_str().unwrap().into();
                    }
                    return Ok(());
                }
            } else if truthy(&options["lookup_handles"]) {
                let handles = row_handles(options, &actors);
                let mut blocker = String::new();
                for reader in std::iter::once(&ctx.reader).chain(&ctx.compare) {
                    let batch = reader.plan_inventory(Some(&[pid.into()]), false, true);
                    match batch {
                        Ok(batch) => {
                            let universe = registered(ctx, &handles)?;
                            let decision =
                                inventory::decision(&batch, pid, &handles, false, &universe);
                            if decision != "new" {
                                blocker = inventory::action_reason(decision).into();
                                break;
                            }
                        }
                        Err(e) => {
                            blocker = format!("提交前未能核实本款所选号的计划。{}", e.message);
                            break;
                        }
                    }
                }
                if !blocker.is_empty() {
                    receipt["message"] = json!(blocker);
                    return Ok(());
                }
            }
            let name = row["plan_name"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    format!(
                        "商品乘方·{pid}·{}",
                        &uuid::Uuid::new_v4().simple().to_string()[..10]
                    )
                });
            let prior = item["verified_other_plan"].as_str();
            let mut sorted = actors.clone();
            sorted.sort();
            let actors_json = if grouped {
                dumps(&json!(sorted))
            } else {
                String::new()
            };
            #[cfg(test)]
            if let Some(race) = &ctx.write_race {
                race.before();
            }
            let blocked = ctx
                .store
                .batch_transaction(|tx| {
                    reserve(
                        tx,
                        ctx.advertiser(),
                        row,
                        &name,
                        &item,
                        grouped,
                        &fresh["public_handles"],
                    )
                })
                .map_err(db_error)?;
            #[cfg(test)]
            if let Some(race) = &ctx.write_race {
                race.after(blocked.is_empty());
            }
            if !blocked.is_empty() {
                receipt["message"] = json!(blocked);
                return Ok(());
            }
            let settings = Value::Object(
                [
                    "budget",
                    "roi",
                    "commission",
                    "aigc",
                    "start_date",
                    "end_date",
                ]
                .into_iter()
                .filter_map(|k| options.get(k).map(|v| (k.into(), v.clone())))
                .collect(),
            );
            receipt["status"]=json!("unknown");
            receipt["message"]=json!("创建请求待核对，请勿重建");
            log.save(ctx,receipts.len(),&receipt)?;
            let reply = match ctx.writer().create(
                &json!(pid),
                &actors.iter().map(|a| json!(a)).collect::<Vec<_>>(),
                &vids,
                &settings,
                &name,
            ) {
                Ok(reply) => reply,
                Err(e) => {
                    if e.rejected {
                        ctx.store
                            .batch_transaction(|tx| {
                                tx.release_api_creation(
                                    api_key(ctx.advertiser(), pid, &name, &actors_json),
                                    prior,
                                )
                            })
                            .map_err(db_error)?;
                        return Err(Error::local(&e.message));
                    }
                    receipt["status"] = json!("unknown");
                    receipt["plan_name"] = json!(name);
                    receipt["message"] = json!("创建回执待核实，请按商品 ID 和计划名称核对。");
                    return Ok(());
                }
            };
            receipt["plan_id"]=json!(reply);
            receipt["status"]=json!("partial");
            receipt["message"]=json!("平台已返回计划 ID，本机待核对，请勿重建");
            log.save(ctx,receipts.len(),&receipt)?;
            let confirmed = ctx.store.batch_transaction(|tx| {
                confirm(
                    tx,
                    ctx.advertiser(),
                    pid,
                    &name,
                    &reply,
                    &actors_json,
                    false,
                )
            });
            if !matches!(confirmed, Ok(true)) {
                receipt["status"] = json!("unknown");
                receipt["plan_name"] = json!(name);
                receipt["message"] = json!("已取得计划 ID，本机登记待核对，请勿重建。");
                return Ok(());
            }
            receipt["plan_id"] = json!(reply);
            receipt["status"] = json!("created");
            receipt["message"] = json!("已取得平台计划 ID");
            if row["action"] == "pause" {
                receipt["message"]=json!("已创建，暂停待核对");
                log.save(ctx,receipts.len(),&receipt)?;
                receipt
                    .as_object_mut()
                    .unwrap()
                    .extend(pause(ctx, &reply)?.as_object().unwrap().clone());
            }
            Ok(())
        })();
        if let Err(e) = result {
            if receipt["plan_id"]!="" {
                receipt["status"]=json!("partial");
                receipt["message"]=json!("已取得平台计划 ID，本机记录待核对，请勿重建");
            } else {
                receipt["status"] = json!("failed");
                receipt["message"] = json!(e.message);
            }
        }
        if log.save(ctx,receipts.len(),&receipt).is_err() || receipt["status"]=="partial" || receipt["status"]=="unknown" {
            limit="前项待核对，未开始".into();
        }
        receipts.push(receipt);
    }
    Ok(json!({"rows":receipts}))
}
