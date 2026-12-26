use super::*;
const CLOCK: Clock = Clock {
    seconds: 2000000000,
    micros: 2000000000123456,
};
#[test]
fn legacy_golden_dispatch_reviews_and_raw_preferences() {
    let cases: Value =
        serde_json::from_str(include_str!("../../../migration/r10h/results.json")).unwrap();
    for case in array(&cases) {
        if array(&case["inputs"]).iter().any(|c| c["op"] == "review") {
            continue;
        }
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .batch_transaction(|tx| {
                tx.replace_preference(Some("lookup:unassigned"),Some("douyin_accounts"),r#"[{"id":"sample002","name":"示例乙"},{"id":"demo030","name":"示例甲"}]"#)?;
                for r in array(&case["seed"]) {
                    tx.replace_preference(r[0].as_str(), r[1].as_str(), r[2].as_str().unwrap())?;
                }
                Ok(())
            })
            .unwrap();
        let mut replies = Vec::new();
        for c in array(&case["inputs"]) {
            let result = match c["op"].as_str().unwrap_or("dispatch") {
                "dumps" => Ok(json!(dumps(&c["data"]))),
                "save_review" => save_review(
                    &store,
                    &c["data"],
                    c.get("at"),
                    c["imported"] == true,
                    c["supplement"] == true,
                    CLOCK,
                )
                .map(|_| Value::Null),
                "lookup_payload" => lookup_payload(&store, &c["data"]),
                _ => dispatch(&store, c["action"].as_str().unwrap(), &c["data"], CLOCK),
            };
            replies.push(match result {
                Ok(v) => json!({"ok":true,"data":v}),
                Err(e) => json!({"ok":false,"error":error_message(&e)}),
            });
        }
        assert_eq!(json!(replies), case["expected"], "{}", case["name"]);
        let db = rusqlite::Connection::open(root.path().join("toolbox-rust.sqlite3")).unwrap();
        for table in [
            "qc_preferences",
            "qc_excluded_products",
            "qc_product_styles",
        ] {
            let mut query = db
                .prepare(&format!("SELECT * FROM {table} {} ORDER BY rowid", if table=="qc_preferences"{"WHERE rowid != 1"}else{""}))
                .unwrap();
            let columns = query.column_count();
            let rows = query
                .query_map([], |r| {
                    Ok(Value::Array(
                        (0..columns).map(|i| sql_value(r.get(i).unwrap())).collect(),
                    ))
                })
                .unwrap()
                .collect::<std::result::Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(
                json!(rows),
                case["tables_expected"][table],
                "{} {table}",
                case["name"]
            );
        }
    }
}
#[test]
fn rollback_does_not_publish_partial_catalog() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .batch_transaction(|tx| {
            tx.replace_preference(
                Some("lookup:2"),
                Some("catalog"),
                r#"{"items":[{"id":"100001","product_code":"001"},{"id":"bad"}]}"#,
            )?;
            Ok(())
        })
        .unwrap();
    assert!(
        dispatch(
            &store,
            "reuse",
            &json!({"owner":"1","from_owner":"2"}),
            CLOCK
        )
        .is_err()
    );
    store
        .read_snapshot(|db| {
            assert!(db.product_styles(r#"["100001"]"#)?.is_empty());
            assert!(db.preference(Some("lookup:1"), Some("catalog"))?.is_none());
            Ok(())
        })
        .unwrap();
}
