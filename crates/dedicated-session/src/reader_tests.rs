use crate::{
    address,
    session::{roi_reader, *},
    test_doubles::fixture,
};
use serde_json::{Value, json};
fn cases() -> Vec<Value> {
    serde_json::from_str(include_str!("../../../migration/r15b/rule-cases.json")).unwrap()
}
fn readers() -> Vec<Value> {
    serde_json::from_str(include_str!("../../../migration/r15b/reader-cases.json")).unwrap()
}
fn check_readers(action: &str) {
    check_reader_rows(readers(), action);
}
fn check_reader_rows(rows: Vec<Value>, action: &str) {
    for row in rows {
        let c = &row["case"];
        if c["action"] != action {
            continue;
        }
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join("verified.json"),
            br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000}}"#,
        )
        .unwrap();
        let (factory, clock, _) = fixture(c["fixture"].clone());
        let s = Session::new(temp.path().to_owned(), factory, clock);
        let result = match action {
            "accounts" => s.accounts(c["product"].as_str().unwrap(), c["expected"].as_str()),
            "product_view" => {
                s.product_view(c["products"].as_array().unwrap(), c["expected"].as_str())
            }
            "plans" => s.plan_relations(
                &[],
                &c["products"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_owned())
                    .collect::<Vec<_>>(),
                c["expected"].as_str(),
                &relation_reader::PlanOptions {
                    prefer_product_filter: c["prefer"] == true,
                    single_product_only: c["single"] == true,
                },
                None,
            ),
            _ => unreachable!(),
        };
        match result {
            Ok(v) => assert_eq!(
                json!({"ok":true,"data":v}),
                row["expected"]["reply"],
                "{}",
                c["name"]
            ),
            Err(e) => {
                for (key, value) in [
                    ("ok", json!(false)),
                    ("error", json!(e.message)),
                    ("code", json!(e.code)),
                    ("kind", json!(e.kind)),
                ] {
                    assert_eq!(value, row["expected"]["reply"][key], "{} {key}", c["name"]);
                }
            }
        }
        s.close();
    }
}
#[test]
fn original_accounts_full_fixture_cases() {
    check_readers("accounts");
}
#[test]
fn original_accounts_unicode_casefold_fixture_cases() {
    let rows = serde_json::from_str(include_str!(
        "../../../migration/r17/b/review/casefold-reader-cases.json"
    ))
    .unwrap();
    check_reader_rows(rows, "accounts");
}
#[test]
fn original_product_view_full_fixture_cases() {
    check_readers("product_view");
}
#[test]
fn original_plan_filter_recovery_and_exact_search_cases() {
    check_readers("plans");
}
#[test]
fn original_roi_decimal_cases() {
    for row in cases() {
        let c = &row["case"];
        if c["action"] != "roi" {
            continue;
        }
        let r = roi_reader::roi(&c["value"]);
        let actual = match r {
            Ok(v) => json!({"ok":true,"data":v}),
            Err(e) => json!({"ok":false,"error":e.message}),
        };
        assert_eq!(actual, row["expected"], "{c}");
    }
}
#[test]
fn original_product_row_evidence_cases() {
    for row in cases() {
        let c = &row["case"];
        if c["action"] == "row" {
            assert_eq!(
                plan_reader::row_evidence(
                    c["text"].as_str().unwrap(),
                    c["details"].as_array().unwrap(),
                    c["links"].as_array().unwrap()
                ),
                row["expected"],
                "{c}"
            );
        }
    }
}
#[test]
fn original_ordered_plan_address_cases() {
    for row in cases() {
        let c = &row["case"];
        if c["action"] == "address" {
            assert_eq!(
                address::plan(c["value"].as_str().unwrap()).unwrap_or(Value::Null),
                row["expected"],
                "{c}"
            );
        }
    }
}
#[test]
fn original_roi_log_freshness_and_scope_cases() {
    for row in cases() {
        let c = &row["case"];
        if c["action"] != "check_log" {
            continue;
        }
        let r = roi_reader::check_log(
            &c["snapshot"],
            c["plan"].as_str().unwrap(),
            c["now"].as_f64().unwrap(),
        );
        let actual = match r {
            Ok(v) => json!({"ok":true,"data":v}),
            Err(e) => json!({"ok":false,"error":e.message}),
        };
        assert_eq!(actual, row["expected"], "{c}");
    }
}
#[test]
fn plan_proof_is_bound_to_script_and_exact_read_operations() {
    let args = json!({"lookup":true,"op":"page"});
    assert!(address::probe(include_str!("plans.js"), &args));
    assert!(!address::probe("()=>true", &args));
    for op in [
        "select",
        "set_filter",
        "result_scope",
        "save",
        "open",
        "close",
    ] {
        assert!(!address::probe(
            include_str!("plans.js"),
            &json!({"lookup":true,"op":op})
        ));
    }
    let a = "https://qianchuan.jinritemai.com/overall-prom?aavid=100001#?overallPromViewTab=plan&searchValue=a%2fb";
    assert!(address::same(a, &a.replace("%2f", "%2F")));
    assert!(!address::same(a, &a.replace("100001", "100002")));
    assert!(!address::same(a, &a.replace("&searchValue", "&unknown")));
}
#[test]
fn scope_failure_cleans_worker_and_preserves_session_kind() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(
        temp.path().join("verified.json"),
        br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000,"catalog":2000000000}}"#,
    )
    .unwrap();
    let (factory, clock, host) = fixture(json!({"evidence":{"qianchuan":{"login":true}}}));
    let s = Session::new(temp.path().to_owned(), factory, clock);
    let e = s.product_view(&[json!({"id":"100001"})], None).unwrap_err();
    assert_eq!(e.code, "login_required");
    assert_eq!(e.kind, "qianchuan");
    assert_eq!(
        host.calls.lock().unwrap().last().unwrap(),
        &json!(["navigate", "worker", "about:blank"])
    );
    assert_eq!(
        s.status("catalog").unwrap()["verification"]["catalog"]["code"],
        ""
    );
    s.close();
}
#[test]
fn account_mismatch_has_no_browser_side_effect() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(
        temp.path().join("verified.json"),
        br#"{"account_id":"100001","verified_at":{"qianchuan":2000000000}}"#,
    )
    .unwrap();
    let (factory, clock, host) = fixture(json!({}));
    let s = Session::new(temp.path().to_owned(), factory, clock);
    assert_eq!(
        s.accounts("100001", Some("100002")).unwrap_err().code,
        "account_mismatch"
    );
    assert!(host.calls.lock().unwrap().is_empty());
}
