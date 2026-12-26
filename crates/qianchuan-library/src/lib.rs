//! Local lookup orchestration. All database access goes through the R8c store.
#![forbid(unsafe_code)]
pub mod import;
mod json_error;
#[cfg(test)]
mod tests;
use aixkom_store::{BatchWrite, ReadSnapshot, Store};
use qianchuan_domain::{product_code, truthy, valid_id};
use serde_json::{Value, json};
use std::collections::BTreeSet;
type Result<T> = std::result::Result<T, aixkom_store::Error>;
fn invalid<T>(message: &'static str) -> Result<T> {
    Err(aixkom_store::Error::Invalid(message))
}
fn invalid_owned<T>(message: String) -> Result<T> {
    Err(aixkom_store::Error::Io(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        message,
    )))
}
#[derive(Clone, Copy)]
pub struct Clock {
    pub seconds: i64,
    pub micros: i64,
}
pub fn scope(owner: &Value) -> Result<String> {
    match owner.as_str() {
        Some("") => Ok("lookup:unassigned".into()),
        Some(s) if valid_id(s, 1) => Ok(format!("lookup:{s}")),
        _ => invalid("无法确认清单所属投放户，请重新选择账户。"),
    }
}
pub fn ids(value: &Value) -> Result<Vec<String>> {
    let Some(rows) = value.as_array() else {
        return invalid("请使用完整的数字商品 ID。");
    };
    let mut out = Vec::new();
    for row in rows {
        let Some(id) = row.as_str().filter(|s| valid_id(s, 6)) else {
            return invalid("请使用完整的数字商品 ID。");
        };
        if !out.iter().any(|s| s == id) {
            out.push(id.to_owned());
        }
    }
    Ok(out)
}
/// Python json.dumps(ensure_ascii=False), default separators, insertion order.
pub fn dumps(value: &Value) -> String {
    match value {
        Value::Array(a) => format!("[{}]", a.iter().map(dumps).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => format!(
            "{{{}}}",
            o.iter()
                .map(|(k, v)| format!("{}: {}", json!(k), dumps(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Number(n) if n.to_string().contains(['.', 'e', 'E']) => {
            let f = n.as_f64().unwrap_or(0.0);
            if f != 0.0 && !(1e-4..1e16).contains(&f.abs()) {
                let s = format!("{f:e}");
                let (mantissa, exp) = s.split_once('e').unwrap();
                let exp: i32 = exp.parse().unwrap();
                format!(
                    "{mantissa}e{}{exp:02}",
                    if exp < 0 { "-" } else { "+" },
                    exp = exp.abs()
                )
            } else {
                format!("{f:?}")
            }
        }
        _ => value.to_string(),
    }
}
fn read(db: &ReadSnapshot<'_>, scope: &str, name: &str) -> Result<Value> {
    db.preference(Some(scope), Some(name))?
        .map_or(Ok(Value::Null), |s| loads(&s))
}
pub fn error_message(e: &aixkom_store::Error) -> String {
    match e {
        aixkom_store::Error::Io(e) if e.kind() == std::io::ErrorKind::InvalidData => e.to_string(),
        aixkom_store::Error::Sql(e) => e.to_string(),
        _ => e.to_string(),
    }
}
fn loads(s: &str) -> Result<Value> {
    serde_json::from_str(s).map_err(|e| {
        aixkom_store::Error::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            json_error::message(s).unwrap_or_else(|| e.to_string()),
        ))
    })
}
fn save(db: &BatchWrite<'_>, scope: &str, name: &str, value: &Value) -> Result<()> {
    db.replace_preference(Some(scope), Some(name), &dumps(value))?;
    Ok(())
}
fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn fallback(v: &Value, default: Value) -> Value {
    if truthy(v) { v.clone() } else { default }
}
fn codes(db: &ReadSnapshot<'_>, ids: &[String]) -> Result<Value> {
    let mut out = json!({});
    for r in db.product_styles(&json!(ids).to_string())? {
        if let Some(id) = r.product {
            out[id] = json!({"code":r.code,"issue":r.issue,"checked_at":r.checked_at,"correction":r.correction});
        }
    }
    Ok(out)
}
fn enrich(db: &ReadSnapshot<'_>, mut catalog: Value) -> Result<Value> {
    if !truthy(&catalog) {
        return Ok(catalog);
    }
    let styles = codes(
        db,
        &array(&catalog["items"])
            .iter()
            .filter_map(|r| r["id"].as_str().map(str::to_owned))
            .collect::<Vec<_>>(),
    )?;
    if let Some(items) = catalog["items"].as_array_mut() {
        for row in items {
            let style = &styles[row["id"].as_str().unwrap_or_default()];
            if !style.is_null()
                && ["correction", "checked_at", "code", "issue"]
                    .iter()
                    .any(|k| truthy(&style[k]))
            {
                if let Some(o) = row.as_object_mut() {
                    o.shift_remove("product_code");
                    o.shift_remove("product_code_issue");
                }
                let code = fallback(&style["correction"], style["code"].clone());
                if truthy(&code) {
                    row["product_code"] = code;
                } else if truthy(&style["issue"]) {
                    row["product_code_issue"] = style["issue"].clone();
                }
            }
        }
    }
    Ok(catalog)
}
fn exclusions(db: &ReadSnapshot<'_>) -> Result<Value> {
    Ok(json!(
        db.excluded_products()?
            .iter()
            .map(|r| json!({"id":r.id,"name":r.name,"product_code":r.product_code}))
            .collect::<Vec<_>>()
    ))
}
fn catalog_reply(db: &ReadSnapshot<'_>, data: &Value, value: Value) -> Result<Value> {
    let mut value = enrich(db, value)?;
    if data["include_exclusions"] == true {
        value["excluded_products"] = exclusions(db)?;
    }
    Ok(value)
}
pub fn load_accounts(db: &ReadSnapshot<'_>, owner: &Value) -> Result<Value> {
    let scope =
        scope(owner).map_err(|_| aixkom_store::Error::Invalid("请确认抖音号列表所属的投放户。"))?;
    let mut raw = db.preference(Some(&scope), Some("douyin_accounts"))?;
    if raw.is_none() && truthy(owner) {
        raw = db.preference(Some("lookup:unassigned"), Some("douyin_accounts"))?;
    }
    let defaults = json!([]);
    let rows = match raw {
        None => defaults.clone(),
        Some(s) => serde_json::from_str(&s).unwrap_or(Value::Null),
    };
    let known=array(&rows).iter().filter(|v|v["verified_name"]==true&&v["official_name"].as_str().is_some_and(|s|!s.trim().is_empty())).cloned().collect::<Vec<_>>();
    qianchuan_domain::registry::entries(&rows, &known).map_err(|_| {
        aixkom_store::Error::Invalid("本机抖音号列表未能读取，请在「管理抖音号」中重新保存。")
    })
}
fn revision(clocks: &Value) -> i64 {
    clocks
        .as_object()
        .into_iter()
        .flat_map(|o| o.values())
        .filter_map(Value::as_i64)
        .max()
        .unwrap_or(0)
}
fn later(a: &Value, b: &Value) -> bool {
    let (a, b) = (a.to_string(), b.to_string());
    if !a.contains(['.', 'e', 'E']) && !b.contains(['.', 'e', 'E']) {
        let (an, bn) = (a.starts_with('-'), b.starts_with('-'));
        if an != bn {
            return bn;
        }
        let (a, b) = (
            a.trim_start_matches('-').trim_start_matches('0'),
            b.trim_start_matches('-').trim_start_matches('0'),
        );
        let order = a.len().cmp(&b.len()).then_with(|| a.cmp(b));
        return if an { order.is_lt() } else { order.is_gt() };
    }
    a.parse::<f64>().unwrap_or(0.) > b.parse::<f64>().unwrap_or(0.)
}
fn sql_value(v: rusqlite::types::Value) -> Value {
    use rusqlite::types::Value as S;
    match v {
        S::Null => Value::Null,
        S::Integer(v) => json!(v),
        S::Real(v) => json!(v),
        S::Text(v) => json!(v),
        S::Blob(_) => Value::Null,
    }
}
pub fn dispatch(store: &Store, action: &str, data: &Value, clock: Clock) -> Result<Value> {
    if !data.is_object() {
        return invalid_owned(format!(
            "'{}' object has no attribute 'get'",
            qianchuan_domain::python_type(data)
        ));
    }
    let scope = scope(&data["owner"])?;
    if action == "load" || action == "codes" {
        return store.read_snapshot(|db| {
            if action == "codes" { return Ok(json!({"styles":codes(db, &ids(&data["product_ids"])?)?})); }
            let others = db.other_catalogs(Some(&scope))?.into_iter().filter(|r| r.count.is_some_and(|n|n != 0)).map(|r|json!({"owner":if r.account=="lookup:unassigned" { "" } else { &r.account[7..] },"label":sql_value(r.label),"updated_at":sql_value(r.updated_at),"count":r.count})).collect::<Vec<_>>();
            let mut recent = read(db, &scope, "last_review")?;
            if !truthy(&recent) && !truthy(&data["owner"]) { recent = db.latest_review()?.map_or(Ok(Value::Null), |s|loads(&s))?; }
            Ok(json!({"catalog":enrich(db, read(db,&scope,"catalog")?)?,"authors":read(db,&scope,"authors")?,"excluded_products":exclusions(db)?,"last_review":recent,"plan_import":read(db,&scope,"plan_import")?,"campaign_switches":fallback(&read(db,&scope,"campaign_switches")?,json!({})),"campaign_revision":revision(&read(db,&scope,"campaign_switch_times")?),"product_ids":fallback(&read(db,&scope,"product_ids")?,json!([])),"other_lists":others}))
        });
    }
    store.batch_transaction(|tx| {
        let db = tx.read();
        match action {
            "correct_codes" => {
                let Some(changes) = data["changes"].as_object().filter(|o|!o.is_empty()) else { return invalid("请指定要校正的商品货号。"); };
                let mut entries = Vec::new();
                for (id,raw) in changes {
                    if !valid_id(id,6) || !raw.is_string() || (!raw.as_str().unwrap().trim().is_empty() && product_code(raw).is_empty()) { return invalid("请核对商品 ID 和完整货号。"); }
                    entries.push((id.clone(), product_code(raw)));
                }
                for (id,code) in &entries { tx.correct_style(Some(id),code)?; }
                Ok(json!({"styles":codes(&db,&entries.into_iter().map(|(id,_)|id).collect::<Vec<_>>())?}))
            }
            "campaign_switches" => {
                if !truthy(&data["owner"]) { return invalid("请先选定要记住设置的投放户。"); }
                let Some(changes) = data["changes"].as_object().filter(|o|!o.is_empty() && o.iter().all(|(k,v)| ["smart_coupon","aigc_creative","commission"].contains(&k.as_str()) && v.as_str().is_some_and(|s|["keep","on","off"].contains(&s)))) else { return invalid("请选择智能优惠券、AIGC 动态创意或含达人佣金出价的有效选项。"); };
                let stamp = &data["selected_at"];
                if !stamp.is_null() && !stamp.as_i64().is_some_and(|n|n>0 && n<1_i64<<53) { return invalid("无法核实本次投放设置的选择顺序。"); }
                let mut prior = read(&db,&scope,"campaign_switches")?;
                let mut clocks = fallback(&read(&db,&scope,"campaign_switch_times")?,json!({}));
                if prior.is_null() || data["if_absent"] != true {
                    let stamp = stamp.as_i64().unwrap_or(clock.micros.max(revision(&clocks)+1));
                    let mut applied = false;
                    for (k,v) in changes {
                        if stamp >= clocks[k].as_i64().unwrap_or(0) {
                            if !truthy(&prior) { prior=json!({}); }
                            prior[k]=v.clone(); clocks[k]=json!(stamp); applied=true;
                        }
                    }
                    if applied { save(tx,&scope,"campaign_switches",&prior)?; save(tx,&scope,"campaign_switch_times",&clocks)?; }
                }
                Ok(json!({"campaign_switches":fallback(&prior,json!({})),"campaign_revision":revision(&clocks)}))
            }
            "exclude" | "restore" => {
                let ids = ids(&data["product_ids"])?;
                if ids.is_empty() { return invalid("请勾选商品或粘贴商品 ID。"); }
                let catalog = if action=="exclude" { read(&db,&scope,"catalog")? } else { Value::Null };
                let mut changed = 0;
                for id in ids {
                    if action=="restore" { changed+=tx.delete_excluded(Some(&id))?; }
                    else {
                        let row = array(&catalog["items"]).iter().rev().find(|r|r["id"]==id);
                        changed+=tx.insert_excluded(Some(&id),row.and_then(|r|r["name"].as_str()).unwrap_or(""),row.and_then(|r|r["product_code"].as_str()).unwrap_or(""))?;
                    }
                }
                Ok(json!({"excluded_products":exclusions(&db)?,"changed":changed}))
            }
            "authors" => {
                let allowed = load_accounts(&db,&data["owner"])?;
                let Some(values) = data["authors"].as_array().filter(|rows|rows.iter().all(|v|v.is_string() && array(&allowed).iter().any(|a|a["id"]==*v))) else { return invalid("请选择本店可核对的抖音号。"); };
                let mut out=Vec::new(); for v in values { if !out.contains(v) {out.push(v.clone());} }
                save(tx,&scope,"authors",&json!(out))?; Ok(json!({}))
            }
            "product_ids" => { save(tx,&scope,"product_ids",&json!(ids(&data["product_ids"]) ?))?; Ok(json!({})) }
            "catalog" | "reuse" => {
                let seed=action=="catalog" && data["if_absent"]==true;
                if seed { let existing=read(&db,&scope,"catalog")?; if !existing.is_null() { return catalog_reply(&db,data,existing); } }
                let catalog = if action=="reuse" {
                    let existing=read(&db,&self::scope(&data["from_owner"])?,"catalog")?;
                    if !truthy(&existing) { return invalid("这份清单已不可用，请重新选择。"); } existing
                } else {
                    let (Some(rows),Some(label))=(data["items"].as_array(),data["label"].as_str().filter(|s|!s.trim().is_empty())) else {return invalid("未取得完整的商品清单。");};
                    let mut items=serde_json::Map::new();
                    for row in rows {
                        let Some(id)=row["id"].as_str().filter(|s|valid_id(s,6)) else {return invalid("商品清单里有无法识别的 ID，上次清单已保留。");};
                        let mut item=json!({}); for k in ["id","name","product_code","product_code_issue"] {if row[k].is_string() {item[k]=row[k].clone();}}
                        items.insert(id.into(),item);
                    }
                    let captured=data.get("captured_at").unwrap_or(&Value::Null).as_i64().or_else(||(!data.as_object().unwrap().contains_key("captured_at")).then_some(clock.seconds));
                    let Some(captured)=captured.filter(|n|*n>0 && *n<=clock.seconds) else {return invalid("无法确认商品清单的读取时间。");};
                    json!({"items":items.into_values().collect::<Vec<_>>(),"label":label,"updated_at":captured})
                };
                for row in array(&catalog["items"]) {
                    let id=row["id"].as_str().unwrap_or_default();
                    if !valid_id(id,6) {return invalid("商品清单含无效商品 ID，货号未更新。");}
                    let issue=row["product_code_issue"].as_str().unwrap_or("");
                    let code=if issue.is_empty() {product_code(&row["product_code"])} else {""};
                    if !code.is_empty() || !issue.is_empty() {tx.observe_style(Some(id),code,issue,0)?;}
                }
                save(tx,&scope,"catalog",&catalog)?; if !seed {save(tx,&scope,"product_ids",&json!([]))?;}
                catalog_reply(&db,data,catalog)
            }
            _ => invalid("无法识别这项清单操作。"),
        }
    })
}
pub fn lookup_payload(store: &Store, data: &Value) -> Result<Value> {
    let key = if truthy(&data["shop_products"]) {
        "shop_products"
    } else {
        "product_ids"
    };
    let Some(rows) = data[key].as_array().filter(|r| !r.is_empty()) else {
        return Ok(data.clone());
    };
    store.read_snapshot(|db| {
        let excluded = db.excluded_ids()?;
        let kept: Vec<_> = rows
            .iter()
            .filter(|r| {
                let id = if r.is_object() { &r["id"] } else { r };
                !excluded.iter().any(|e| e.as_deref() == id.as_str())
            })
            .cloned()
            .collect();
        if kept.is_empty() {
            return invalid("所选商品均已排除。请在「放大商品清单」中恢复需要查漏的商品。");
        }
        let mut out = data.clone();
        out[key] = json!(kept);
        Ok(out)
    })
}
fn source(v: &Value) -> &'static str {
    match v.as_str().unwrap_or("") {
        "scan" | "web" => "web",
        "api" => "api",
        "dual" => "dual",
        "import" => "import",
        _ => "legacy",
    }
}
fn review_sources(record: &mut Value) {
    let default = source(&record["source"]);
    let scope = record.get("scope").cloned().unwrap_or(json!(""));
    let mut sources = BTreeSet::new();
    if let Some(rows) = record["items"].as_array_mut() {
        for row in rows {
            let s = row.get("source").map_or(default, source);
            sources.insert(s);
            row["source"] = json!(s);
            if row.get("source_scope").is_none() {
                row["source_scope"] = scope.clone();
            }
        }
    }
    record["source"] = json!(if sources.len() == 1 {
        *sources.first().unwrap()
    } else {
        "mixed"
    });
}
pub fn save_review(
    store: &Store,
    result: &Value,
    captured: Option<&Value>,
    imported: bool,
    supplement: bool,
    clock: Clock,
) -> Result<()> {
    if !result.is_object() {
        return invalid_owned(format!(
            "'{}' object has no attribute 'get'",
            qianchuan_domain::python_type(result)
        ));
    }
    let Some(owner) = result["advertiser_id"].as_str().filter(|s| valid_id(s, 6)) else {
        return Ok(());
    };
    let origin = if imported {
        "import"
    } else {
        source(&result["source"])
    };
    let mut rows = Vec::new();
    let actors = |values: &Value, optional: bool| -> Result<Vec<Value>> {
        let empty = json!([]);
        array(values).iter().filter(|m|m["status"].as_str().is_some_and(|s|["covered","missing","review"].contains(&s))).map(|m|Ok(json!({"id":m["id"],"status":m["status"],"plan_ids":ids(if optional {m.get("plan_ids").unwrap_or(&empty)}else{&m["plan_ids"]})?}))).collect()
    };
    for p in array(&result["items"]) {
        if !p.is_object() {
            return invalid_owned(format!(
                "'{}' object has no attribute 'get'",
                qianchuan_domain::python_type(p)
            ));
        }
        if !p["id"].as_str().is_some_and(|s| valid_id(s, 6)) {
            return Ok(());
        }
        if array(&p["accounts"]).iter().any(|a| {
            a["status"]
                .as_str()
                .is_some_and(|s| ["covered", "missing", "review"].contains(&s))
                && a.get("id").is_none()
        }) {
            return invalid("'id'");
        }
        if array(&p["accounts"]).iter().any(|a| {
            a["status"]
                .as_str()
                .is_some_and(|s| ["covered", "missing", "review"].contains(&s))
                && a.get("plan_ids").is_none()
        }) {
            return invalid("'plan_ids'");
        }
        if p.get("status").is_none() {
            return invalid("'status'");
        }
        let actors = actors(&p["accounts"], false)?;
        let mut plans: BTreeSet<_> = ids(p["product_plans"].get("plan_ids").unwrap_or(&json!([])))?
            .into_iter()
            .collect();
        for m in &actors {
            plans.extend(ids(&m["plan_ids"])?);
        }
        let mut row = json!({"id":p["id"],"name":fallback(&p["name"],p["id"].clone()),"status":p["status"],"accounts":actors,"plan_ids":plans,"product_status":if plans.is_empty(){p["product_plans"].get("status").cloned().unwrap_or(json!("review"))}else{json!("listed")},"source":if imported {"import"}else{p.get("source").map_or(origin,source)},"source_scope":p.get("source_scope").or_else(||result.get("scope")).cloned().unwrap_or(json!(""))});
        if truthy(&p["coverage_accounts"]) {
            row["coverage_accounts"]=json!(array(&p["coverage_accounts"]).iter().filter(|a|a["status"].as_str().is_some_and(|s|["covered","missing","review"].contains(&s))).map(|a|Ok(json!({"id":a["id"],"status":a["status"],"plan_ids":ids(a.get("plan_ids").unwrap_or(&json!([])))?}))).collect::<Result<Vec<_>>>()?);
        }
        if p["coverage_account_ids"]
            .as_array()
            .is_some_and(|a| a.iter().all(Value::is_string))
        {
            row["coverage_account_ids"] = p["coverage_account_ids"].clone();
        }
        if truthy(&p["action_blocked"]) || truthy(&p["product_plans"]["conflict"]) {
            row["blocked"] = json!(true);
        }
        rows.push(row);
    }
    if rows.is_empty()
        || !(imported
            || supplement
            || rows
                .iter()
                .any(|r| truthy(&r["plan_ids"]) || r["status"] != "review"))
    {
        return Ok(());
    }
    let at = match captured.filter(|v| truthy(v)) {
        None => json!(clock.seconds),
        Some(Value::Bool(v)) => json!(i64::from(*v)),
        Some(Value::Number(n)) if !n.to_string().contains(['.', 'e', 'E']) => {
            Value::Number(n.clone())
        }
        Some(Value::Number(n)) => {
            serde_json::from_str(&format!("{:.0}", n.as_f64().unwrap().trunc()))?
        }
        Some(Value::String(s)) => {
            match serde_json::from_str::<Value>(s.trim().trim_start_matches('+')) {
                Ok(v) if v.is_number() && !v.to_string().contains(['.', 'e', 'E']) => v,
                _ => {
                    return invalid_owned(format!("invalid literal for int() with base 10: '{s}'"));
                }
            }
        }
        Some(v) => {
            return invalid_owned(format!(
                "int() argument must be a string, a bytes-like object or a real number, not '{}'",
                qianchuan_domain::python_type(v)
            ));
        }
    };
    if result.get("accounts").is_none() {
        return invalid("'accounts'");
    }
    let mut record = json!({"owner":owner,"at":at,"scope":result.get("scope").cloned().unwrap_or(json!("")),"source":origin,"accounts":array(&result["accounts"]).iter().map(|a|json!({"id":a["id"],"name":a["name"]})).collect::<Vec<_>>(),"items":rows});
    let scope = scope(&json!(owner))?;
    let key = if imported {
        "plan_import"
    } else {
        "last_review"
    };
    store.batch_transaction(|tx| {
        let db = tx.read();
        let mut previous = read(&db, &scope, key)?;
        if !previous.is_null() {
            review_sources(&mut previous);
            let excluded = db.excluded_ids()?;
            let old: BTreeSet<_> = array(&previous["items"])
                .iter()
                .filter(|r| !excluded.iter().any(|e| e.as_deref() == r["id"].as_str()))
                .map(|r| r["id"].as_str().unwrap_or_default())
                .collect();
            let new: BTreeSet<_> = rows.iter().filter_map(|r| r["id"].as_str()).collect();
            if later(&previous["at"], &at) {
                return Ok(());
            }
            if supplement && !imported && previous["accounts"] == record["accounts"] {
                let mut merged = serde_json::Map::new();
                for r in array(&previous["items"]) {
                    if old.contains(r["id"].as_str().unwrap_or_default()) {
                        let mut r = r.clone();
                        if r.get("checked_at").is_none() {
                            r["checked_at"] = previous["at"].clone();
                        }
                        merged.insert(r["id"].as_str().unwrap().to_owned(), r);
                    }
                }
                for r in &rows {
                    let mut r = r.clone();
                    r["checked_at"] = json!(at);
                    merged.insert(r["id"].as_str().unwrap().to_owned(), r);
                }
                record["items"] = json!(merged.into_values().collect::<Vec<_>>());
            } else if !imported
                && new == old
                && previous["accounts"] == record["accounts"]
                && rows.iter().any(|r| r["status"] == "review")
                && array(&previous["items"])
                    .iter()
                    .filter(|r| new.contains(r["id"].as_str().unwrap_or_default()))
                    .all(|r| r["status"] != "review")
            {
                return Ok(());
            } else if !imported && new.is_subset(&old) && new != old {
                let catalog = read(&db, &scope, "catalog")?;
                let catalog_ids: BTreeSet<_> = array(&catalog["items"])
                    .iter()
                    .filter(|r| !excluded.iter().any(|e| e.as_deref() == r["id"].as_str()))
                    .filter_map(|r| r["id"].as_str())
                    .collect();
                if !truthy(&catalog) || catalog_ids != new {
                    return Ok(());
                }
            }
        }
        review_sources(&mut record);
        save(tx, &scope, key, &record)
    })
}
