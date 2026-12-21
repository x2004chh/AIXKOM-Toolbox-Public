use serde_json::{Value, json};
use std::io::{self, BufRead};
fn main() {
    for line in io::stdin().lock().lines() {
        let v: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let result: Result<Value, String> = match v["op"].as_str().unwrap() {
            "encode" => {
                aixkom_qianchuan_sheet::encoding::encode_gb18030(v["text"].as_str().unwrap())
                    .map(|b| json!(b))
            }
            "csv" => aixkom_qianchuan_sheet::csv::parse(
                v["text"].as_str().unwrap(),
                v["delimiter"]
                    .as_str()
                    .unwrap_or(",")
                    .chars()
                    .next()
                    .unwrap(),
            )
            .map(|r| json!(r)),
            "gb" => aixkom_qianchuan_sheet::encoding::gb18030(
                &v["bytes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|x| x.as_u64().unwrap() as u8)
                    .collect::<Vec<_>>(),
            )
            .map(|s| json!(s)),
            "products" => aixkom_qianchuan_sheet::products(v["path"].as_str().unwrap()),
            "plans" => aixkom_qianchuan_sheet::plans(
                v["path"].as_str().unwrap(),
                v["shop"].as_array().unwrap(),
            ),
            _ => panic!(),
        };
        println!(
            "{}",
            match result {
                Ok(v) => json!({"ok":v}),
                Err(e) => json!({"error":e}),
            }
        );
    }
}
