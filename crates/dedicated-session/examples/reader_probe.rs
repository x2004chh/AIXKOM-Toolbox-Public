use aixkom_dedicated_session::{
    address,
    session::{
        Session,
        relation_reader::PlanOptions,
        roi_reader::{self, DedicatedRoi, SubmissionError},
    },
    test_doubles::fixture,
};
use serde_json::{Value, json};
use std::io::Read;
fn main() {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let cases: Vec<Value> = serde_json::from_str(&input).unwrap();
    let mut replies = Vec::new();
    for case in cases {
        let action = case["action"].as_str().unwrap();
        if action == "roi" {
            let r = roi_reader::roi(&case["value"]);
            replies.push(match r {
                Ok(v) => json!({"ok":true,"data":v}),
                Err(e) => json!({"ok":false,"error":e.message}),
            });
            continue;
        }
        if action == "row" {
            replies.push(
                aixkom_dedicated_session::session::plan_reader::row_evidence(
                    case["text"].as_str().unwrap(),
                    case["details"].as_array().unwrap(),
                    case["links"].as_array().unwrap(),
                ),
            );
            continue;
        }
        if action == "address" {
            replies.push(address::plan(case["value"].as_str().unwrap()).unwrap_or(Value::Null));
            continue;
        }
        if action == "check_log" {
            let r = roi_reader::check_log(
                &case["snapshot"],
                case["plan"].as_str().unwrap(),
                case["now"].as_f64().unwrap(),
            );
            replies.push(match r {
                Ok(v) => json!({"ok":true,"data":v}),
                Err(e) => json!({"ok":false,"error":e.message}),
            });
            continue;
        }
        let root = tempfile::tempdir().unwrap();
        let initial = case
            .get("initial")
            .cloned()
            .unwrap_or(json!({"account_id":"100001","verified_at":{"qianchuan":2000000000.0}}));
        std::fs::write(
            root.path().join("verified.json"),
            serde_json::to_vec(&initial).unwrap(),
        )
        .unwrap();
        let (factory, clock, host) = fixture(case["fixture"].clone());
        let s = Session::new(root.path().to_owned(), factory, clock);
        let result = match action {
            "product_view" => s.product_view(
                case["products"].as_array().unwrap(),
                case["expected"].as_str(),
            ),
            "accounts" => s.accounts(case["product"].as_str().unwrap(), case["expected"].as_str()),
            "plans" => s.plan_relations(
                &[],
                &case["products"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().into())
                    .collect::<Vec<_>>(),
                case["expected"].as_str(),
                &PlanOptions {
                    prefer_product_filter: case["prefer"] == true,
                    single_product_only: case["single"] == true,
                },
                None,
            ),
            "roi_read" => DedicatedRoi {
                session: s.clone(),
                expected: case["expected"].as_str().map(str::to_owned),
            }
            .read(case["plan"].as_str().unwrap()),
            "roi_submit" => DedicatedRoi {
                session: s.clone(),
                expected: case["expected"].as_str().map(str::to_owned),
            }
            .submit(
                case["account"].as_str().unwrap(),
                case["plan"].as_str().unwrap(),
                case["old"].as_str().unwrap(),
                case["target"].as_str().unwrap(),
            )
            .map(|_| Value::Null)
            .map_err(|e| match e {
                SubmissionError::NotSubmitted(e) => e,
                SubmissionError::Unknown => aixkom_dedicated_session::session::Error::new(
                    "确认修改后尚未能核实平台回执。",
                    "unknown",
                    "",
                ),
            }),
            _ => panic!("unknown action"),
        };
        let reply = match result {
            Ok(v) => json!({"ok":true,"data":v}),
            Err(e) => {
                json!({"ok":false,"error":e.message,"code":e.code,"kind":e.kind,"evidence":e.evidence})
            }
        };
        s.close();
        replies.push(json!({"reply":reply,"calls":*host.calls.lock().unwrap()}));
    }
    println!("{}", json!(replies));
}
