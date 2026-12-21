use crate::{
    http::{Endpoint, Error, Reader},
    id,
    pages::{default_list, integer, list, opt, push, result, unique, warn},
};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};
#[derive(Default)]
pub(crate) struct Details {
    entries: HashMap<String, (Instant, Value)>,
    retry: Option<Instant>,
}
type Groups = HashMap<String, BTreeSet<(&'static str, &'static str)>>;
fn deleted(p: &Value) -> bool {
    ["status", "opt_status"]
        .iter()
        .any(|k| matches!(p[k].as_str(), Some("DELETE" | "DELETED")))
}
impl Reader {
    fn plan_page(&self, scene: &str, bid: &str, focus: Option<&str>) -> Value {
        let mut filter =
            json!({"status":"ALL_INCLUDE_DELETED","having_cost":"ALL","smart_bid_type":bid});
        if let Some(p) = focus {
            filter["search_keyword_type"] = json!("PRODUCT");
            filter["search_keyword"] = json!(p)
        }
        self.pages(
            scene,
            Endpoint::Plans,
            json!({"marketing_goal":"VIDEO_PROM_GOODS","adlab_scene":scene,"filtering":filter}),
            "ad_list",
            |row| {
                let a = &row["ad_info"];
                let pid = id(&a["id"])?;
                let scene = a["adlab_scene"].as_str().unwrap_or(scene);
                let mut products = json!([]);
                for row in list(&row.get("product_info").cloned().unwrap_or(json!([])))? {
                    unique(&mut products, json!(id(&row["product_id"])?))
                }
                Ok(json!({
                    "id":pid,
                    "name":a["name"].as_str().filter(|s|!s.is_empty()).unwrap_or(&pid),
                    "scene":scene,
                    "plan_type":scene,
                    "marketing_goal":"VIDEO_PROM_GOODS",
                    "status":a["status"],
                    "smart_bid_type":a["smart_bid_type"],
                    "deep_external_action":a["deep_external_action"],
                    "marketing_services_mode":a["marketing_services_mode"],
                    "roi_cost_items":[],
                    "opt_status":a["opt_status"],
                    "budget":a["budget"],
                    "roi":a["roi2_goal"],
                    "products":products,
                    "accounts":[],
                    "coverage":[],
                    "whole_shop":null,
                    "shop_id":null,
                    "detail_complete":false,
                    "modify_time":a["modify_time"],
                    "coverage_complete":false,
                    "coverage_warnings":[],
                }))
            },
        )
    }
    fn expand(
        &self,
        p: &mut Value,
        accounts: &mut HashMap<String, Value>,
        focus: Option<&str>,
    ) -> Result<(), Error> {
        let d=self.read(Endpoint::Detail,&json!({"advertiser_id":integer(&self.advertiser)?,"ad_id":integer(p["id"].as_str().unwrap())?}))?;
        if id(&d["ad_id"])? != p["id"] {
            return Err(Error::local("详情计划 ID 不匹配"));
        }
        if let Some(n @ (0 | 1)) = d["adlab_scene"].as_u64() {
            let scene = ["UNI_PROJECT", "OVERALL_PROJECT"][n as usize];
            p["scene"] = json!(scene);
            p["plan_type"] = json!(scene)
        }
        let delivery = &d["delivery_setting"];
        p["shop_id"] = opt(&d["uni_prom_shop_id"])?;
        p["whole_shop"] = json!(!p["shop_id"].is_null());
        for row in list(&default_list(&d["product_infos"]))? {
            unique(&mut p["products"], json!(id(&row["product_id"])?))
        }
        let aid = opt(&d["aweme_id"])?;
        if !aid.is_null() {
            unique(&mut p["accounts"], aid)
        }
        for row in list(&default_list(&d["aweme_infos"]))? {
            unique(&mut p["accounts"], json!(id(&row["aweme_uid"])?))
        }
        let mut pairs = BTreeSet::new();
        for row in list(&default_list(&d["multi_product_creative_list"]))? {
            let pid = opt(&row["product_id"])?;
            let aid = opt(&row["aweme_uid"])?;
            if !pid.is_null() {
                unique(&mut p["products"], pid.clone())
            }
            if !aid.is_null() {
                unique(&mut p["accounts"], aid.clone())
            }
            if let (Some(pid), Some(aid)) = (pid.as_str(), aid.as_str()) {
                pairs.insert((pid.to_owned(), aid.to_owned()));
            }
        }
        let products = p["products"].as_array().unwrap().clone();
        let actors = p["accounts"].as_array().unwrap().clone();
        if products.len() == 1 || actors.len() == 1 {
            for pid in &products {
                for aid in &actors {
                    pairs.insert((id(pid)?, id(aid)?));
                }
            }
        }
        for (out, key, src) in [
            ("budget", "budget", delivery),
            ("roi", "roi2_goal", delivery),
            ("modify_time", "modify_time", &d),
            ("status", "status", &d),
            ("opt_status", "opt_status", &d),
        ] {
            if let Some(v) = src.get(key) {
                p[out] = v.clone()
            }
        }
        for k in ["smart_bid_type", "deep_external_action"] {
            if !delivery[k].is_null() {
                p[k] = delivery[k].clone()
            }
        }
        p["roi_cost_items"] = default_list(&delivery["overall_roi_cost_items"]);
        p["commission_switch"] = delivery["alliance_commision_switch"].clone();
        p["star_material_switch"] = delivery["star_task_material_switch"].clone();
        if deleted(p) {
            return Ok(());
        }
        p["auto_aweme_material"] = delivery["auto_aweme_material"].clone();
        if delivery["no_aweme_id"] == true {
            for pid in &products {
                push(
                    &mut p["coverage"],
                    json!({"product_id":pid,"account_id":null,"mall":true}),
                )
            }
        } else {
            p["account_profiles"] = json!({});
            for (pid, aid) in pairs {
                if focus.is_some_and(|f| f != pid) {
                    continue;
                }
                if !accounts.contains_key(&pid) {
                    accounts.insert(pid.clone(), self.accounts(&pid)?);
                }
                let batch = &accounts[&pid];
                for w in batch["warnings"].as_array().unwrap() {
                    unique(&mut p["coverage_warnings"], w.clone())
                }
                let actor = batch["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|a| a["id"] == aid);
                if let Some(a) = actor {
                    p["account_profiles"][&aid] = json!({"id":aid,"handle":a["show_id"].as_str().unwrap_or(""),"name":a["name"]})
                }
                push(
                    &mut p["coverage"],
                    json!({"product_id":pid,"account_id":aid,"mall":actor.map(|a|&a["mall"])}),
                )
            }
            for pid in &products {
                if !p["coverage"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| &r["product_id"] == pid)
                {
                    push(
                        &mut p["coverage"],
                        json!({"product_id":pid,"account_id":null,"mall":null}),
                    )
                }
            }
        }
        if products.is_empty() && p["whole_shop"] != true {
            return Err(Error::local("缺少计划商品关系"));
        }
        p["detail_complete"] = json!(true);
        p["coverage_complete"] = json!(
            p["whole_shop"] == false
                && p["coverage_warnings"] == json!([])
                && p["coverage"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|r| !r["mall"].is_null())
        );
        Ok(())
    }
    pub fn plans(&self, focus: Option<&str>, single: bool) -> Result<Value, Error> {
        let selected = focus.map(|pid| vec![pid.to_string()]);
        self.plan_inventory(selected.as_deref(), single, false)
    }
    pub fn plan_inventory(
        &self,
        selected: Option<&[String]>,
        single: bool,
        fresh: bool,
    ) -> Result<Value, Error> {
        let focus = selected.filter(|p| p.len() == 1).map(|p| p[0].as_str());
        if single && focus.is_none_or(|s| !(6..=20).contains(&s.len()) || !crate::valid_id(s)) {
            return Err(Error::local("提交前核对需要一个完整商品 ID。"));
        }
        let mut r = result("当前千川账户全域及乘方商品计划");
        r["window"] = Value::Null;
        r["deleted_items"] = json!([]);
        let mut plans = Vec::<Value>::new();
        let mut index = HashMap::<String, usize>::new();
        let mut limited = false;
        let mut groups = Groups::new();
        let mut query_error = String::new();
        for scene in ["OVERALL_PROJECT", "UNI_PROJECT"] {
            for bid in ["SMART_BID_CUSTOM", "SMART_BID_CONSERVATIVE"] {
                if limited || !query_error.is_empty() {
                    break;
                }
                let page = self.plan_page(scene, bid, focus);
                limited = page["rate_limited"] == true;
                for w in page["warnings"].as_array().unwrap() {
                    warn(&mut r, &format!("{bid} · {}", w.as_str().unwrap()));
                    if single && query_error.is_empty() {
                        query_error = w.as_str().unwrap().into()
                    }
                }
                for p in page["items"].as_array().unwrap() {
                    let k = p["id"].as_str().unwrap();
                    if !deleted(p) {
                        groups.entry(k.into()).or_default().insert((scene, bid));
                    }
                    if let Some(i) = index.get(k) {
                        let rank = |v: &Value| (!deleted(v), v["scene"] == "OVERALL_PROJECT");
                        if rank(p) > rank(&plans[*i]) {
                            plans[*i] = p.clone()
                        }
                    } else {
                        index.insert(k.into(), plans.len());
                        plans.push(p.clone())
                    }
                }
            }
        }
        r["index_complete"] = r["complete"].clone();
        let mut accounts = HashMap::new();
        let mut cache = self.details.lock().unwrap();
        cache
            .entries
            .retain(|_, (expiry, _)| *expiry > Instant::now());
        let mut detail_limited =
            selected.is_some() && cache.retry.is_some_and(|t| t > Instant::now());
        let mut unread = 0;
        for mut p in plans {
            let signature = json!([
                p["id"],
                p["modify_time"],
                p["scene"],
                p["status"],
                p["opt_status"],
                p["products"]
            ])
            .to_string();
            let reusable = selected.is_some()
                && !single
                && !p["modify_time"].is_null()
                && p["modify_time"] != ""
                && p["modify_time"] != 0;
            if !deleted(&p)
                && reusable
                && !fresh
                && let Some((_, hit)) = cache.entries.get(&signature)
            {
                p = hit.clone()
            } else if !deleted(&p) && !detail_limited && query_error.is_empty() {
                if let Err(e) =
                    self.expand(&mut p, &mut accounts, if single { focus } else { None })
                {
                    let msg = format!(
                        "计划 {} 详情不完整：{}",
                        p["id"].as_str().unwrap(),
                        e.message
                    );
                    warn(&mut r, &msg);
                    detail_limited = e.category == "rate_limit";
                    if detail_limited {
                        cache.retry = Some(
                            Instant::now()
                                + Duration::from_secs(e.retry_after.unwrap_or(0).max(30)),
                        )
                    }
                    if single {
                        query_error = msg
                    }
                } else if single
                    && !deleted(&p)
                    && ((p["whole_shop"] == false
                        && !p["products"].as_array().unwrap().contains(&json!(focus)))
                        || accounts
                            .get(focus.unwrap())
                            .is_some_and(|a| a["complete"] != true))
                {
                    query_error = "计划明细或候选号与本次商品 ID 搜索不一致。".into();
                    warn(&mut r, &query_error)
                } else if reusable
                    && p["detail_complete"] == true
                    && p["coverage_warnings"] == json!([])
                {
                    cache.entries.insert(
                        signature,
                        (Instant::now() + Duration::from_secs(120), p.clone()),
                    );
                }
            }
            if !deleted(&p) && p["detail_complete"] != true {
                unread += 1
            }
            let k = if deleted(&p) {
                "deleted_items"
            } else {
                "items"
            };
            push(&mut r[k], p)
        }
        if detail_limited && unread > 0 {
            warn(
                &mut r,
                &format!("计划详情接口限流，{unread} 条计划详情尚未核实。"),
            )
        }
        if !query_error.is_empty() {
            r["exact_search_error"] = json!(query_error);
            r["index_complete"] = json!(false)
        }
        r["rate_limited"] = json!(
            limited
                || detail_limited
                || single
                    && accounts
                        .get(focus.unwrap())
                        .is_some_and(|v| v["rate_limited"] == true)
        );
        drop(cache);
        if let Some(goods) = selected
            && goods.len() > 1
            && unread > 0
            && r["index_complete"] == true
        {
            self.scope_unread(goods, &groups, &mut r);
        }
        r["history_complete"] = r["complete"].clone();
        Ok(r)
    }

    fn scope_unread(&self, goods: &[String], groups: &Groups, r: &mut Value) {
        let plans = r["items"].as_array().unwrap().clone();
        let mut possible: HashMap<_, BTreeSet<String>> = plans
            .iter()
            .filter(|p| p["detail_complete"] != true)
            .map(|p| (p["id"].as_str().unwrap(), goods.iter().cloned().collect()))
            .collect();
        let mut changed = BTreeSet::new();
        for product in goods {
            let candidates: BTreeSet<_> = plans
                .iter()
                .filter(|p| {
                    p["detail_complete"] != true
                        && p["whole_shop"] != true
                        && !p["products"].as_array().unwrap().contains(&json!(product))
                })
                .map(|p| p["id"].as_str().unwrap())
                .collect();
            let relevant: BTreeSet<_> = candidates
                .iter()
                .flat_map(|id| groups.get(*id).into_iter().flatten().copied())
                .collect();
            let mut absent = HashMap::new();
            for &(scene, bid) in &relevant {
                let page = self.plan_page(scene, bid, Some(product));
                if page["complete"] != true {
                    warn(r, "部分商品的计划列表未能按 ID 核实。");
                    for w in page["warnings"].as_array().unwrap() {
                        warn(r, w.as_str().unwrap())
                    }
                    if page["rate_limited"] == true {
                        r["rate_limited"] = json!(true)
                    }
                    break;
                }
                let found: BTreeSet<_> = page["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|p| !deleted(p))
                    .map(|p| p["id"].as_str().unwrap())
                    .collect();
                if found.iter().any(|id| {
                    plans.iter().find(|p| p["id"] == *id).is_none_or(|p| {
                        p["detail_complete"] == true
                            && p["whole_shop"] != true
                            && !p["products"].as_array().unwrap().contains(&json!(product))
                    })
                }) {
                    changed.insert(product);
                }
                absent.insert(
                    (scene, bid),
                    candidates
                        .iter()
                        .filter(|id| !found.contains(**id))
                        .copied()
                        .collect::<BTreeSet<_>>(),
                );
            }
            for id in candidates {
                if groups.get(id).is_some_and(|g| {
                    g.iter()
                        .all(|key| absent.get(key).is_some_and(|list| list.contains(id)))
                }) {
                    possible.get_mut(id).unwrap().remove(product);
                }
            }
            if absent.len() != relevant.len() {
                break;
            }
        }
        for p in r["items"].as_array_mut().unwrap() {
            if let Some(possible) = possible.get(p["id"].as_str().unwrap()) {
                p["lookup_product_ids"] = json!(possible)
            }
        }
        r["changed_product_ids"] = json!(changed)
    }
}
