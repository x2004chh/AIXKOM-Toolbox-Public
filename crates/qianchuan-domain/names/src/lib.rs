#![forbid(unsafe_code)]
use chrono::{DateTime, Datelike, FixedOffset, NaiveDate};
use qc_text::*;
pub use qc_types::Clock;
use qc_types::*;
use regex::Regex;
use serde_json::Map;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::LazyLock;

const DEFAULT: &str = "{货号} {日期}";
static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([^{}]*)\}").unwrap());
pub fn naming_day(clock: &impl Clock) -> Result<NaiveDate, String> {
    DateTime::from_timestamp(clock.now().floor() as i64, 0)
        .map(|t| {
            t.with_timezone(&FixedOffset::east_opt(8 * 3600).unwrap())
                .date_naive()
        })
        .ok_or("ValueError: 命名日期须为有效的年-月-日。".into())
}
pub fn template(raw: &Value) -> Result<&str, String> {
    if raw.is_null() {
        return Ok(DEFAULT);
    }
    let s = raw.as_str().unwrap_or("");
    if trim(s).is_empty() {
        return invalid("请填写计划命名格式。");
    }
    if s.chars().any(forbidden) {
        return invalid("命名格式不能包含换行、制表符或其他控制字符。");
    }
    if TOKEN.replace_all(s, "").contains(['{', '}'])
        || TOKEN
            .captures_iter(s)
            .any(|c| !matches!(&c[1], "货号" | "日期" | "商品ID"))
    {
        return invalid("命名格式只支持 {货号}、{日期}、{商品ID}，请核对花括号和字段名称。");
    }
    if !s.contains("{货号}") {
        return invalid("命名格式须包含 {货号}。");
    }
    Ok(s)
}
type LinkedCodes = (Map<String, Value>, BTreeSet<String>, BTreeSet<String>);
fn links(items: &Value) -> Result<LinkedCodes, String> {
    let rows = items
        .as_array()
        .ok_or("ValueError: 请选择需要命名的商品清单。")?;
    let mut links = Map::new();
    let mut explicit = BTreeSet::new();
    let mut issues = BTreeSet::new();
    for item in rows {
        if !item.is_string() && !item.is_object() {
            return invalid("商品清单格式无效。");
        }
        let raw = if item.is_string() {
            item
        } else if truthy(&item["id"]) {
            &item["id"]
        } else {
            &item["product_id"]
        };
        let pid = raw
            .as_str()
            .filter(|s| valid_id(s, 6))
            .ok_or("ValueError: 商品 ID 须为完整数字文本。")?;
        let codes = links
            .entry(pid)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .unwrap();
        if truthy(&item["product_code_issue"]) {
            issues.insert(
                item.get("id")
                    .unwrap_or(&item["product_id"])
                    .as_str()
                    .unwrap_or("")
                    .to_owned(),
            );
        }
        if item.get("product_code").is_some()
            || item.get("style_code").is_some()
            || truthy(&item["product_code_issue"])
        {
            explicit.insert(pid.to_owned());
        }
        for key in ["product_code", "style_code"] {
            let code = product_code(&item[key]);
            if !code.is_empty() && !codes.iter().any(|v| v == code) {
                codes.push(json!(code));
            }
        }
    }
    Ok((links, explicit, issues))
}
pub fn build_plan_names(
    products: &Value,
    day: NaiveDate,
    catalog: &Value,
    pattern: &Value,
    missing: &str,
) -> RuleResult {
    if cfg!(windows) && day.year() < 1900 {
        return invalid("format %y requires year >= 1900 on Windows");
    }
    let pattern = template(pattern)?;
    let day = day.format("%y.%m.%d").to_string();
    if !matches!(missing, "skip" | "product_id") {
        return invalid("请选择缺货号商品的命名方式。");
    }
    let (selected, explicit, issues) = links(products)?;
    let mut all = if catalog.is_null() {
        Map::new()
    } else {
        links(catalog)?.0
    };
    let sort = !all.is_empty();
    for (pid, codes) in &selected {
        if explicit.contains(pid) || !all.contains_key(pid) {
            all.insert(pid.clone(), codes.clone());
        }
    }
    let mut pids: Vec<_> = all.keys().collect();
    if sort {
        pids.sort_by_key(|s| (s.len(), s.as_str()));
    }
    let mut groups = std::collections::HashMap::<&str, Vec<&str>>::new();
    for pid in pids {
        if let [code] = all[pid].as_array().unwrap().as_slice() {
            groups.entry(code.as_str().unwrap()).or_default().push(pid);
        }
    }
    let mut rows = Vec::new();
    for pid in selected.keys() {
        let codes = all[pid].as_array().unwrap();
        let mut code = "";
        let mut name = String::new();
        let mut reason = "";
        let mut status = "ready";
        if codes.len() != 1 || issues.contains(pid) {
            if codes.is_empty() && !issues.contains(pid) && missing == "product_id" {
                name = format!("商品{pid} {day}");
                reason = "按商品 ID 命名";
            } else {
                status = "missing_code";
                reason = if !codes.is_empty() || issues.contains(pid) {
                    "此商品出现不同货号，请核对并补填。"
                } else {
                    "本款缺少货号，已跳过。"
                };
            }
        } else {
            code = codes[0].as_str().unwrap();
            name = TOKEN
                .replace_all(pattern, |c: &regex::Captures| match &c[1] {
                    "货号" => code,
                    "日期" => &day,
                    _ => pid,
                })
                .into_owned();
            let group = &groups[code];
            if group.len() > 1 {
                let n = group.iter().position(|p| *p == pid).unwrap() + 1;
                name.push_str(&format!(" {n}号"));
            }
            if name.encode_utf16().count() > 50 {
                name.clear();
                status = "invalid_name";
                reason = "生成的名称超过官方 50 个字符限制，请核对货号或缩短命名格式。";
            }
        }
        rows.push(json!({"product_id":pid,"product_code":code,"plan_name":name,"status":status,"reason":reason}));
    }
    Ok(Value::Array(rows))
}
pub fn parse_day(s: &str) -> Result<NaiveDate, String> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .ok()
        .filter(|d| d.to_string() == s && s.len() == 10 && !s.starts_with("0000"))
        .ok_or_else(|| "ValueError: 命名日期须为有效的年-月-日。".into())
}
pub fn datetime_day(iso: &str) -> Result<NaiveDate, String> {
    if let Ok(zoned) = DateTime::parse_from_rfc3339(iso) {
        return Ok(zoned
            .with_timezone(&FixedOffset::east_opt(8 * 3600).unwrap())
            .date_naive());
    }
    chrono::NaiveDateTime::parse_from_str(iso, "%Y-%m-%dT%H:%M:%S%.f")
        .map(|d| d.date())
        .map_err(|_| "ValueError: 命名日期须为有效的年-月-日。".into())
}
pub fn preview_names(data: &Value, clock: &impl Clock) -> RuleResult {
    if !data.is_object() {
        return invalid("请先选择要命名的商品。");
    }
    let day = if !truthy(&data["naming_date"]) {
        naming_day(clock)?
    } else {
        let s = data["naming_date"].as_str().unwrap_or("");
        parse_day(s)?
    };
    let rows = build_plan_names(
        &data["products"],
        day,
        &data["catalog_products"],
        &data["template"],
        data.get("missing_code")
            .map_or("skip", |v| v.as_str().unwrap_or("")),
    )?;
    Ok(json!({"rows":rows,"naming_date":day.to_string()}))
}
