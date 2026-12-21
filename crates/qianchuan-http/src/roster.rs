use crate::{
    Ctx,
    http::{Error, Reader},
    pages::push,
    valid_id,
};
use aixkom_store::{BatchChange, BatchTable};
use serde_json::{Value, json};
use std::collections::HashSet;

pub fn eligibility(p: &Value) -> Option<bool> {
    if p["authorized"] == false
        || p["eligible"] == false
        || p["occupied"] == true
        || p["limited"] == true
        || !p["reasons"].as_array().is_none_or(Vec::is_empty)
    {
        Some(false)
    } else if p["authorized"] == true
        && p["eligible"] == true
        && p["occupied"] == false
        && p["limited"] == false
    {
        Some(true)
    } else {
        None
    }
}
pub(crate) fn handle_id(s: &str) -> bool {
    (1..=80).contains(&s.len())
        && !s.contains("...")
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
}
impl Reader {
    pub fn roster(&self, pid: &str) -> Result<Value, Error> {
        if !(6..=20).contains(&pid.len()) || !(6..=20).contains(&self.advertiser.len()) {
            return Err(Error::local(
                "API 候选号查询须绑定当前投放户及完整商品 ID。",
            ));
        }
        let page = self.accounts(pid)?;
        let mut warnings: Vec<String> = page["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().into())
            .collect();
        let mut enumerated = page["complete"] == true && warnings.is_empty();
        let mut accounts: Vec<Value> = Vec::new();
        for p in page["items"].as_array().unwrap() {
            let h = p["show_id"].as_str().unwrap_or("");
            let aid = p["id"].as_str().unwrap_or("");
            if !handle_id(h) || aid.len() > 20 || !valid_id(aid) {
                warnings.push("有候选账号缺少完整的公开抖音号或平台账号 ID。".into());
                enumerated = false;
                continue;
            }
            let allowed = eligibility(p);
            let reason = match allowed {
                None => {
                    let unknown: Vec<_> = [
                        ("authorized", "授权状态"),
                        ("eligible", "本款可投资格"),
                        ("occupied", "计划占用状态"),
                        ("limited", "投放限制"),
                    ]
                    .into_iter()
                    .filter_map(|(k, s)| p[k].as_bool().is_none().then_some(s))
                    .collect();
                    let s = format!("千川 API 未确认{}。", unknown.join("、"));
                    warnings.push(format!("{h} · {s}"));
                    s
                }
                Some(false) => {
                    let reasons: Vec<_> = [
                        (p["authorized"] == false, "未获授权"),
                        (p["occupied"] == true, "已被计划占用"),
                        (p["limited"] == true, "有投放限制"),
                    ]
                    .into_iter()
                    .filter_map(|(a, b)| a.then_some(b))
                    .collect();
                    if reasons.is_empty() {
                        "千川 API 显示本款不可投。".into()
                    } else {
                        reasons.join("、")
                    }
                }
                Some(true) => String::new(),
            };
            if let Some(prior) = accounts
                .iter_mut()
                .find(|a| a["id"].as_str().unwrap().eq_ignore_ascii_case(h))
            {
                for k in [
                    "api_id",
                    "eligible",
                    "mall",
                    "authorized",
                    "occupied",
                    "limited",
                ] {
                    prior[k] = Value::Null
                }
                prior["issue"] = json!("duplicate");
                prior["reason"] = json!("同一公开抖音号出现多条候选记录，账号身份不唯一。");
                warnings.push(format!("{h} 在本款候选列表中重复，请核对账号身份。"));
                continue;
            }
            accounts.push(json!({
                "id":h,
                "name":p["name"],
                "api_id":aid,
                "eligible":allowed,
                "reason":reason,
                "mall":p["mall"],
                "authorized":p["authorized"],
                "occupied":p["occupied"],
                "limited":p["limited"],
            }))
        }
        let eligible: Vec<_> = accounts.iter().filter(|a| a["eligible"] == true).collect();
        if !eligible.iter().any(|a| a["mall"] == true)
            && eligible.iter().any(|a| a["mall"].is_null())
        {
            warnings.push("本款可用抖音号的商城资格尚未核实。".into())
        }
        let complete = page["complete"] == true && warnings.is_empty();
        let mut seen = HashSet::new();
        warnings.retain(|w| seen.insert(w.clone()));
        let summary = if warnings.is_empty() {
            if complete {
                "已按商品 ID 读取完整候选号。"
            } else {
                "本款候选号分页尚未读全。"
            }
            .into()
        } else {
            warnings.join("；")
        };
        let mut r = json!({
            "product_id":pid,
            "account_id":self.advertiser,
            "accounts":accounts,
            "accounts_complete":complete,
            "roster_complete":enumerated,
            "source":"api",
            "requires_mall":true,
            "rate_limited":page["rate_limited"]==true,
            "message":format!("千川 API · {summary}"),
        });
        for k in ["permission_denied", "service_unavailable", "retry_after"] {
            if let Some(v) = page.get(k) {
                r[k] = v.clone()
            }
        }
        Ok(r)
    }
}
pub(crate) fn remember(ctx: &Ctx, r: &Value, stamp: f64, handles: &[String]) -> Result<(), Error> {
    remember_for(
        &ctx.store,
        &ctx.principal,
        &ctx.reader.advertiser,
        r,
        stamp,
        handles,
    )
}
pub(crate) fn remember_for(
    store: &aixkom_store::Store,
    principal: &str,
    advertiser: &str,
    r: &Value,
    stamp: f64,
    handles: &[String],
) -> Result<(), Error> {
    remember_stopped(store, principal, advertiser, r, stamp, handles, false)
}
#[allow(clippy::too_many_arguments)]
pub(crate) fn remember_stopped(
    store: &aixkom_store::Store,
    principal: &str,
    advertiser: &str,
    r: &Value,
    stamp: f64,
    handles: &[String],
    stopped: bool,
) -> Result<(), Error> {
    let owner = format!("{principal}:{advertiser}");
    let key = [json!(owner), r["product_id"].clone()];
    let scope: Value =
        serde_json::from_str(&aixkom_store::roster_scope_key(handles.to_vec())).unwrap();
    let attempt_key = [key[0].clone(), key[1].clone(), scope.clone()];
    let resolved = crate::jobs::confirmed_product_outcome(
        r,
        advertiser,
        r["product_id"].as_str().unwrap_or(""),
    ) || selection(
        r,
        r["accounts"]
            .as_array()
            .ok_or_else(|| Error::local("候选号列表格式无效。"))?,
        handles,
    )
    .1;
    store.batch_transaction(|tx|{
        let old=tx.read().batch_row(BatchTable::RosterObservation,&key)?;
        if !stopped&&old.as_ref().is_none_or(|m|m["observed"].as_f64().unwrap_or(0.0)<=stamp){
            let mut merged=scope.clone();
            if r["roster_complete"]==true&&!handles.is_empty()&&let Some(m)=old&&m["data"]["roster_complete"]==true&&(0.0..86400.0).contains(&(stamp-m["observed"].as_f64().unwrap_or(0.0)))&&let Some(earlier)=m["scope"].as_array(){
                if earlier.is_empty(){merged=json!([])}else{let mut all=std::collections::BTreeSet::from_iter(handles.iter().cloned());all.extend(earlier.iter().filter_map(Value::as_str).map(str::to_string));merged=json!(all)}
            }
            let row=json!({"owner":owner,"product":key[1],"scope":merged,"observed":stamp,"data":r});
            tx.apply(&[BatchChange::Upsert(BatchTable::RosterObservation,row.as_object().unwrap())])?;
        }
        let previous=tx.read().batch_row(BatchTable::RosterAttempt,&attempt_key)?;
        if previous.is_none_or(|m|m["observed"].as_f64().unwrap_or(0.0)<=stamp){
            if resolved{tx.apply(&[BatchChange::Delete(BatchTable::RosterAttempt,&attempt_key)])?}
            else{let row=json!({
                "owner":owner,
                "product":key[1],
                "scope":scope,
                "observed":stamp,
                "retry_at":r["retry_after_at"].as_f64().unwrap_or(stamp+900.0),
                "data":r,
            });tx.apply(&[BatchChange::Upsert(BatchTable::RosterAttempt,row.as_object().unwrap())])?}
        }
        Ok(())
    })
        .map_err(|_| Error::local("候选号缓存保存失败。"))
}
pub(crate) fn cached(ctx: &Ctx, p: &Value) -> Result<Value, Error> {
    cached_for(&ctx.store, &ctx.principal, &ctx.reader.advertiser, "api", p)
}
pub(crate) fn cached_for(
    store: &aixkom_store::Store,
    principal: &str,
    owner: &str,
    mode: &str,
    p: &Value,
) -> Result<Value, Error> {
    cached_with_legacy(store, principal, owner, mode, p, None)
}
pub(crate) fn cached_with_legacy(
    store: &aixkom_store::Store,
    principal: &str,
    owner: &str,
    mode: &str,
    p: &Value,
    legacy: Option<&dyn crate::jobs::LegacyRosterReader>,
) -> Result<Value, Error> {
    let handles = crate::handles(&p["account_ids"], true)?;
    let products = crate::products(p.get("products").unwrap_or(&p["product_ids"]))?;
    if products.is_empty() || products.iter().any(|(pid, _)| pid.len() < 6) {
        return Err(Error::local("请先选择要读取可选抖音号的商品。"));
    }
    let rows = cached_rows(
        (store, principal, owner),
        &products,
        &handles,
        Some(mode),
        legacy,
        crate::now(),
    )?;
    let mut job = json!({
        "job_id":"",
        "state":"cached",
        "advertiser_id":owner,
        "account_ids":handles,
        "read_mode":mode,
        "cancel_requested":false,
        "rows":rows,
        "attempt":1,
    });
    summarize(&mut job);
    Ok(job)
}
pub(crate) fn cached_rows(
    (store, principal, owner): (&aixkom_store::Store, &str, &str),
    products: &[(String, String)],
    handles: &[String],
    source: Option<&str>,
    legacy: Option<&dyn crate::jobs::LegacyRosterReader>,
    stamp: f64,
) -> Result<Vec<Value>, Error> {
    let scope: Value =
        serde_json::from_str(&aixkom_store::roster_scope_key(handles.to_vec())).unwrap();
    let mut rows = Vec::new();
    let mut watermarks = std::collections::HashMap::new();

    for (pid, name) in products {
        let key = [json!(format!("{principal}:{owner}")), json!(pid)];
        let (old, attempt) = if owner.is_empty() {
            (None, None)
        } else {
            store
                .read_snapshot(|s| {
                    Ok((
                        s.batch_row(BatchTable::RosterObservation, &key)?,
                        s.batch_row(
                            BatchTable::RosterAttempt,
                            &[key[0].clone(), key[1].clone(), scope.clone()],
                        )?,
                    ))
                })
                .map_err(|_| Error::local("候选号缓存读取失败。"))?
        };
        watermarks.insert(
            pid.clone(),
            old.as_ref()
                .and_then(|r| r["observed"].as_f64())
                .unwrap_or(0.)
                .max(
                    attempt
                        .as_ref()
                        .and_then(|r| r["observed"].as_f64())
                        .unwrap_or(0.),
                ),
        );
        let mut row = json!({
            "product_id":pid,
            "name":name,
            "status":"pending",
            "account_id":"",
            "accounts_complete":false,
            "roster_complete":false,
            "accounts":[],
            "message":"",
            "source":"",
        });
        if let Some(m) = attempt
            && m["data"]["product_id"] == pid.as_str()
            && m["data"]["account_id"] == owner
            && m["data"]["accounts"].is_array()
            && (source.is_some() || !outdated_managed_result(&m["data"], handles))
        {
            let seen = m["observed"].as_f64().unwrap_or(0.0);
            row = m["data"].clone();
            row["name"] = json!(name);
            row["status"] = row.get("status").cloned().unwrap_or(json!("partial"));
            row["cache_source"] = json!("attempt");
            row["evidence_at"] = json!(seen);
            row["last_attempt_at"] = json!(seen);
            row["retry_after_at"] = m["retry_at"].clone();
            row["selection_ready"] = json!(false);
            row["read_attempted"] = json!(false);
            if old
                .as_ref()
                .is_none_or(|m| m["observed"].as_f64().unwrap_or(0.0) <= seen)
            {
                rows.push(row);
                continue;
            }
        }
        if let Some(old) = old {
            let r = &old["data"];
            let observed = old["observed"].as_f64().unwrap_or(0.0);
            let scope = old["scope"].as_array();
            let actors = r["accounts"].as_array();
            if (0.0..86400.0).contains(&(stamp - observed))
                && crate::jobs::confirmed_product_outcome(r, owner, pid)
            {
                row = r.clone();
                row["name"] = json!(name);
                row["cache_source"] = json!("local");
                row["evidence_at"] = json!(observed);
                row["expires_at"] = json!(observed + 86400.);
                row["read_attempted"] = json!(false);
                let (reasons, resolved) =
                    selection(&row, row["accounts"].as_array().unwrap(), handles);
                row["selection_ready"] = json!(resolved && reasons.is_empty());
                row["selection_reason"] = json!(reasons.join(" "));
                rows.push(row);
                continue;
            }
            if (0.0..86400.0).contains(&(stamp - observed))
                && r["account_id"] == owner
                && r["product_id"] == pid.as_str()
                && source.is_none_or(|source| r["source"] == source)
                && r["roster_complete"] == true
                && scope.is_some_and(|s| {
                    s.is_empty()
                        || !handles.is_empty() && handles.iter().all(|h| s.contains(&json!(h)))
                })
                && let Some(actors) = actors
            {
                let (reasons, resolved) = selection(r, actors, handles);
                if resolved {
                    row = r.clone();
                    row["status"] = json!("complete");
                    if source.is_none() {
                        row.as_object_mut().unwrap().remove("diagnostic");
                    }
                    row["selection_ready"] = json!(reasons.is_empty());
                    row["selection_reason"] = json!(reasons.join(" "));
                    row["name"] = json!(name);
                    row["cache_source"] = json!("local");
                    row["evidence_at"] = json!(observed);
                    row["expires_at"] = json!(observed + 86400.0);
                    row["read_attempted"] = json!(false);
                }
            }
        }
        rows.push(row)
    }
    if !owner.is_empty()
        && !handles.is_empty()
        && let Some(reader) = legacy
    {
        let missing: Vec<String> = rows
            .iter()
            .filter(|r| r["cache_source"].is_null())
            .filter_map(|r| r["product_id"].as_str().map(str::to_owned))
            .collect();
        if !missing.is_empty() {
            let proofs = reader
                .read(owner, &missing, handles, stamp)
                .map_err(|e| Error::local(&e.message))?;
            for row in &mut rows {
                let pid = row["product_id"].as_str().unwrap();
                if !missing.iter().any(|id| id == pid) {
                    continue;
                }
                if let Some(proof) = proofs.get(pid)
                    && let Some(hit) = legacy_row_with_validated_handles(
                        &proof.0,
                        owner,
                        pid,
                        row["name"].as_str().unwrap_or(""),
                        handles,
                        stamp,
                        source.is_none(),
                    )
                    && hit["evidence_at"].as_f64().unwrap() > watermarks[pid]
                {
                    *row = hit;
                }
            }
        }
    }
    Ok(rows)
}

fn outdated_managed_result(row: &Value, handles: &[String]) -> bool {
    matches!(row["source"].as_str(), Some("web" | "web+api"))
        && row["accounts"].as_array().is_some_and(|accounts| {
            accounts.iter().any(|account| {
                account["id"]
                    .as_str()
                    .is_some_and(|id| handles.iter().any(|h| h == id))
                    && account["eligible"].is_null()
                    && !qianchuan_domain::truthy(&account["issue"])
                    && account["authorization_status"] == "on_delivery"
                    && account["reason"]
                        == "官方显示「投放即生效 / 已开启托管授权」，当前尚未显示已生效授权。"
            })
        })
}

pub(crate) fn selection(r: &Value, actors: &[Value], handles: &[String]) -> (Vec<String>, bool) {
    if r["evidence_scope"] == "selection" {
        let mut expected = handles.to_vec();
        expected.sort();
        let mut prior = r["evidence_handles"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        prior.sort();
        let same = !handles.is_empty() && expected == prior;
        return (
            if same {
                vec![]
            } else {
                vec!["上次批次仅记录了当时所选抖音号组合。".into()]
            },
            same,
        );
    }
    if r["roster_complete"] != true {
        return (
            vec![
                r["message"]
                    .as_str()
                    .unwrap_or("本款候选名单、商品或投放户尚未读全。")
                    .to_owned(),
            ],
            false,
        );
    }
    let mut reasons = Vec::new();
    let mut resolved = true;
    let mut mall = Vec::new();
    for h in handles {
        match actors.iter().find(|a| a["id"] == *h) {
            None => reasons.push(format!("{h} · 本款完整候选名单中没有该号。")),
            Some(a) if a["eligible"] != true => {
                if a["eligible"].is_null() {
                    resolved = false
                }
                reasons.push(format!(
                    "{h} · {}",
                    a["reason"].as_str().unwrap_or("该号的可投资格尚未核实。")
                ))
            }
            Some(a) => mall.push(a),
        }
    }
    if handles.is_empty() {
        resolved = r["accounts_complete"] == true;
        reasons.push("尚未勾选抖音号。".into())
    } else if reasons.is_empty()
        && r["requires_mall"] == true
        && !mall.iter().any(|a| a["mall"] == true)
    {
        for a in mall {
            let h = a["id"].as_str().unwrap_or("");
            let msg = if a["mall"].is_null() {
                resolved = false;
                "未核实可投商城。"
            } else {
                "平台显示不可投商城。"
            };
            reasons.push(format!("{h} · {msg}"))
        }
    }
    (reasons, resolved)
}
pub(crate) fn summarize(job: &mut Value) {
    let rows = job["rows"].as_array().unwrap();
    let mut counts = json!({});
    let mut summary = Vec::<Value>::new();
    for row in rows {
        let state = row["status"].as_str().unwrap();
        counts[state] = json!(counts[state].as_u64().unwrap_or(0) + 1);
        for a in row["accounts"].as_array().unwrap() {
            if !summary.iter().any(|s| s["id"] == a["id"]) {
                summary.push(json!({
                    "id":a["id"],
                    "name":a["name"],
                    "eligible_product_ids":[],
                    "ineligible_product_ids":[],
                    "unknown_product_ids":[],
                    "mall_product_ids":[],
                }))
            }
        }
    }
    for s in &mut summary {
        for r in rows {
            let a = r["accounts"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["id"] == s["id"]);
            let state = if r["roster_complete"] != true {
                None
            } else {
                a.map_or(Some(false), |a| a["eligible"].as_bool())
            };
            let k = match state {
                None => "unknown_product_ids",
                Some(true) => "eligible_product_ids",
                Some(false) => "ineligible_product_ids",
            };
            push(&mut s[k], r["product_id"].clone());
            if state == Some(true) && a.is_some_and(|a| a["mall"] == true) {
                push(&mut s["mall_product_ids"], r["product_id"].clone())
            }
        }
    }
    let count = |key: &str, val: Value| rows.iter().filter(|r| r[key] == val).count();
    let mut fields = json!({"counts":counts,"accounts":summary,"total":rows.len(),"cached_count":count("cache_source",json!("local"))+count("cache_source",json!("legacy")),"attempt_count":count("cache_source",json!("attempt")),"legacy_count":count("cache_source",json!("legacy")),
    "read_count":count("read_attempted",json!(true)),"undispatched_count":count("undispatched",json!(true)),"remaining_count":rows.iter().filter(|r|matches!(r["status"].as_str(),Some("pending"|"reading"))).count(),
    "processed":rows.iter().filter(|r|matches!(r["status"].as_str(),Some("complete"|"partial"|"failed"|"skipped"))).count(),
    "retry_product_ids":rows.iter().filter(|r|if job["read_mode"]=="api" {matches!(r["status"].as_str(),Some("partial"|"cancelled"|"failed"))}else{can_retry(r,&crate::handles(&job["account_ids"],true).unwrap_or_default())}).map(|r|&r["product_id"]).collect::<Vec<_>>(),"recheck_product_ids":rows.iter().filter(|r|!r["product_outcome"].is_null()).map(|r|&r["product_id"]).collect::<Vec<_>>()});
    job.as_object_mut()
        .unwrap()
        .append(fields.as_object_mut().unwrap())
}
pub(crate) fn can_retry(row: &Value, handles: &[String]) -> bool {
    if row["evidence_scope"] == "selection" || !handles.is_empty() && row["roster_complete"] == true
    {
        return !selection(row, row["accounts"].as_array().unwrap(), handles).1;
    }
    matches!(
        row["status"].as_str(),
        Some("partial" | "failed" | "cancelled")
    ) || row["status"] == "complete" && row["accounts_complete"] != true
}
pub fn legacy_row(
    proof: &Value,
    owner: &str,
    pid: &str,
    name: &str,
    handles: &[String],
    now: f64,
) -> Option<Value> {
    legacy_row_with_validated_handles(proof, owner, pid, name, handles, now, false)
}

fn legacy_row_with_validated_handles(
    proof: &Value,
    owner: &str,
    pid: &str,
    name: &str,
    handles: &[String],
    now: f64,
    validated_handles: bool,
) -> Option<Value> {
    let stamp = proof
        .get("evidence_at")
        .unwrap_or(&proof["checked_at"])
        .as_f64()?;
    let expiry = proof["expires_at"].as_f64()?;
    if handles.is_empty()
        || proof["source"] != "legacy_batch"
        || proof["evidence_scope"] != "selection"
        || proof["product_id"] != pid
        || proof["account_id"] != owner
        || proof["selection_ready"] != true
        || !stamp.is_finite()
        || !expiry.is_finite()
        || !(stamp > 0. && stamp <= now && now < expiry.min(stamp + 86400.))
    {
        return None;
    }
    let evidence_handles = proof
        .get("evidence_handles")
        .unwrap_or(&proof["selected_account_ids"]);
    let group = if validated_handles {
        // By exact set equality below, a cached group inherits the request's validation.
        evidence_handles
            .as_array()?
            .iter()
            .map(|h| h.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()?
    } else {
        crate::handles(evidence_handles, false).ok()?
    };
    let mut a = group.clone();
    a.sort();
    let mut b = handles.to_vec();
    b.sort();
    if a != b {
        return None;
    }
    let origin = proof["legacy_origin"].as_str()?;
    if !matches!(origin, "official_selection" | "saved_selection") {
        return None;
    }
    let eligible = if origin == "official_selection" {
        json!(true)
    } else {
        Value::Null
    };
    let accounts = proof["accounts"].as_array()?;
    let mut seen = HashSet::new();
    if accounts.len() != group.len()
        || accounts.iter().any(|r| {
            r["id"]
                .as_str()
                .is_none_or(|h| !group.iter().any(|g| g == h) || !seen.insert(h))
                || r.get("eligible") != Some(&eligible)
                || r.get("issue").is_some_and(|v| match v {
                    Value::Null => false,
                    Value::Bool(b) => *b,
                    Value::Number(n) => n.as_f64() != Some(0.),
                    Value::String(s) => !s.is_empty(),
                    Value::Array(a) => !a.is_empty(),
                    Value::Object(o) => !o.is_empty(),
                })
        })
    {
        return None;
    }
    Some(
        json!({"product_id":pid,"name":name,"status":"complete","account_id":owner,"accounts_complete":false,"roster_complete":false,"accounts":handles.iter().map(|h|json!({"id":h,"name":h,"eligible":eligible,"selected":false,"mall":null,"reason":"","issue":""})).collect::<Vec<_>>(),"message":if origin=="saved_selection"{"上次批次已选本组抖音号。"}else{"上次批次已逐款核对本组抖音号。"},"source":"legacy_batch","cache_source":"legacy","evidence_scope":"selection","legacy_origin":origin,"evidence_handles":handles,"evidence_at":stamp,"expires_at":expiry.min(stamp+86400.),"selection_ready":true,"selection_reason":"","requires_mall":false}),
    )
}
