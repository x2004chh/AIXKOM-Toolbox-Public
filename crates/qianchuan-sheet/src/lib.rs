#![forbid(unsafe_code)]
pub mod csv;
pub mod encoding;
pub mod xlsx;
use qianchuan_domain::products::{Book, Cell, Row, Sheet, SheetReader};
pub struct Reader;
impl SheetReader for Reader {
    fn read_sheets(&self, filename: &str) -> Result<Book, String> {
        let path = std::path::Path::new(filename);
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        if !matches!(ext.as_str(), "csv" | "tsv" | "xlsx") {
            return Err("ValueError: 请选择 CSV、TSV 或 XLSX 格式的表格。".into());
        }
        let bytes = std::fs::read(path).map_err(|e| e.to_string());
        if ext == "xlsx" {
            return xlsx::read(&bytes?);
        }
        let (rows, error) = match bytes.and_then(|b| encoding::decode(&b)) {
            Ok(text) => csv::parse_partial(&text, if ext == "tsv" { '\t' } else { ',' }),
            Err(error) => (Vec::new(), Some(error)),
        };
        Ok(Book {
            sheets: vec![Sheet {
                error,
                label: String::new(),
                rows: rows
                    .into_iter()
                    .enumerate()
                    .map(|(i, values)| Row {
                        line: (i + 1).to_string(),
                        cells: values
                            .into_iter()
                            .enumerate()
                            .map(|(j, text)| Cell {
                                column: j.to_string(),
                                text,
                                kind: "text".into(),
                            })
                            .collect(),
                    })
                    .collect(),
            }],
            error: None,
        })
    }
}
pub fn products(filename: &str) -> qianchuan_domain::RuleResult {
    qianchuan_domain::ports::read_products(&Reader, filename).map_err(|e| {
        if e == csv::ERROR {
            "ValueError: 无法读取表格中的行，请重新导出 CSV 或 XLSX。".into()
        } else {
            e
        }
    })
}
pub fn plans(filename: &str, shop: &[serde_json::Value]) -> qianchuan_domain::RuleResult {
    qianchuan_domain::ports::read_relations(&Reader, filename, shop).map_err(|e| {
        if e == csv::ERROR {
            "ValueError: 无法读取关系表的 CSV 行，请检查分隔符和编码。".into()
        } else {
            e
        }
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unsupported() {
        assert!(
            Reader
                .read_sheets("absent.xls")
                .err()
                .unwrap()
                .contains("请选择")
        );
        let book = Reader.read_sheets("absent-r10g-fixture.csv").unwrap();
        assert!(book.error.is_none());
        assert!(book.sheets[0].rows.is_empty());
        assert!(book.sheets[0].error.is_some());
    }
}
