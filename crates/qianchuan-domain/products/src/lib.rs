#![forbid(unsafe_code)]
use qc_identifier::*;
pub use qc_sheets::*;
use qc_text::*;
use qc_types::*;
use serde_json::json;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
#[derive(Default)]
struct Product {
    name: String,
    codes: BTreeSet<String>,
}
fn product_id_header(s: &str) -> bool {
    matches!(
        s,
        "商品id" | "商品编号" | "抖店商品id" | "抖音商品id" | "productid"
    )
}
pub fn parse_products(filename: &str, sheets: &[Sheet]) -> RuleResult {
    parse_products_iter(filename, sheets.iter().map(Ok))
}
pub fn parse_products_iter<'a>(
    filename: &str,
    sheets: impl IntoIterator<Item = Result<&'a Sheet, String>>,
) -> RuleResult {
    let mut products = BTreeMap::<String, Product>::new();
    let mut order = Vec::new();
    let mut matched = false;
    for sheet in sheets {
        let sheet = sheet?;
        let mut columns = None;
        for row in sheet.iter() {
            let row = row?;
            if row.cells.iter().all(|c| trim(&c.text).is_empty()) {
                continue;
            }
            let mut names = serde_json::Map::new();
            let mut codes = Vec::new();
            for cell in &row.cells {
                let key = header(&cell.text);
                if matches!(
                    key.as_str(),
                    "货号" | "款号" | "商品货号" | "商品款号" | "stylenumber" | "styleno"
                ) {
                    codes.push(cell.column.as_str());
                }
                names.insert(key, json!(cell.column));
            }
            let find = |test: fn(&str) -> bool| {
                names
                    .iter()
                    .find(|(k, _)| test(k))
                    .map(|(_, v)| v.as_str().unwrap().to_owned())
            };
            if let Some(id) = find(product_id_header) {
                matched = true;
                columns = Some((
                    id,
                    find(|s| {
                        matches!(
                            s,
                            "商品名称" | "商品标题" | "商品名" | "productname" | "title" | "name"
                        )
                    }),
                    find(|s| matches!(s, "商品状态" | "售卖状态" | "销售状态" | "上架状态")),
                    codes,
                ));
                continue;
            }
            let Some((id, name, status, codes)) = &columns else {
                continue;
            };
            let cell = |col: &str| {
                row.cells
                    .iter()
                    .find(|c| c.column == col)
                    .map_or(("", "text"), |c| (c.text.as_str(), c.kind.as_str()))
            };
            let label = format!("{}第 {} 行", sheet.label, row.line);
            if let Some(col) = status {
                match trim(cell(col).0) {
                    "已下架" | "下架" | "下线" | "已删除" | "删除" | "仓库中" | "仓库" | "草稿"
                    | "审核中" | "审核不通过" | "审核未通过" | "封禁" | "待上架" | "未上架"
                    | "已封禁" => continue,
                    "在售" | "在售中" | "销售中" | "售卖中" | "出售中" | "已上架" | "上架"
                    | "在线" | "在架" => {}
                    other => {
                        return invalid(&format!(
                            "{label}的商品状态“{other}”无法确认。请导出抖店在售商品后重试。"
                        ));
                    }
                }
            }
            let (raw, kind) = cell(id);
            let pid = identifier(raw, kind, &label)?;
            let item = products.entry(pid.clone()).or_insert_with(|| {
                order.push(pid.clone());
                Product {
                    name: pid,
                    ..Default::default()
                }
            });
            if let Some(s) = name
                .as_ref()
                .map(|n| trim(cell(n).0))
                .filter(|s| !s.is_empty())
            {
                item.name = s.to_owned();
            }
            for col in codes {
                let (v, kind) = cell(col);
                let code = match kind {
                    "text" if v.trim_start_matches(whitespace).starts_with('=') => {
                        let Some(s) = trim(v)
                            .strip_prefix("=\"")
                            .and_then(|s| s.strip_suffix('"'))
                            .filter(|s| !s.contains('"') && !s.is_empty())
                        else {
                            continue;
                        };
                        s
                    }
                    "text" => v.strip_prefix('\'').unwrap_or(v),
                    "numeric"
                        if (1..=15).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_digit()) =>
                    {
                        v
                    }
                    _ => continue,
                };
                let raw = json!(code);
                let code = product_code(&raw);
                if !code.is_empty() {
                    item.codes.insert(code.to_owned());
                }
            }
        }
    }
    if !matched {
        return invalid("未找到“商品ID”或“商品编号”表头。请导出抖店商品表，或直接粘贴商品 ID。");
    }
    if products.is_empty() {
        return invalid("商品表没有可用的在售商品行，请核对导出范围。");
    }
    let items: Vec<_> = order
        .into_iter()
        .map(|pid| {
            let p = &products[&pid];
            let mut row = json!({"id":pid,"name":p.name});
            if p.codes.len() == 1 {
                row["product_code"] = json!(p.codes.first())
            } else if p.codes.len() > 1 {
                row["product_code_issue"] = json!("同一商品有不同货号，请核对后补填。")
            }
            row
        })
        .collect();
    Ok(json!({"filename":filename,"items":items}))
}
