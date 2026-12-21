use aixkom_qianchuan_library::{Clock, dispatch, error_message, lookup_payload, save_review};
use aixkom_store::Store;
use serde_json::{Value, json};
use std::io::{self, Read};
fn main() {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input).unwrap();
    let input: Value = serde_json::from_str(&input).unwrap();
    let store = Store::open(std::path::Path::new(input["root"].as_str().unwrap())).unwrap();
    store
        .batch_transaction(|tx| {
            for r in input["seed"].as_array().into_iter().flatten() {
                tx.replace_preference(r[0].as_str(), r[1].as_str(), r[2].as_str().unwrap())?;
            }
            Ok(())
        })
        .unwrap();
    let clock = Clock {
        seconds: 2000000000,
        micros: 2000000000123456,
    };
    let mut output = Vec::new();
    for call in input["calls"].as_array().unwrap() {
        let op = call["op"].as_str().unwrap_or("dispatch");
        let data = &call["data"];
        let result = match op {
            "dumps" => Ok(json!(aixkom_qianchuan_library::dumps(data))),
            "save_review" => save_review(
                &store,
                data,
                call.get("at"),
                call["imported"] == true,
                call["supplement"] == true,
                clock,
            )
            .map(|_| Value::Null)
            .map_err(|e| error_message(&e)),
            "lookup_payload" => lookup_payload(&store, data).map_err(|e| e.to_string()),
            "products" => aixkom_qianchuan_sheet::products(call["path"].as_str().unwrap()),
            "review" => aixkom_qianchuan_library::import::review(
                &store,
                call["path"].as_str().unwrap(),
                data,
                clock,
                call["fail_save"] == true,
            ),
            "export" => {
                aixkom_qianchuan_library::import::read_export(call["path"].as_str().unwrap())
            }
            _ => dispatch(&store, call["action"].as_str().unwrap(), data, clock)
                .map_err(|e| error_message(&e)),
        };
        output.push(match result {
            Ok(v) => json!({"ok":true,"data":v}),
            Err(e) => json!({"ok":false,"error":e.strip_prefix("ValueError: ").unwrap_or(&e)}),
        });
    }
    println!("{}", json!(output));
}
