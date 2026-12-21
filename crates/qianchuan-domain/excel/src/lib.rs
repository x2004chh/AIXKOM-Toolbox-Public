//! Decode cell storage and display formats after the workbook reader has parsed XML.
#![forbid(unsafe_code)]
use qc_sheets::{Cell, Row};
use qc_text::header;
use qc_types::{invalid, trim};
use regex::Regex;
use std::{collections::BTreeSet, sync::LazyLock};
#[derive(serde::Deserialize)]
pub struct XmlCell {
    pub reference: String,
    pub storage: String,
    pub value: String,
    pub formula: Option<String>,
    pub inline: Vec<String>,
    pub style: Option<String>,
}
#[derive(serde::Deserialize)]
pub struct XmlRow {
    pub line: String,
    pub cells: Vec<XmlCell>,
}
static LITERAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^"((?:[^"]|"")*)"$"#).unwrap());
pub fn excel_rows(
    rows: &[XmlRow],
    strings: &[String],
    formats: &[Option<String>],
) -> Result<Vec<Row>, String> {
    let (decoded, error) = excel_rows_partial(rows, strings, formats);
    match error {
        Some(e) => Err(e),
        None => Ok(decoded),
    }
}
pub fn excel_rows_partial(
    rows: &[XmlRow],
    strings: &[String],
    formats: &[Option<String>],
) -> (Vec<Row>, Option<String>) {
    let mut code_cols = BTreeSet::new();
    let mut decoded = Vec::new();
    for row in rows {
        let result = (|| -> Result<Row, String> {
            let mut cells = Vec::<Cell>::new();
            for c in &row.cells {
                let col: String = c
                    .reference
                    .chars()
                    .take_while(char::is_ascii_uppercase)
                    .collect();
                if col.is_empty() {
                    return invalid("工作表缺少单元格坐标。");
                }
                let mut value = c.value.clone();
                let mut kind = "text";
                if let Some(f) = &c.formula {
                    if let Some(m) = LITERAL.captures(trim(f)) {
                        value = m[1].replace("\"\"", "\"")
                    } else {
                        kind = "formula"
                    }
                } else if c.storage == "s" {
                    let idx = value
                        .parse::<usize>()
                        .ok()
                        .filter(|_| value.bytes().all(|b| b.is_ascii_digit()));
                    value = idx
                        .and_then(|i| strings.get(i))
                        .ok_or("ValueError: 工作表包含无效的共享文本索引。")?
                        .clone();
                } else if c.storage == "inlineStr" {
                    value = c.inline.join("")
                } else if c.storage == "n" {
                    kind = "numeric";
                    if code_cols.contains(&col)
                        && (!formats.is_empty()
                            || c.style.as_deref().is_some_and(|s| !s.is_empty()))
                    {
                        let style = c.style.as_deref().unwrap_or("0");
                        let i = trim(style).parse::<isize>().map_err(|_| {
                            format!("ValueError: invalid literal for int() with base 10: '{style}'")
                        })?;
                        let fmt = usize::try_from(i)
                            .ok()
                            .and_then(|i| formats.get(i))
                            .and_then(Option::as_deref);
                        if let Some(pad) = fmt.filter(|p| {
                            !p.is_empty()
                                && p.bytes().all(|b| b == b'0')
                                && (1..=15).contains(&value.len())
                                && value.bytes().all(|b| b.is_ascii_digit())
                        }) {
                            value = format!("{:0>width$}", value, width = pad.len());
                            kind = "text"
                        } else if !matches!(fmt, Some("General" | "@")) {
                            kind = "unknown_display"
                        }
                    }
                }
                let cell = Cell {
                    column: col,
                    text: value,
                    kind: kind.into(),
                };
                if let Some(prior) = cells.iter_mut().find(|v| v.column == cell.column) {
                    *prior = cell
                } else {
                    cells.push(cell)
                }
            }
            if cells.iter().any(|c| {
                matches!(
                    header(&c.text).as_str(),
                    "商品id" | "商品编号" | "抖店商品id" | "抖音商品id" | "productid"
                )
            }) {
                code_cols = cells
                    .iter()
                    .filter(|c| {
                        matches!(
                            header(&c.text).as_str(),
                            "货号" | "款号" | "商品货号" | "商品款号" | "stylenumber" | "styleno"
                        )
                    })
                    .map(|c| c.column.clone())
                    .collect();
            }
            Ok(Row {
                line: row.line.clone(),
                cells,
            })
        })();
        match result {
            Ok(row) => decoded.push(row),
            Err(e) => return (decoded, Some(e)),
        }
    }
    (decoded, None)
}
