//! Offline file review; never requests a browser session or network account.
use super::{Clock, array, fallback, load_accounts, save_review};
use aixkom_qianchuan_sheet::Reader;
use aixkom_store::Store;
use qianchuan_domain::{header, products::SheetReader, reconcile::ids, valid_id};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};
type Result<T> = std::result::Result<T, String>;
fn fail<T>(s: &str) -> Result<T> {
    Err(format!("ValueError: {s}"))
}
fn normalize(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase()
}
fn actors(raw: &str, nick: bool) -> Vec<Value> {
    static PAIR: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^(.+?)\s*[(（]\s*@?([A-Za-z0-9._-]+)\s*[）)]$").unwrap()
    });
    static HANDLE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^@?[A-Za-z0-9._-]+$").unwrap());
    raw.split([',', '，', '、', ';', '；', '|', '\n'])
        .map(str::trim)
        .filter(|s| !matches!(*s, "" | "-" | "—" | "--" | "/"))
        .map(|s| {
            if !nick {
                if let Some(m) = PAIR.captures(s) {
                    return json!({"handle":&m[2],"name":m[1].trim()});
                }
                if HANDLE.is_match(s) {
                    return json!({"handle":s.strip_prefix('@').unwrap_or(s)});
                }
            }
            json!({"name":s})
        })
        .collect()
}
fn group(s: &str) -> Option<usize> {
    Some(match s {
        "计划id" | "广告计划id" | "投放计划id" | "推广计划id" | "营销计划id" | "投放id"
        | "adid" | "planid" => 0,
        "商品id" | "商品编号" | "抖店商品id" | "抖音商品id" | "productid" | "推广商品id"
        | "投放商品id" | "商品id列表" | "商品ids" | "productids" => 1,
        "抖音号" | "抖音账号" | "达人抖音号" | "投放抖音号" | "推广抖音号" | "抖音号列表"
        | "douyinhandle" | "抖音号id" | "抖音账户id" | "awemehandle" => 2,
        "抖音号名称" | "抖音号昵称" | "抖音昵称" | "达人昵称" | "抖音账号名称" | "抖音账号昵称" => {
            3
        }
        "计划状态" | "投放状态" | "推广状态" | "操作状态" | "状态" | "optstatus" | "adstatus"
        | "status" => 4,
        "营销目标" | "推广目标" | "投放目标" | "投放场景" | "计划类型" | "投放方式"
        | "marketinggoal" | "adlabscene" => 5,
        "广告账户id" | "投放账户id" | "千川账户id" | "广告主id" | "advertiserid" => {
            6
        }
        _ => return None,
    })
}
pub fn read_export(path: &str) -> Result<Value> {
    read_export_inner(path).map_err(|e| file_error(path, e))
}
pub fn products(path: &str) -> Result<Value> {
    aixkom_qianchuan_sheet::products(path).map_err(|e| file_error(path, e))
}
fn file_error(path: &str, original: String) -> String {
    if original.starts_with("ValueError:") {
        return original;
    }
    match std::fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            format!("[Errno 2] No such file or directory: '{path}'")
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            format!("[Errno 13] Permission denied: '{path}'")
        }
        Ok(meta) if meta.is_dir() => format!("[Errno 13] Permission denied: '{path}'"),
        _ => original,
    }
}
fn read_export_inner(path: &str) -> Result<Value> {
    let book = Reader.read_sheets(path)?;
    let mut plans = serde_json::Map::new();
    let mut owners = BTreeSet::new();
    let mut have_header = false;
    let mut have_authors = false;
    for sheet in book.iter() {
        let sheet = sheet?;
        let mut columns: Option<[Option<String>; 7]> = None;
        for row in sheet.iter() {
            let row = row?;
            if row.cells.iter().any(|c| group(&header(&c.text)) == Some(0)) {
                let mut cols: [Option<String>; 7] = Default::default();
                for cell in &row.cells {
                    if let Some(g) = group(&header(&cell.text)) {
                        if cols[g].is_some() {
                            return fail(&format!(
                                "{}第 {} 行有重名的关系字段。",
                                sheet.label, row.line
                            ));
                        }
                        cols[g] = Some(cell.column.clone());
                    }
                }
                have_header |= cols[1].is_some();
                have_authors |= cols[1].is_some() && (cols[2].is_some() || cols[3].is_some());
                columns = Some(cols);
                continue;
            }
            let Some(cols) = &columns else {
                continue;
            };
            if !row.cells.iter().any(|c| !c.text.trim().is_empty()) {
                continue;
            }
            let cell = |i: usize| {
                cols[i]
                    .as_ref()
                    .and_then(|col| row.cells.iter().find(|c| &c.column == col))
                    .map(|c| (c.text.as_str(), c.kind.as_str()))
                    .unwrap_or(("", "text"))
            };
            if cell(5).0.contains("直播") {
                continue;
            }
            let location = format!("{}第 {} 行", sheet.label, row.line);
            let plan_ids = ids(cell(0).0, cell(0).1, &format!("{location}计划 ID"), false)?;
            let products = ids(cell(1).0, cell(1).1, &format!("{location}商品 ID"), true)?;
            if plan_ids.is_empty()
                && products.is_empty()
                && cell(2).0.trim().is_empty()
                && cell(3).0.trim().is_empty()
            {
                continue;
            }
            if plan_ids.iter().chain(&products).any(|s| !valid_id(s, 6)) {
                return fail(&format!("{location}的商品或计划 ID 不完整。"));
            }
            let advertiser = ids(
                cell(6).0,
                cell(6).1,
                &format!("{location}广告账户 ID"),
                false,
            )?;
            if advertiser.first().is_some_and(|s| !valid_id(s, 6)) {
                return fail(&format!("{location}的广告账户 ID 不完整。"));
            }
            let owner = advertiser.first().cloned().unwrap_or_default();
            owners.insert(owner.clone());
            let status = if cell(4).0.trim().is_empty() {
                "unreported"
            } else {
                qianchuan_domain::state(cell(4).0)
            };
            let pid = plan_ids.first().cloned().unwrap_or_default();
            let key = if pid.is_empty() {
                format!("{}:{}", sheet.label, row.line)
            } else {
                format!("{owner}:{pid}")
            };
            let p=plans.entry(key).or_insert_with(||json!({"plan_id":pid,"states":[],"products":[],"accounts":[],"relations":[],"advertiser_id":owner,"products_complete":true,"accounts_complete":true,"relations_complete":true}));
            let mut actor = actors(cell(2).0, false);
            let nick = actors(cell(3).0, true);
            if actor.len() == 1 && nick.len() == 1 && actor[0].get("handle").is_some() {
                actor[0]["name"] = nick[0]["name"].clone();
            }
            if actor.is_empty() {
                actor = nick;
            }
            if !array(&p["states"]).contains(&json!(status)) {
                p["states"].as_array_mut().unwrap().push(json!(status));
            }
            for id in &products {
                if !array(&p["products"]).contains(&json!(id)) {
                    p["products"].as_array_mut().unwrap().push(json!(id));
                }
            }
            p["accounts"].as_array_mut().unwrap().extend(actor.clone());
            if products.is_empty() {
                p["products_complete"] = json!(false);
            }
            if actor.is_empty() {
                p["accounts_complete"] = json!(false);
            }
            if !products.is_empty()
                && !actor.is_empty()
                && (products.len() == 1 || actor.len() == 1)
            {
                for id in products {
                    for a in &actor {
                        p["relations"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!({"product_id":id,"account":a}));
                    }
                }
            } else {
                p["relations_complete"] = json!(false);
            }
        }
    }
    if !have_header {
        return fail("请选择含「商品 ID、计划 ID、抖音号或抖音号名称」的已有计划明细。");
    }
    owners.remove("");
    let owners: Vec<_> = owners.into_iter().collect();
    for p in plans.values_mut() {
        let states = p.as_object_mut().unwrap().shift_remove("states").unwrap();
        p["status"] = if array(&states).len() == 1 {
            states[0].clone()
        } else if array(&states)
            .iter()
            .any(|s| s == "deleted" || s == "ended")
        {
            json!("unknown_history")
        } else {
            json!("current")
        };
        p["products"]
            .as_array_mut()
            .unwrap()
            .sort_by(|a, b| a.as_str().cmp(&b.as_str()));
    }
    let mut warnings = vec![json!(
        "未建仅限本次导出的账号、日期与计划范围。新增抖音号按完整抖音号匹配；仅有昵称且未核实身份、或存在同名冲突时保留待核对。"
    )];
    if !have_authors {
        warnings.push(json!(
            "这份表仅列出商品与计划，尚未核实其余商品在所选抖音号下的状态。"
        ));
    }
    if owners.len() > 1 {
        warnings.push(json!(format!(
            "导入明细含多个广告账户。对于跨账户商品，请分别查询广告账户 {} 的计划。",
            owners.join("、")
        )));
    }
    Ok(
        json!({"plans":plans.into_values().collect::<Vec<_>>(),"complete":have_authors,"scope":format!("导入的计划明细 · {}",std::path::Path::new(path).file_name().unwrap_or_default().to_string_lossy()),"source":"plan_export","advertiser_ids":owners,"warnings":warnings}),
    )
}
pub fn scope_export(mut s: Value, owner: &str) -> Result<Value> {
    if owner.is_empty() {
        return Ok(s);
    }
    if array(&s["advertiser_ids"]).is_empty() {
        s["complete"] = json!(false);
        s["warnings"].as_array_mut().unwrap().push(json!(
            "文件未注明投放账户，已有匹配仅供核对，无法据此确认当前户未建计划。"
        ));
        return Ok(s);
    }
    if !array(&s["advertiser_ids"]).contains(&json!(owner)) {
        return fail("此文件属于其他投放账户，请导入当前投放账户的计划明细。");
    }
    if array(&s["plans"]).iter().any(|p| p["advertiser_id"] == "") {
        s["complete"] = json!(false);
        s["warnings"].as_array_mut().unwrap().push(json!(
            "部分行未注明投放账户，已跳过，请核对当前户的完整明细。"
        ));
    }
    s["plans"] = json!(
        array(&s["plans"])
            .iter()
            .filter(|p| p["advertiser_id"] == owner)
            .collect::<Vec<_>>()
    );
    s["advertiser_ids"] = json!([owner]);
    s["scope"] = json!(format!(
        "{} · 投放账户 {owner}",
        s["scope"].as_str().unwrap()
    ));
    Ok(s)
}
fn actor_match(
    actor: &Value,
    account: &Value,
    conflicts: &BTreeSet<String>,
    universe: &Value,
) -> Option<bool> {
    let handle = actor["handle"]
        .as_str()
        .unwrap_or("")
        .trim()
        .trim_start_matches('@')
        .to_lowercase();
    if !handle.is_empty() {
        return Some(handle == account["id"].as_str().unwrap().to_lowercase());
    }
    let name = normalize(actor["name"].as_str().unwrap_or(""));
    if name.is_empty() || conflicts.contains(&name) {
        return None;
    }
    let official = |a: &Value| {
        if a["verified_name"] == true {
            normalize(a["official_name"].as_str().unwrap_or(""))
        } else {
            String::new()
        }
    };
    let own = official(account);
    if own.is_empty() || !array(universe).iter().any(|a| official(a) == name) {
        return None;
    }
    Some(name == own)
}
pub fn compare(products: &Value, selected: &[Value], s: &Value, universe: &Value) -> Value {
    let plans = array(&s["plans"]);
    let mut names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for a in array(universe) {
        if a["verified_name"] == true {
            let n = normalize(a["official_name"].as_str().unwrap_or(""));
            if !n.is_empty() {
                names
                    .entry(n)
                    .or_default()
                    .insert(a["id"].as_str().unwrap().to_lowercase());
            }
        }
    }
    for p in plans {
        for a in array(&p["accounts"]) {
            if let (Some(n), Some(h)) = (a["name"].as_str(), a["handle"].as_str())
                && !n.is_empty()
                && !h.is_empty()
            {
                names
                    .entry(normalize(n))
                    .or_default()
                    .insert(h.trim().trim_start_matches('@').to_lowercase());
            }
        }
    }
    let conflicts = names
        .into_iter()
        .filter(|(_, s)| s.len() > 1)
        .map(|(n, _)| n)
        .collect();
    let complete = s["complete"] == true;
    let mut items = Vec::new();
    for (pid, name) in products.as_object().unwrap() {
        let related: Vec<_> = plans
            .iter()
            .filter(|p| {
                p["products_complete"] != true || array(&p["products"]).contains(&json!(pid))
            })
            .collect();
        let owners: BTreeSet<_> = related
            .iter()
            .filter_map(|p| p["advertiser_id"].as_str())
            .collect();
        let ambiguous =
            array(&s["advertiser_ids"]).len() > 1 && (owners.len() != 1 || owners.contains(""));
        let mut coverage = Vec::new();
        for a in array(universe) {
            let mut hits = BTreeSet::new();
            let mut uncertain = false;
            for p in related.iter().filter(|_| !ambiguous) {
                if p["status"] == "deleted" {
                    continue;
                }
                let pairs: Vec<_> = array(&p["relations"])
                    .iter()
                    .filter(|r| r["product_id"] == *pid)
                    .map(|r| actor_match(&r["account"], a, &conflicts, universe))
                    .collect();
                if pairs.contains(&Some(true)) {
                    if p["status"]
                        .as_str()
                        .is_some_and(|s| ["active", "paused", "current", "unreported"].contains(&s))
                        && p["plan_id"].as_str().is_some_and(|s| valid_id(s, 6))
                    {
                        hits.insert(p["plan_id"].as_str().unwrap().to_owned());
                    } else {
                        uncertain = true;
                    }
                } else if pairs.contains(&None)
                    || (p["relations_complete"] != true
                        && !(p["accounts_complete"] == true
                            && array(&p["accounts"])
                                .iter()
                                .all(|r| actor_match(r, a, &conflicts, universe) == Some(false))))
                {
                    uncertain = true;
                }
            }
            let (status, reason) = if !hits.is_empty() {
                (
                    "covered",
                    "已按商品 ID 和抖音号匹配现有计划，暂停计划计入。",
                )
            } else if ambiguous {
                ("review", "请按同一广告账户核对该商品的全部计划。")
            } else if uncertain || !complete {
                (
                    "review",
                    if uncertain {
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
            let mut a = a.clone();
            a["status"] = json!(status);
            a["reason"] = json!(reason);
            a["plan_ids"] = json!(hits);
            coverage.push(a);
        }
        let members: Vec<_> = coverage
            .iter()
            .filter(|a| selected.iter().any(|s| s["id"] == a["id"]))
            .cloned()
            .collect();
        let states: BTreeSet<_> = members
            .iter()
            .filter_map(|a| a["status"].as_str())
            .collect();
        let status = if states.contains("review") {
            "review"
        } else if states.len() == 1 {
            *states.first().unwrap()
        } else {
            "partial"
        };
        let mut pids = BTreeSet::new();
        let mut uncertain = !(complete && !ambiguous);
        for p in related.iter().filter(|_| !ambiguous) {
            if p["status"] == "deleted" {
                continue;
            }
            let listed = array(&p["products"]).contains(&json!(pid))
                || array(&p["relations"])
                    .iter()
                    .any(|r| r["product_id"] == *pid);
            if listed
                && p["status"]
                    .as_str()
                    .is_some_and(|s| ["active", "paused", "current", "unreported"].contains(&s))
                && p["plan_id"].as_str().is_some_and(|s| valid_id(s, 6))
            {
                pids.insert(p["plan_id"].as_str().unwrap());
            } else if listed || p["products_complete"] != true {
                uncertain = true;
            }
        }
        let mut item = json!({"id":pid,"name":name,"status":status,"accounts":members,"repair_options":[],"product_plans":{"status":if !pids.is_empty(){"listed"}else if uncertain{"review"}else{"none"},"plan_ids":pids},"coverage_accounts":coverage.iter().map(|a|json!({"id":a["id"],"status":a["status"],"plan_ids":a["plan_ids"]})).collect::<Vec<_>>(),"coverage_account_ids":array(universe).iter().map(|a|&a["id"]).collect::<Vec<_>>()});
        if members.iter().any(|a| a["status"] == "missing")
            && coverage.iter().any(|a| a["status"] == "covered")
        {
            item["repair_hint"] = json!("请用登录态查询核实当前计划及广告账户后补号。");
        }
        items.push(item);
    }
    json!({"accounts":selected,"items":items,"scope":s["scope"],"complete":complete,"advertiser_id":"","warnings":s["warnings"],"total":items.len(),"plans_read":plans.len()})
}
pub fn review(
    store: &Store,
    path: &str,
    payload: &Value,
    clock: Clock,
    fail_save: bool,
) -> Result<Value> {
    let items = payload["shop_products"]
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or("ValueError: 请先读取或导入本店的在售商品。")?;
    let expected = fallback(&payload["expected_account_id"], json!(""));
    let universe = store
        .read_snapshot(|db| load_accounts(db, &expected))
        .map_err(|e| e.to_string())?;
    let picks = fallback(
        &payload["account_ids"],
        json!(
            array(&universe)
                .iter()
                .map(|a| &a["id"])
                .collect::<Vec<_>>()
        ),
    );
    let Some(picks) = picks.as_array().filter(|a| {
        !a.is_empty()
            && a.iter().all(|v| {
                v.as_str().is_some_and(|s| {
                    array(&universe)
                        .iter()
                        .any(|a| a["id"].as_str().unwrap().eq_ignore_ascii_case(s))
                })
            })
    }) else {
        return fail("请勾选需要查询的抖音号。");
    };
    let selected: Vec<_> = array(&universe)
        .iter()
        .filter(|a| {
            picks.iter().any(|v| {
                v.as_str()
                    .unwrap()
                    .eq_ignore_ascii_case(a["id"].as_str().unwrap())
            })
        })
        .cloned()
        .collect();
    let mut products = json!({});
    for item in items {
        let pid = if item.is_object() { &item["id"] } else { item };
        let Some(pid) = pid.as_str().filter(|s| valid_id(s, 6)) else {
            return fail("商品 ID 须为完整数字文本，逐个粘贴或从在售清单选择。");
        };
        if products.get(pid).is_none() {
            products[pid] = fallback(&item["name"], json!(pid));
        }
    }
    let snapshot = read_export(path)?;
    let owners = array(&snapshot["advertiser_ids"]);
    let owner = expected
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if owners.len() == 1 {
                owners[0].as_str()
            } else {
                None
            }
        })
        .unwrap_or("")
        .to_owned();
    let snapshot = scope_export(snapshot, &owner)?;
    let mut evidence = compare(&products, &selected, &snapshot, &universe);
    let mut saved = false;
    if array(&snapshot["advertiser_ids"]).len() == 1 {
        evidence["advertiser_id"] = snapshot["advertiser_ids"][0].clone();
        if fail_save || save_review(store, &evidence, None, true, false, clock).is_err() {
            evidence["warnings"]
                .as_array_mut()
                .unwrap()
                .push(json!("导入结果可在当前窗口查看，本机保存失败。"));
        } else {
            saved = true;
        }
    }
    let shop = if !expected.as_str().unwrap_or("").is_empty()
        && array(&snapshot["advertiser_ids"]).len() == 1
    {
        items
            .iter()
            .map(|p| {
                let mut p = p.clone();
                p["advertiser_id"] = expected.clone();
                p
            })
            .collect()
    } else {
        items.clone()
    };
    let mut comparison = aixkom_qianchuan_sheet::plans(path, &shop)?;
    comparison["batch_review_saved"] = json!(saved);
    comparison["warnings"] = evidence["warnings"].clone();
    Ok(comparison)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scoped_import_save_failure_and_multi_owner_are_distinct() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(&root.path().join("db")).unwrap();
        store
            .batch_transaction(|tx| {
                tx.replace_preference(
                    Some("lookup:unassigned"),
                    Some("douyin_accounts"),
                    r#"[{"id":"demo002"}]"#,
                )?;
                Ok(())
            })
            .unwrap();
        let path = root.path().join("plan.csv");
        std::fs::write(
            &path,
            "商品ID,计划ID,抖音号,广告账户ID\n100001,900001,demo002,100001\n",
        )
        .unwrap();
        let payload =
            json!({"shop_products":[{"id":"100001","name":"裤子"}],"expected_account_id":"100001"});
        let clock = Clock {
            seconds: 20,
            micros: 20000000,
        };
        let path = path.to_str().unwrap();
        let failed = review(&store, path, &payload, clock, true).unwrap();
        assert_eq!(failed["batch_review_saved"], false);
        assert_eq!(
            failed["warnings"].as_array().unwrap().last().unwrap(),
            "导入结果可在当前窗口查看，本机保存失败。"
        );
        store
            .read_snapshot(|db| {
                assert!(
                    db.preference(Some("lookup:100001"), Some("plan_import"))?
                        .is_none()
                );
                Ok(())
            })
            .unwrap();
        assert_eq!(
            review(&store, path, &payload, clock, false).unwrap()["batch_review_saved"],
            true
        );
        assert!(scope_export(read_export(path).unwrap(), "999999").is_err());
        std::fs::write(path,"商品ID,计划ID,抖音号,广告账户ID\n100001,900001,demo002,100001\n100001,900002,demo002,100002\n").unwrap();
        assert_eq!(
            review(
                &store,
                path,
                &json!({"shop_products":[{"id":"100001"}]}),
                clock,
                false
            )
            .unwrap()["batch_review_saved"],
            false
        );
    }
}
