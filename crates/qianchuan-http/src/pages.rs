use crate::{
    http::{Endpoint, Error, Reader},
    id, valid_id,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub(crate) fn list(v: &Value) -> Result<&Vec<Value>, Error> {
    v.as_array()
        .filter(|a| a.iter().all(Value::is_object))
        .ok_or_else(|| Error::local("接口列表缺失或结构无效"))
}
pub(crate) fn default_list(v: &Value) -> Value {
    if v.is_null() { json!([]) } else { v.clone() }
}
pub(crate) fn opt(v: &Value) -> Result<Value, Error> {
    if v.is_null() || v == 0 || v == "0" || v == "" {
        Ok(Value::Null)
    } else {
        id(v).map(Value::String)
    }
}
pub(crate) fn result(scope: &str) -> Value {
    json!({"scope":scope,"items":[],"warnings":[],"complete":true})
}
pub(crate) fn push(v: &mut Value, item: Value) {
    v.as_array_mut().unwrap().push(item)
}
pub(crate) fn unique(v: &mut Value, item: Value) {
    if !v.as_array().unwrap().contains(&item) {
        push(v, item)
    }
}
pub(crate) fn warn(r: &mut Value, message: &str) {
    r["complete"] = json!(false);
    unique(
        &mut r["warnings"],
        json!(aixkom_contracts::public_reason(message)),
    )
}
pub(crate) fn integer(s: &str) -> Result<Value, Error> {
    if !valid_id(s) {
        return Err(Error::local("接口未返回有效 ID"));
    }
    Ok(serde_json::from_str(s).unwrap())
}
pub fn pagination(ep: Endpoint, page: u32, cursor: u64) -> Value {
    match ep {
        Endpoint::Accounts => json!({"page_params":{"page":page,"page_size":50}}),
        Endpoint::Videos => json!({"cursor":cursor,"count":20}),
        _ => json!({"page":page,"page_size":if ep==Endpoint::Products{30}else{50}}),
    }
}
impl Reader {
    pub(crate) fn pages(
        &self,
        scope: &str,
        ep: Endpoint,
        mut params: Value,
        key: &str,
        convert: impl Fn(&Value) -> Result<Value, Error>,
    ) -> Value {
        let mut batch = result(scope);
        let mut seen = HashSet::new();
        let mut cursors = HashSet::new();
        let mut expected = None;
        let mut cursor = 0;
        let run = || -> Result<(), Error> {
            params["advertiser_id"] = integer(&self.advertiser)?;
            for page in 1..=10000 {
                params
                    .as_object_mut()
                    .unwrap()
                    .extend(pagination(ep, page, cursor).as_object().unwrap().clone());
                let data = self.read(ep, &params)?;
                let rows = list(&data[key])?;
                let meta = &data[if ep == Endpoint::Accounts {
                    "pagination"
                } else {
                    "page_info"
                }];
                if !meta.is_object() {
                    return Err(Error::local("缺少分页信息"));
                }
                if !meta["page"].is_null() && meta["page"] != page {
                    return Err(Error::local("分页页码与请求不符"));
                }
                for row in rows {
                    if row
                        .get("advertiser_id")
                        .is_some_and(|v| id(v).as_deref().ok() != Some(self.advertiser.as_str()))
                    {
                        return Err(Error::local("列表返回的广告账户与当前投放户不符。"));
                    }
                    let item = convert(row)?;
                    if seen.insert(id(&item["id"])?) {
                        push(&mut batch["items"], item)
                    } else {
                        warn(&mut batch, "翻页出现重复 ID，结果已去重，请重新扫描")
                    }
                }
                let total = meta
                    .get("total_num")
                    .or_else(|| meta.get("total_number"))
                    .filter(|v| !v.is_null());
                if let Some(v) = total {
                    let n = v
                        .as_u64()
                        .ok_or_else(|| Error::local("分页返回的总数无效或已改变"))?;
                    if expected.replace(n).is_some_and(|old| old != n) {
                        return Err(Error::local("分页返回的总数无效或已改变"));
                    }
                }
                let done = if ep == Endpoint::Videos {
                    match &meta["has_more"] {
                        v if v == 0 || v == false => true,
                        v if v == 1 || v == true => false,
                        _ => return Err(Error::local("接口未确认视频游标是否结束")),
                    }
                } else if let Some(last) = meta["total_page"].as_u64() {
                    u64::from(page) >= last
                } else if let Some(n) = total {
                    seen.len() as u64 >= n.as_u64().unwrap()
                } else {
                    return Err(Error::local("缺少可核对的分页总数"));
                };
                if done {
                    if expected.is_some_and(|n| n != seen.len() as u64) {
                        return Err(Error::local("返回数量与分页总数不一致"));
                    }
                    return Ok(());
                }
                if ep == Endpoint::Videos {
                    cursor = meta["cursor"]
                        .as_u64()
                        .filter(|n| *n > 0 && cursors.insert(*n))
                        .ok_or_else(|| Error::local("游标缺失或重复"))?
                } else if rows.is_empty() {
                    return Err(Error::local("分页尚未结束，接口返回空页"));
                }
            }
            Err(Error::local("分页超过读取上限"))
        };
        if let Err(e) = {
            let mut run = run;
            run()
        } {
            warn(&mut batch, &format!("{scope}读取不完整：{}", e.message));
            let flag = match e.category {
                "rate_limit" => Some("rate_limited"),
                "auth" | "permission" | "forbidden" => Some("permission_denied"),
                "service" => Some("service_unavailable"),
                _ => None,
            };
            if let Some(k) = flag {
                batch[k] = json!(true)
            }
            if let Some(n) = e.retry_after {
                batch["retry_after"] = json!(n)
            }
        }
        batch
    }
    pub fn accounts(&self, pid: &str) -> Result<Value, Error> {
        Ok(self.pages(
            "商品可选抖音号",
            Endpoint::Accounts,
            json!({"filter":{"product_id":integer(pid)?,"filter_can_apply":false}}),
            "bind_aweme_user_infos",
            |row| {
                let info = &row["aweme_user_info"];
                let aid = id(&info["aweme_id"])?;
                if let Some(bound) = row["product_info"]
                    .get("product_id")
                    .filter(|v| !v.is_null())
                    && id(bound)? != pid
                {
                    return Err(Error::local("抖音号响应与查询的商品不符"));
                }
                let limits = &row["product_uni_prom_limit_info"];
                let auth = match row["multi_aweme_uni_prom_auth_status"].as_str() {
                    Some("NO_AUTH") => Some(false),
                    Some("APPROVED") => row["has_authorized"].as_bool().or(Some(true)),
                    _ => row["has_authorized"].as_bool(),
                };
                let reasons = default_list(&row["product_disable_reasons"]);
                let occupied = if reasons
                    .as_array()
                    .is_some_and(|a| a.contains(&json!("IS_ROI2_GROUP_CREATED")))
                {
                    Some(true)
                } else {
                    limits["is_roi2group_created"].as_bool()
                };
                let limited = limits["is_roi2delivery_limit"].as_bool();
                let disabled = row["is_product_uni_prom_disabled"].as_bool();
                let eligible = if auth == Some(false)
                    || [disabled, occupied, limited].contains(&Some(true))
                    || reasons != json!([])
                {
                    Some(false)
                } else if auth == Some(true) && disabled == Some(false) {
                    Some(true)
                } else {
                    None
                };
                Ok(json!({
                    "id":aid,
                    "name":info["aweme_name"].as_str().filter(|s|!s.is_empty()).unwrap_or(&aid),
                    "show_id":info["aweme_show_id"],
                    "mall":row["product_uni_prom_info"]["is_allow_mall"].as_bool(),
                    "authorized":auth,
                    "eligible":eligible,
                    "occupied":occupied,
                    "limited":limited,
                    "reasons":reasons,
                    "auth_types":default_list(&row["auth_types"]),
                }))
            },
        ))
    }
    pub fn videos(&self, pid: &str, aid: &str) -> Result<Value, Error> {
        let mut r=self.pages("对应商品的主页视频",Endpoint::Videos,json!({
            "aweme_id":integer(aid)?,
            "filtering":{"product_id":integer(pid)?},
        }),"video_list",|row|{
            let id=id(&row["aweme_item_id"])?;
            Ok(json!({
                "id":id,
                "name":row["title"].as_str().filter(|s|!s.is_empty()).unwrap_or(&id),
                "product_id":pid,
                "account_id":aid,
                "recommended":row["is_recommend"].as_i64().filter(|x|matches!(x,0|1)).map(|x|x==1),
                "eligible":null,
                "image_mode":row["image_mode"],
                "material_id":opt(&row["material_id"])?,
            }))
        });
        let items = r["items"].as_array_mut().unwrap();
        let len = items.len();
        items.retain(|i| {
            matches!(
                i["image_mode"].as_str(),
                Some("VIDEO_LARGE" | "VIDEO_VERTICAL")
            )
        });
        if len != items.len() {
            warn(&mut r, "部分主页作品的视频类型无法确认")
        }
        Ok(r)
    }
    pub fn catalog(&self) -> Value {
        let authors = self.pages(
            "投放账户已授权抖音号",
            Endpoint::Authors,
            json!({"filtering":{"marketing_goal":"VIDEO_PROM_GOODS"}}),
            "aweme_id_list",
            |r| Ok(json!({"id":id(&r["aweme_id"])?})),
        );
        let scope = "千川账户乘方创编商品";
        let mut r = result(scope);
        for w in authors["warnings"].as_array().unwrap() {
            warn(&mut r, w.as_str().unwrap())
        }
        let mut authors: Vec<_> = authors["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| Some(v["id"].as_str().unwrap()))
            .collect();
        if authors.is_empty() {
            if r["complete"] == false {
                return r;
            }
            authors.push(None)
        }
        let mut positions = HashMap::<String, usize>::new();
        for aid in authors {
            let fetch = |eligible: bool| {
                let mut p = json!({
                    "is_overall_marketing":true,
                    "platfrom":"QIANCHUAN",
                    "filtering":{"tab":"ALL","filter_not_delivery_product":eligible},
                });
                if let Some(a) = aid {
                    p["aweme_id"] = integer(a).unwrap()
                }
                self.pages(scope, Endpoint::Products, p, "product_list", |row| {
                    let pid = id(&row["id"])?;
                    let channel = opt(&row["channel_id"])?;
                    Ok(json!({
                        "id":pid,
                        "name":row["name"].as_str().filter(|s|!s.is_empty()).unwrap_or(&pid),
                        "stock":row["stock_num"],
                        "eligible":null,
                        "is_channel":(!channel.is_null()).then_some(true),
                        "image":row["img"],
                        "reasons":default_list(&row["gray_reason"]),
                        "channel_id":channel,
                        "channel_type":row["channel_type"],
                        "main_product_id":null,
                    }))
                })
            };
            let all = fetch(false);
            let eligible =
                if all["complete"] == true && !all["items"].as_array().unwrap().is_empty() {
                    fetch(true)
                } else {
                    result("可投商品")
                };
            for w in all["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .chain(eligible["warnings"].as_array().unwrap())
            {
                warn(
                    &mut r,
                    &format!("{} · {}", aid.unwrap_or("无号"), w.as_str().unwrap()),
                )
            }
            let allowed: HashSet<_> = eligible["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["id"].as_str().unwrap())
                .collect();
            let all_rows = all["items"].as_array().unwrap();
            if allowed
                .iter()
                .any(|a| !all_rows.iter().any(|r| r["id"] == *a))
            {
                warn(&mut r, "可投商品在两次查询之间已变更")
            }
            for row in all_rows {
                let pid = row["id"].as_str().unwrap();
                let pos = *positions.entry(pid.into()).or_insert_with(|| {
                    let mut base = row.clone();
                    base["eligible"] = json!(false);
                    base["author_ids"] = json!([]);
                    base["channels"] = json!([]);
                    let items = r["items"].as_array_mut().unwrap();
                    items.push(base);
                    items.len() - 1
                });
                let base = &mut r["items"][pos];
                if let Some(a) = aid {
                    push(&mut base["author_ids"], json!(a))
                }
                if !row["channel_id"].is_null() {
                    for key in ["channel_id", "channel_type", "is_channel"] {
                        base[key] = row[key].clone()
                    }
                    push(
                        &mut base["channels"],
                        json!({"account_id":aid,"channel_id":row["channel_id"],"channel_type":row["channel_type"]}),
                    )
                }
                if allowed.contains(pid) {
                    base["eligible"] = json!(true)
                }
            }
        }
        if r["complete"] != true {
            for row in r["items"].as_array_mut().unwrap() {
                if row["eligible"] == false {
                    row["eligible"] = Value::Null
                }
            }
        }
        r
    }
}
