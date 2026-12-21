//! The dedicated DOM path retains its own source and diagnostics. No query sequence here.
use super::{Workbench, catalog_row};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
pub trait WebWorkbench: Workbench {
    fn structured_rows(&self) -> Result<Vec<Value>, String>;
}
/// Merge the separately observed leaf labels with the row's public style number.
pub fn structured_row(text: &str, codes: &[Value]) -> Result<Value, String> {
    let mut row = catalog_row(text).ok_or("在售商品行的名称或完整商品 ID 无法识别。")?;
    let mut candidates = HashSet::new();
    for code in codes.iter().filter_map(Value::as_str) {
        let value = code
            .trim_matches(|c: char| c.is_whitespace() || ('\u{001c}'..='\u{001f}').contains(&c));
        if !matches!(
            value,
            "" | "-"
                | "—"
                | "--"
                | "/"
                | "无"
                | "暂无"
                | "未设置"
                | "未填写"
                | "无货号"
                | "无款号"
                | "复制货号"
                | "复制款号"
        ) && !value.contains('…')
            && !value.contains("...")
            && !value
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        {
            candidates.insert(value.to_owned());
        }
    }
    if let Some(code) = row["product_code"].as_str() {
        candidates.insert(code.to_owned());
    }
    if candidates.len() == 1 && row.get("product_code_issue").is_none() {
        row["product_code"] = json!(candidates.into_iter().next());
    } else if candidates.len() > 1 {
        row.as_object_mut().unwrap().remove("product_code");
        row["product_code_issue"] = json!("同一商品显示了不同货号，请核对。");
    }
    Ok(row)
}

pub fn collect(port: &dyn WebWorkbench) -> Result<Value, String> {
    let expected = port.expected_shop()?;
    let mut page = port.first()?;
    let mut total = None;
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    loop {
        // This is an epoch lease token, never a merchant ID assertion.
        if page.shop != expected {
            return Err("读取完成后业务页面或账户已切换。".into());
        }
        if page.previous && items.is_empty() {
            return Err("未能核实在售列表的第一页或查询条件，请重读在售商品。".into());
        }
        let count = page
            .total_names
            .first()
            .and_then(|s| s.strip_prefix("共 "))
            .and_then(|s| s.strip_suffix(" 件商品"))
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or("未找到唯一的在售商品总数。")?;
        if total.is_some_and(|v| v != count) {
            return Err("读取期间商品总数或查询条件改变，请重新读取。".into());
        }
        total = Some(count);
        let rows = port.structured_rows()?;
        let empty = rows.is_empty();
        for row in rows {
            let id = row["id"]
                .as_str()
                .ok_or("在售商品行的名称或完整商品 ID 无法识别。")?
                .to_owned();
            if !seen.insert(id) {
                return Err("在售商品重复或信息在翻页时改变，请重新读取。".into());
            }
            items.push(row);
        }
        if !page.next {
            if items.len() != count {
                return Err(format!(
                    "在售列表显示 {count} 款，实际只核对到 {} 款。可重读或导入完整商品表。",
                    items.len()
                ));
            }
            return Ok(
                json!({"items":items,"total":count,"complete":true,"source":"工具箱专用抖店 · 售卖中"}),
            );
        }
        if empty || items.len() >= count {
            return Err("在售列表的翻页状态和总数不一致，请重新读取。".into());
        }
        page = port.next()?;
    }
}
/// Collapse virtual snapshots by ID, retaining the first order and rejecting changed rows.
pub fn merge_virtual(
    rows: &mut Vec<Value>,
    current: impl IntoIterator<Item = Value>,
) -> Result<(), String> {
    let mut positions: HashMap<String, usize> = rows
        .iter()
        .enumerate()
        .map(|(i, v)| (v["id"].as_str().unwrap_or_default().into(), i))
        .collect();
    for row in current {
        let id = row["id"]
            .as_str()
            .ok_or("在售商品行的名称或完整商品 ID 无法识别。")?
            .to_owned();
        if let Some(&index) = positions.get(&id) {
            if rows[index] != row {
                return Err("在售商品重复或信息在翻页时改变，请重新读取。".into());
            }
        } else {
            positions.insert(id, rows.len());
            rows.push(row);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn labeled_style_fields_preserve_spaces_and_leading_zeroes() {
        for (raw, expected) in [
            ("AB 001", Some("AB 001")),
            ("\u{001c}001\u{001f}", Some("001")),
            ("暂无", None),
            ("AB…", None),
            ("AB\nCD", None),
        ] {
            let row = structured_row("裤子 ID:100001", &[json!(raw)]).unwrap();
            assert_eq!(row["product_code"].as_str(), expected, "{raw:?}");
        }
    }
}
