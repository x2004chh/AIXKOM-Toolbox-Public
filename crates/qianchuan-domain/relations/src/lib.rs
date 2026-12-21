//! Parse read-only plan table evidence.
#![forbid(unsafe_code)]
use qc_text::column;
use qc_types::{trim, truthy, valid_id};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::{collections::BTreeSet, sync::LazyLock};

static PLAN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(.+?)\s+ID\s*[:：]\s*([1-9][0-9]{5,19})(\s.*|$)$").unwrap());
static GOODS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:商品\s*)?ID\s*[:：]\s*([1-9][0-9]{5,19})").unwrap());
static ACTOR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:抖音号(?:\s*ID)?|ID)\s*[:：]\s*(@?[a-z0-9_.-]{1,64})").unwrap()
});
static TOTAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^共\s*[0-9]+\s*(?:个|件|条)\s*(?:商品|抖音号|记录)?$").unwrap());
static MALL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^无抖音号[（(]仅含商城流量[）)]$").unwrap());
fn old(s: &str) -> bool {
    [
        "已移除",
        "已解绑",
        "已删除",
        "历史投放",
        "历史账号",
        "历史商品",
    ]
    .iter()
    .any(|k| s.contains(k))
}
fn labels<'a>(re: &Regex, s: &'a str, actor: bool) -> Vec<(usize, &'a str)> {
    re.captures_iter(s)
        .filter_map(|cap| {
            let m = cap.get(0)?;
            let after = s[m.end()..].chars().next();
            let before = s[..m.start()].chars().next_back();
            if after.is_some_and(|c| !qc_types::whitespace(c) && !",，;；|｜".contains(c)) {
                return None;
            }
            if (!actor || !m.as_str().starts_with("抖音号"))
                && before.is_some_and(|c| c.is_ascii_alphanumeric())
            {
                return None;
            }
            Some((m.start(), cap.get(1)?.as_str()))
        })
        .collect()
}
pub fn metadata(info: &str, status: &str) -> Value {
    let Some(cap) = PLAN.captures(trim(info)) else {
        return Value::Null;
    };
    let words: BTreeSet<_> = status.split_whitespace().collect();
    let any = |keys: &[&str]| keys.iter().any(|k| words.contains(k));
    let active = any(&["投放中", "投放开启"]);
    let paused = any(&["已暂停", "计划暂停", "计划已暂停", "已关闭", "计划已关闭"]);
    let state = if any(&["已删除", "计划已删除"]) {
        "deleted"
    } else if any(&["已结束", "计划已结束", "已完成", "投放结束"]) {
        "ended"
    } else if active && !paused {
        "active"
    } else if paused && !active {
        "paused"
    } else if !active
        && !paused
        && any(&[
            "待投放",
            "未开始",
            "审核中",
            "计划审核中",
            "新建审核中",
            "修改审核中",
        ])
    {
        "current"
    } else {
        "unknown"
    };
    let mut row = json!({"plan_id":&cap[2],"name":&cap[1],"status":state,"status_text":status});
    for (label, key) in [("商品", "product_count"), ("抖音号", "account_count")] {
        let pat = Regex::new(&format!(r"(?:^|\s)([0-9]+)\s*{label}")).unwrap();
        let tail = &cap[3];
        let matches: Vec<_> = pat
            .captures_iter(tail)
            .filter(|m| {
                tail[m.get(0).unwrap().end()..]
                    .chars()
                    .next()
                    .is_none_or(qc_types::whitespace)
            })
            .collect();
        row[key] = if let [m] = matches.as_slice() {
            m[1].parse::<u64>().ok().into()
        } else {
            Value::Null
        };
    }
    row
}
fn account(header: &str, cell: &str, author: &str) -> Option<Value> {
    if !matches!(
        header,
        "抖音号"
            | "抖音号信息"
            | "投放抖音号"
            | "抖音账号"
            | "抖音号名称"
            | "抖音号ID"
            | "抖音号名称/ID"
            | "账号信息"
            | "全部投放抖音号"
    ) {
        return None;
    }
    let raw = trim(cell);
    let found = labels(&ACTOR, raw, true);
    let (name, handle) = if let [(start, handle)] = found.as_slice() {
        (
            raw[..*start].trim_matches(|c| " \t|｜,，".contains(c)),
            handle.trim_start_matches('@'),
        )
    } else if matches!(header, "抖音号" | "抖音号ID") {
        let s = raw.trim_start_matches('@');
        if !(1..=64).contains(&s.len())
            || !s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        {
            return None;
        }
        ("", s)
    } else {
        return None;
    };
    if handle.ends_with('.') || handle.trim_matches(['_', '.', '-']).is_empty() {
        return None;
    }
    Some(json!({"id":author,"handle":handle,"name":name}))
}
fn product(header: &str, cell: &str) -> Option<String> {
    if !matches!(
        header,
        "商品" | "商品信息" | "投放商品" | "商品名称" | "商品ID" | "商品名称/ID"
    ) {
        return None;
    }
    if header == "商品ID" && valid_id(trim(cell), 6) {
        return Some(trim(cell).into());
    }
    let ids: BTreeSet<_> = labels(&GOODS, cell, false)
        .into_iter()
        .map(|(_, id)| id)
        .collect();
    (ids.len() == 1).then(|| ids.first().unwrap().to_string())
}
pub fn current_delivery_rows(meta: &Value, headers: &[String], rows: &[Vec<String>]) -> Value {
    let headers: Vec<_> = headers.iter().map(|s| column(s)).collect();
    let mut cols = Vec::new();
    for h in ["抖音号", "操作", "在投商品信息"] {
        let indexes: Vec<_> = headers
            .iter()
            .enumerate()
            .filter(|(_, s)| s.as_str() == h)
            .map(|(i, _)| i)
            .collect();
        let [i] = indexes.as_slice() else {
            return Value::Null;
        };
        cols.push(*i);
    }
    let mut actors = Map::new();
    let mut goods = BTreeSet::new();
    let mut pairs = Vec::new();
    for row in rows {
        if row.len() != headers.len() {
            return Value::Null;
        }
        let actor = trim(&row[cols[0]]);
        let ops = trim(&row[cols[1]]);
        let listed = trim(&row[cols[2]]);
        if MALL.is_match(actor) && matches!(listed, "" | "-" | "—") {
            continue;
        }
        if actor.is_empty()
            || old(actor)
            || old(listed)
            || !(ops.contains("编辑") || ops.contains("删除"))
        {
            return Value::Null;
        }
        let Some(a) = account("抖音号", actor, "") else {
            return Value::Null;
        };
        let ids: BTreeSet<_> = labels(&GOODS, listed, false)
            .into_iter()
            .map(|(_, id)| id)
            .collect();
        if ids.is_empty()
            || actors
                .insert(a["handle"].as_str().unwrap().into(), a.clone())
                .is_some()
        {
            return Value::Null;
        }
        for id in ids {
            goods.insert(id);
            pairs.push(json!({"product_id":id,"account":a}));
        }
    }
    if actors.is_empty()
        || truthy(&meta["dynamic_products"])
        || meta["account_count"].as_u64() != Some(actors.len() as u64)
        || meta["product_count"].as_u64() != Some(goods.len() as u64)
    {
        return Value::Null;
    }
    let mut result = meta.clone();
    for (k,v) in json!({"products":goods,"accounts":actors.values().collect::<Vec<_>>(),"relations":pairs,"products_complete":true,"accounts_complete":true,"relations_complete":goods.len()==1||actors.len()==1,"reason":"计划抖音号表在同一行列出该号和在投商品，已与计划行数量核对。"}).as_object().unwrap(){result[k]=v.clone();}
    result
}
struct Parsed {
    pid: Option<String>,
    actors: Vec<Value>,
    all: bool,
}
fn parse(tab: &Value) -> Vec<Parsed> {
    if tab["current"] != true {
        return Vec::new();
    }
    let heads: Vec<_> = tab["headers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| column(v.as_str().unwrap_or("")))
        .collect();
    let mut parsed = Vec::new();
    for row in tab["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_array)
    {
        if row.len() != heads.len()
            || row.iter().any(|v| v.as_str().is_none_or(old))
            || row
                .first()
                .and_then(Value::as_str)
                .is_some_and(|v| TOTAL.is_match(trim(v)))
        {
            continue;
        }
        let cells: Vec<_> = heads
            .iter()
            .zip(row.iter().map(|x| x.as_str().unwrap()))
            .collect();
        let ids: BTreeSet<_> = cells.iter().filter_map(|(h, c)| product(h, c)).collect();
        let authors: BTreeSet<_> = cells
            .iter()
            .filter(|(h, c)| {
                matches!(
                    h.as_str(),
                    "达人ID" | "作者ID" | "AuthorID" | "作者UID" | "达人UID"
                ) && valid_id(trim(c), 6)
            })
            .map(|(_, c)| trim(c))
            .collect();
        let author = if authors.len() == 1 {
            *authors.first().unwrap()
        } else {
            ""
        };
        let mut actors = Map::new();
        for (h, c) in cells {
            if let Some(a) = account(h, c, author) {
                actors.insert(a["handle"].as_str().unwrap().to_owned(), a);
            }
        }
        parsed.push(Parsed {
            all: ids.len() == 1 && actors.len() == 1 && heads.iter().any(|s| s == "全部投放抖音号"),
            pid: (ids.len() == 1).then(|| ids.into_iter().next().unwrap()),
            actors: actors.into_values().collect(),
        });
    }
    parsed
}
pub fn relations(plan: &Value, products: &Value, accounts: &Value) -> Value {
    let goods = parse(products);
    let authors = parse(accounts);
    let mut ids = Vec::new();
    let mut actors = Map::new();
    let mut ambiguous = false;
    for r in &goods {
        if let Some(id) = &r.pid
            && !ids.contains(id)
        {
            ids.push(id.clone())
        }
    }
    for a in authors.iter().flat_map(|r| &r.actors) {
        let h = a["handle"].as_str().unwrap();
        if let Some(prev) = actors.insert(h.into(), a.clone()) {
            ambiguous |= ["id", "name"]
                .iter()
                .any(|k| truthy(&prev[k]) && truthy(&a[k]) && prev[k] != a[k]);
        }
    }
    let p_ok = products["current"] == true
        && products["shape_ok"] == true
        && plan["product_count"].as_u64() == Some(ids.len() as u64)
        && !ids.is_empty()
        && goods.iter().all(|r| r.pid.is_some())
        && !truthy(&plan["dynamic_products"]);
    let a_ok = accounts["current"] == true
        && accounts["shape_ok"] == true
        && !ambiguous
        && plan["account_count"].as_u64() == Some(actors.len() as u64)
        && authors.iter().all(|r| !r.actors.is_empty())
        && (!actors.is_empty() || accounts["empty"] == true);
    let mut result = plan.clone();
    result["products"] = if p_ok { json!(ids) } else { json!([]) };
    result["accounts"] = if a_ok {
        json!(actors.values().collect::<Vec<_>>())
    } else {
        json!([])
    };
    result["relations"] = json!([]);
    result["products_complete"] = json!(p_ok);
    result["accounts_complete"] = json!(a_ok);
    result["relations_complete"] = json!(false);
    if !p_ok || !a_ok {
        result["reason"] =
            json!("当前商品或抖音号明细的完整标识、表头或条数未与该计划信息格吻合。");
        return result;
    }
    let mut pairs = BTreeSet::new();
    let mut proven = BTreeSet::new();
    if ids.len() <= 1 || actors.len() <= 1 {
        for id in &ids {
            for h in actors.keys() {
                pairs.insert((id.clone(), h.clone()));
            }
        }
        result["relations_complete"] = json!(true);
    } else {
        for r in goods.iter().chain(&authors) {
            if let Some(id) = &r.pid
                && ids.contains(id)
                && !r.actors.is_empty()
                && r.actors
                    .iter()
                    .all(|a| actors.contains_key(a["handle"].as_str().unwrap()))
            {
                for a in &r.actors {
                    pairs.insert((id.clone(), a["handle"].as_str().unwrap().into()));
                }
                if r.all {
                    proven.insert(id.clone());
                }
            }
        }
        result["relations_complete"] = json!(proven.len() == ids.len());
    }
    result["relations"] = json!(
        pairs
            .into_iter()
            .map(|(id, h)| json!({"product_id":id,"account":actors[&h]}))
            .collect::<Vec<_>>()
    );
    result["reason"] = json!(if result["relations_complete"] == true {
        "当前计划明细和行内商品、抖音号数量一致。"
    } else {
        "多款多号计划只采纳同一明细行中的明确配对，剩余对应关系待核对。"
    });
    result
}
pub mod snapshot;
