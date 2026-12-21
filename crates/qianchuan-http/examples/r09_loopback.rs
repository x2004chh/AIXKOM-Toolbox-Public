use aixkom_qianchuan_http::http::{Reader, TokenProvider};
use serde_json::json;
use std::{env, sync::Arc, time::Duration};
struct Fixture;
impl TokenProvider for Fixture {
    fn current(&self, _: &str) -> Result<String, String> {
        env::var("R09_TEMP_TOKEN").map_err(|_| "缺少一次性测试值。".to_owned())
    }
    fn invalidate(&self, _: &str, _: &str) {}
}
fn main() {
    let mut args = env::args().skip(1);
    let mode = args.next().unwrap();
    let port = args.next().unwrap().parse::<u16>().unwrap();
    let token = env::var("R09_TEMP_TOKEN").unwrap();
    let result = match mode.as_str() {
        "uid" => {
            let ctx = aixkom_uid::Ctx::loopback(port).unwrap();
            let r = serde_json::to_value(aixkom_uid::handle(
                "query_uid",
                &[json!(args.next().unwrap())],
                &ctx,
            ))
            .unwrap();
            if r["ok"] == true {
                let mut data = r["data"].clone();
                data.as_object_mut().unwrap().remove("queried_at");
                data
            } else {
                json!({"error":r["diagnostic"]["code"]})
            }
        }
        "shop" => match aixkom_doudian::catalog::Catalog::loopback(
            "fixture-app",
            &env::var("R09_TEMP_SECRET").unwrap(),
            &token,
            port,
        )
        .unwrap()
        .catalog()
        {
            Ok(v) => json!(v),
            Err(e) => json!({"error":e}),
        },
        _ => {
            let reader = Reader::loopback(
                "100001",
                Arc::new(Fixture),
                port,
                Duration::from_millis(if mode == "timeout" { 100 } else { 5000 }),
            )
            .unwrap();
            if matches!(
                mode.as_str(),
                "scan" | "lookup_plans" | "product_roster" | "cached"
            ) {
                let store = aixkom_store::Store::open(std::path::Path::new(
                    &env::var("AIXKOM_RUST_DATA_ROOT").unwrap(),
                ))
                .unwrap();
                let ctx = aixkom_qianchuan_http::Ctx::new(
                    reader,
                    Arc::new(store),
                    "a".repeat(64),
                    Arc::default(),
                    vec![json!({"id":"sample1","name":"样例"})],
                )
                .unwrap();
                let call = |name: &str, act: &str, p| {
                    serde_json::to_value(aixkom_qianchuan_http::handle(
                        name,
                        &[json!(act), p],
                        &ctx,
                    ))
                    .unwrap()
                };
                let payload = json!({"expected_advertiser_id":"100001","product_id":"100002","product_ids":["100002"],"account_ids":["sample1"]});
                let mut r = if mode == "cached" {
                    let start = call("qianchuan_batch_accounts", "start", payload.clone());
                    let mut last = start["data"].clone();
                    for _ in 0..500 {
                        if last["state"] != "running" {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                        last = call(
                            "qianchuan_batch_accounts",
                            "status",
                            json!({"job_id":last["job_id"]}),
                        )["data"]
                            .clone()
                    }
                    assert_eq!(last["state"], "complete");
                    call("qianchuan_batch_accounts", "cached", payload)
                } else {
                    call("qianchuan", &mode, payload)
                };
                if mode == "cached" {
                    for row in r["data"]["rows"].as_array_mut().unwrap() {
                        for key in ["evidence_at", "expires_at"] {
                            row.as_object_mut().unwrap().remove(key);
                        }
                    }
                }
                println!("{}", r["data"]);
                return;
            }
            let outcome = match mode.as_str() {
                "accounts" => reader.accounts("100002"),
                "plans" => reader.plans(None, false),
                "catalog" => Ok(reader.catalog()),
                "videos" => reader.videos("100002", "100003"),
                _ => reader.validate(),
            };
            match outcome {
                Ok(v) => v,
                Err(e) => {
                    json!({"category":e.category,"status":e.status,"code":e.business_code,"retry_after":e.retry_after})
                }
            }
        }
    };
    println!("{}", result)
}
