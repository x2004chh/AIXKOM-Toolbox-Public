//! Downloadable blank workbook. Only the product sheet can supply products.
use super::*;
use std::io::Write;

const TEMPLATE: &[u8] = include_bytes!("catalog.xlsx");
const FILENAME: &str = "AIXKOM商品导入模板.xlsx";
const FIELDS: [&str; 6] = ["货号", "商品名称", "款式", "商品ID", "商品链接", "销量"];

pub(super) fn download() -> R<Option<String>> {
    #[cfg(feature = "test-doubles")]
    let file = home().join(FILENAME);
    #[cfg(not(feature = "test-doubles"))]
    let Some(file) = ask()
        .set_title("保存商品表模板")
        .add_filter("Excel 工作簿", &["xlsx"])
        .set_file_name(FILENAME)
        .save_file()
    else {
        return Ok(None);
    };
    let mut file = file;
    if file.extension().is_none() {
        file.set_extension("xlsx");
        if file.exists() {
            return Err("同名文件已存在，请选择其他名称保存".into());
        }
    }
    if !file
        .extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("xlsx"))
    {
        return Err("模板请保存为 .xlsx 文件".into());
    }
    save(&file).map_err(|_| "无法保存模板，请关闭占用文件的程序或换一个保存位置")?;
    Ok(Some(format!(
        "模板已保存到 {}。填好「商品表」后，选好店铺再导入。",
        file.display()
    )))
}
fn save(path: &Path) -> std::io::Result<()> {
    let mut tmp =
        tempfile::NamedTempFile::new_in(path.parent().ok_or(std::io::ErrorKind::InvalidInput)?)?;
    tmp.write_all(TEMPLATE)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}
pub(super) fn pick(shop: usize) -> R<Option<Vec<Product>>> {
    #[cfg(feature = "test-doubles")]
    let file = home().join(FILENAME);
    #[cfg(not(feature = "test-doubles"))]
    let Some(file) = ask()
        .add_filter("商品表", &["xlsx", "csv", "tsv"])
        .pick_file()
    else {
        return Ok(None);
    };
    let bytes = fs::read(&file).map_err(|_| "无法读取商品表，请检查文件是否可用")?;
    if file
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("xlsx"))
    {
        return excel(&bytes, shop).map(Some);
    }
    let raw = std::str::from_utf8(&bytes)
        .map_err(|_| "请将商品表另存为 Excel 工作簿或 UTF-8 CSV、TSV")?;
    parse_catalog(raw, shop).map(Some)
}

