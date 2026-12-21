#![forbid(unsafe_code)]
use qc_types::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
pub fn entries(values: &Value, defaults: &[Value]) -> RuleResult {
    let Some(rows) = values.as_array().filter(|a| a.len() <= 100) else {
        return invalid("抖音号列表最多保存 100 个号，每批可勾选 1 至 30 个。");
    };
    let known: BTreeMap<_, _> = defaults
        .iter()
        .filter_map(|r| Some((r["id"].as_str()?.to_ascii_lowercase(), r)))
        .collect();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for row in rows {
        let Some(s) = row["id"].as_str() else {
            return invalid("请填写完整的公开抖音号，不是昵称或账号链接。");
        };
        let handle = trim(s).strip_prefix('@').unwrap_or(trim(s));
        if !(1..=80).contains(&handle.len())
            || !handle
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            || handle.contains("...")
        {
            return invalid("抖音号仅支持字母、数字、下划线、短横线和点，请填写完整号码。");
        }
        let key = handle.to_ascii_lowercase();
        if !seen.insert(key.clone()) {
            return invalid(&format!("抖音号重复：{handle}"));
        }
        let name = if truthy(&row["name"]) {
            row["name"].as_str()
        } else {
            Some(handle)
        };
        let Some(s) =
            name.filter(|s| trim(s).chars().count() <= 100 && s.chars().all(|c| c >= ' '))
        else {
            return invalid("名称须为不超过 100 字的单行文字。");
        };
        let verified = known.get(&key);
        let name = if trim(s).is_empty() { handle } else { trim(s) };
        out.push(json!({"id":handle,"name":name,"official_name":verified.and_then(|r|r["official_name"].as_str()).unwrap_or_default(),"verified_name":verified.is_some()}));
    }
    Ok(json!(out))
}
pub fn selected_handles(entries: &[Value], previous: &[Value], prior: Option<&str>) -> Vec<String> {
    let ids = |rows: &[Value]| {
        rows.iter()
            .filter_map(|r| r["id"].as_str().map(str::to_owned))
            .collect::<Vec<_>>()
    };
    let old = ids(previous);
    let selected = prior.map_or_else(
        || old.clone(),
        |s| serde_json::from_str::<Vec<String>>(s).unwrap_or_default(),
    );
    let allowed: BTreeMap<_, _> = ids(entries)
        .into_iter()
        .map(|s| (s.to_ascii_lowercase(), s))
        .collect();
    let old: BTreeSet<_> = old.iter().map(|s| s.to_ascii_lowercase()).collect();
    let mut seen = BTreeSet::new();
    selected
        .iter()
        .filter_map(|s| allowed.get(&s.to_ascii_lowercase()).cloned())
        .chain(
            ids(entries)
                .into_iter()
                .filter(|s| !old.contains(&s.to_ascii_lowercase())),
        )
        .filter(|s| seen.insert(s.clone()))
        .take(30)
        .collect()
}