fn excel(bytes: &[u8], shop: usize) -> R<Vec<Product>> {
    let book = aixkom_qianchuan_sheet::xlsx::read(bytes)
        .map_err(|_| "无法读取 Excel 文件，请使用下载的 .xlsx 模板")?;
    let sheet = book
        .sheets
        .iter()
        .find(|s| s.label.trim() == "商品表")
        .or_else(|| book.sheets.first().filter(|s| s.label.trim() != "填写说明"))
        .ok_or("找不到「商品表」工作表，请使用下载的模板")?;
    if sheet.error.is_some() || book.error.is_some() {
        return Err("工作簿读取不完整，请重新保存为 .xlsx 后再试".into());
    }
    let mut rows = sheet.rows.iter().filter(|r| {
        r.cells
            .iter()
            .any(|c| !c.text.trim().is_empty() || c.kind == "formula")
    });
    let header = rows.next().ok_or("工作表为空，请保留模板表头")?;
    let mut columns = Vec::new();
    for cell in &header.cells {
        let name = cell.text.trim();
        if FIELDS.contains(&name) {
            columns.push((&cell.column, name));
        }
    }
    let mut table = vec![(
        header.line.clone(),
        columns.iter().map(|(_, n)| n.to_string()).collect(),
    )];
    for row in rows {
        let mut values = Vec::new();
        for &(col, name) in &columns {
            let Some(c) = row.cells.iter().find(|c| c.column == *col) else {
                values.push(String::new());
                continue;
            };
            let v = c.text.trim();
            if c.kind == "formula" {
                return Err(format!("第 {} 行「{name}」请粘贴为值，不能使用公式", row.line).into());
            }
            if matches!(name, "商品ID" | "货号")
                && !v.is_empty()
                && c.kind != "text"
                && (v.len() > 15
                    || !v.bytes().all(|b| b.is_ascii_digit())
                    || c.kind == "unknown_display")
            {
                return Err(format!(
                    "第 {} 行「{name}」可能丢失数字，请从抖店重新复制原值到文本格式的单元格",
                    row.line
                )
                .into());
            }
            values.push(v.to_owned());
        }
        if values.iter().any(|v| !v.is_empty()) {
            table.push((row.line.clone(), values))
        }
    }
    products(table, shop)
}
pub(super) fn products(rows: Vec<(String, Vec<String>)>, shop: usize) -> R<Vec<Product>> {
    let mut rows = rows.into_iter();
    let (_, header) = rows.next().ok_or("请保留商品表的第一行表头")?;
    for name in FIELDS {
        match header.iter().filter(|s| s.as_str() == name).count() {
            0 if name != "款式" => {
                return Err(format!("缺少「{name}」列，请使用商品表模板").into());
            }
            2.. => return Err(format!("「{name}」列重复，请只保留一列").into()),
            _ => {}
        }
    }
    let mut products = vec![];
    for (line, row) in rows {
        let cell = |k: &str| {
            header
                .iter()
                .position(|h| h == k)
                .and_then(|i| row.get(i))
                .map(String::as_str)
                .unwrap_or("")
                .trim()
        };
        let get = |k: &str| -> R<String> {
            let s = cell(k);
            if s.is_empty() {
                return Err(format!("第 {line} 行请补全「{k}」").into());
            }
            Ok(s.to_owned())
        };
        let sku = get("货号")?.to_uppercase();
        let id = get("商品ID")?;
        let url = get("商品链接")?;
        if !id.bytes().all(|c| c.is_ascii_digit()) {
            return Err(format!("第 {line} 行「商品ID」须为完整数字，请按文本格式填写").into());
        }
        if !url.starts_with("https://") || !reqwest::Url::parse(&url).is_ok_and(|u| u.has_host()) {
            return Err(format!("第 {line} 行「商品链接」请填写完整的 https:// 链接").into());
        }
        let mut name = get("商品名称")?;
        let style = cell("款式");
        if !style.is_empty() {
            name.push_str(&format!(" · {style}"))
        }
        let sales = get("销量")?
            .replace(',', "")
            .parse()
            .map_err(|_| format!("第 {line} 行「销量」请填非负整数，没有销量填 0"))?;
        products.push(Product {
            stock:Default::default(),
            shop,
            sku,
            id,
            name,
            sales,
            url,
        })
    }
    if products.is_empty() {
        return Err("没有商品数据，请在「商品表」第 2 行开始填写".into());
    }
    Ok(products)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blank_template_ignores_help_and_formatted_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILENAME);
        save(&path).unwrap();
        assert_eq!(fs::read(path).unwrap(), TEMPLATE);
        let book = aixkom_qianchuan_sheet::xlsx::read(TEMPLATE).unwrap();
        assert_eq!(book.sheets.len(), 2);
        let sheet = &book.sheets[0];
        assert_eq!(sheet.label.trim(), "商品表");
        assert_eq!(
            sheet.rows[0]
                .cells
                .iter()
                .map(|c| c.text.as_str())
                .collect::<Vec<_>>(),
            FIELDS
        );
        assert!(
            excel(TEMPLATE, 1)
                .unwrap_err()
                .to_string()
                .contains("第 2 行")
        );
    }
    #[test]
    fn compatible_text_formats() {
        let row=parse_catalog("\u{feff}货号,商品名称,商品ID,商品链接,销量\r\n0001,\"长裤,男款\",0012345678901234567,https://example.com/i,0",1).unwrap().remove(0);
        assert_eq!(row.sku, "0001");
        assert_eq!(row.id, "0012345678901234567");
        assert_eq!(row.shop, 1);
        let err = parse_catalog(
            "货号\t商品名称\t商品ID\t商品链接\t销量\n001\t夹克\t123\thttps://example.com/item\t1万",
            0,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("第 2 行") && err.contains("销量"));
    }
}
