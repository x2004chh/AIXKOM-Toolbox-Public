use qianchuan_domain::{
    Clock, evidence, group_plan_name, lookup, names, products, reconcile, registry,
};
use serde_json::{Value, json};

struct Fixed(f64);
impl Clock for Fixed {
    fn now(&self) -> f64 {
        self.0
    }
}

#[test]
fn spreadsheet_id_precision_is_decided_from_the_literal_bits() {
    assert!(evidence::identifier("1234567890123456000", "numeric", "模拟").is_err());
    assert_eq!(
        evidence::identifier("9999999999999999999", "numeric", "模拟").unwrap(),
        "9999999999999999999"
    );
    assert_eq!(
        reconcile::ids(
            "[98765432109876543210987654321,\"123456\"]",
            "text",
            "模拟",
            true
        )
        .unwrap(),
        ["98765432109876543210987654321", "123456"]
    );
}
fn sheet(rows: &[&[&str]]) -> products::Sheet {
    products::Sheet {
        label: String::new(),
        error: None,
        rows: rows
            .iter()
            .enumerate()
            .map(|(i, cells)| products::Row {
                line: (i + 1).to_string(),
                cells: cells
                    .iter()
                    .enumerate()
                    .map(|(j, text)| products::Cell {
                        column: j.to_string(),
                        text: (*text).into(),
                        kind: "text".into(),
                    })
                    .collect(),
            })
            .collect(),
    }
}
#[test]
fn delayed_errors_follow_consumption_and_old_json_defaults() {
    let legacy: products::Sheet = serde_json::from_value(json!({"label":"", "rows":[]})).unwrap();
    assert!(legacy.error.is_none());
    let mut table = sheet(&[&["商品ID", "计划ID"], &["invalid", "123"]]);
    table.error = Some("row error".into());
    assert!(
        products::parse_products("x", &[table])
            .unwrap_err()
            .contains("缺少完整")
    );
    let mut table = sheet(&[&["商品ID", "计划ID"], &["invalid", "123"]]);
    table.error = Some("row error".into());
    assert!(
        reconcile::reconcile("x", &[table], &[json!({"id":"123"})])
            .unwrap_err()
            .contains("无效 ID")
    );
    let mut table = sheet(&[&["商品ID", "计划ID"], &["123", "456"]]);
    table.error = Some("row error".into());
    let book = products::Book {
        sheets: vec![table],
        error: Some("sheet error".into()),
    };
    assert_eq!(
        products::parse_products_iter("x", book.iter()).unwrap_err(),
        "row error"
    );
    assert_eq!(
        reconcile::reconcile_iter("x", book.iter(), &[json!({"id":"123"})]).unwrap_err(),
        "row error"
    );
    // Dropping either iterator before exhaustion must not surface its terminal error.
    assert_eq!(
        book.sheets[0]
            .iter()
            .take(2)
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        book.iter()
            .take(1)
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
            .len(),
        1
    );
    let book = products::Book {
        sheets: vec![sheet(&[&["商品ID", "计划ID"], &["123", "456"]])],
        error: Some("sheet error".into()),
    };
    assert_eq!(
        products::parse_products_iter("x", book.iter()).unwrap_err(),
        "sheet error"
    );
    assert_eq!(
        reconcile::reconcile_iter("x", book.iter(), &[json!({"id":"123"})]).unwrap_err(),
        "sheet error"
    );
}
#[test]
fn plan_shop_validation_precedes_reader_failure() {
    struct Broken;
    impl products::SheetReader for Broken {
        fn read_sheets(&self, _: &str) -> Result<products::Book, String> {
            Err("reader error".into())
        }
    }
    assert!(
        qianchuan_domain::ports::read_relations(&Broken, "x", &[])
            .unwrap_err()
            .contains("请先载入")
    );
    assert_eq!(
        qianchuan_domain::ports::read_relations(&Broken, "x", &[json!({"id":"123"})]).unwrap_err(),
        "reader error"
    );
}
#[test]
fn excel_partial_preserves_complete_rows_and_eager_compatibility() {
    let rows = serde_json::from_value(json!([
        {"line":"1","cells":[{"reference":"A1","storage":"inlineStr","value":"","inline":["商品ID"],"formula":null,"style":null}]},
        {"line":"2","cells":[{"reference":"A2","storage":"s","value":"99","inline":[],"formula":null,"style":null}]}
    ])).unwrap();
    let rows: Vec<qianchuan_domain::excel::XmlRow> = rows;
    let (prefix, error) = qianchuan_domain::excel::excel_rows_partial(&rows, &[], &[]);
    assert_eq!(prefix.len(), 1);
    assert!(error.as_deref().unwrap().contains("共享文本索引"));
    assert_eq!(
        qianchuan_domain::excel::excel_rows(&rows, &[], &[]).err(),
        error
    );
}
#[test]
fn source_order_and_conflicting_style_codes_survive_merging() {
    let table = sheet(&[
        &["\u{feff}商品ID", "货号"],
        &["200002", "００１"],
        &["200001", "0001"],
        &["200002", "001"],
    ]);
    let rows = products::parse_products("fixture.csv", &[table]).unwrap();
    assert_eq!(
        rows["items"],
        json!([{"id":"200002","name":"200002","product_code_issue":"同一商品有不同货号，请核对后补填。"},{"id":"200001","name":"200001","product_code":"0001"}])
    );
}
#[test]
fn closed_plan_does_not_cancel_independent_positive_evidence() {
    let table = sheet(&[
        &["商品ID", "计划ID", "计划状态", "广告账户ID"],
        &["200001", "300001", "已删除", "100001"],
        &["200001", "300002", "投放中", "100001"],
    ]);
    let out = reconcile::reconcile(
        "fixture.csv",
        &[table],
        &[json!({"id":"200001","advertiser_id":"100001"})],
    )
    .unwrap();
    assert_eq!(out["items"][0]["status"], "matched");
    assert_eq!(out["items"][0]["plan_ids"], json!(["300001", "300002"]));
}
#[test]
fn naming_uses_catalog_order_and_shanghai_midnight() {
    let clock = Fixed(16. * 3600.);
    let batch = json!({"products":[{"id":"100002","product_code":"0001"}],"catalog_products":[{"id":"100002","product_code":"0001"},{"id":"100001","product_code":"0001"}]});
    let output = names::preview_names(&batch, &clock).unwrap();
    assert_eq!(output["naming_date"], "1970-01-02");
    assert_eq!(output["rows"][0]["plan_name"], "0001 70.01.02 2号");
    assert!(group_plan_name(&"😀".repeat(25), &["Demo".into()], "independent", None).is_err());
}
#[test]
fn saved_selection_retains_chosen_spelling_and_appends_new_accounts() {
    let rows = [
        json!({"id":"MockB"}),
        json!({"id":"MockC"}),
        json!({"id":"MockA"}),
    ];
    let old = [json!({"id":"mocka"}), json!({"id":"MockB"})];
    assert_eq!(
        registry::selected_handles(&rows, &old, Some(r#"["MOCKA","removed","mocka"]"#)),
        ["MockA", "MockC"]
    );
}
#[test]
fn cross_source_conflict_blocks_even_a_scoped_repair_option() {
    let accounts = json!([{"id":"MockA"}]);
    let products = json!({"200001":"模拟"});
    let make = |state: &str, plans: Value| json!({"advertiser_id":"100001","complete":true,"items":[{"id":"200001","accounts":[{"id":"MockA","status":state,"plan_ids":plans}],"repair_options":[{"advertiser_id":"100001","target_account_id":"MockA","plan_id":"300001"}]}]});
    let api = make("covered", json!(["300001"]));
    let web = make("missing", json!([]));
    let out = lookup::combine(
        products.as_object().unwrap(),
        &accounts,
        "100001",
        &accounts,
        Ok(&api),
        Ok(&web),
    )
    .unwrap();
    assert_eq!(out["items"][0]["status"], "review");
    assert_eq!(out["items"][0]["action_blocked"], true);
    assert_eq!(out["items"][0]["repair_options"], json!([]));
}
#[test]
fn newer_covered_observation_revokes_prior_option() {
    use evidence::checks::{EvidenceError, current_evidence, observations};
    let lookup = json!({"advertiser_id":"100001","items":[{"id":"200001","accounts":[{"id":"Mock","status":"missing"}],"coverage_accounts":[{"id":"Mock","status":"covered","plan_ids":["300001"]}],"repair_options":[{"advertiser_id":"100001","target_account_id":"Mock","plan_id":"300001"}]}]});
    let checks = observations(&lookup, 100., &Fixed(100.));
    assert!(checks[0].covered);
    assert!(checks[0].options.is_empty());
    assert!(matches!(
        current_evidence(checks.first(), "300001", &Fixed(220.)),
        Err(EvidenceError::Rejected(_))
    ));
    assert!(matches!(
        current_evidence(checks.first(), "300001", &Fixed(221.)),
        Err(EvidenceError::Pending(_))
    ));
}

#[test]
fn observer_failure_is_display_only_and_never_triggers_a_retry() {
    use qianchuan_domain::progress::{StepObserver, report_step};
    struct Collector(Vec<Value>);
    impl StepObserver for Collector {
        type Error = ();
        fn observe(&mut self, phase: &str, detail: Value) -> Result<(), ()> {
            self.0.push(json!([phase, detail]));
            Err(())
        }
    }
    let mut observer = Collector(vec![]);
    let detail = json!({"value":0.125,"total":false,"unexpected":"filtered"});
    report_step(&mut observer, "filling_field", &detail);
    report_step(&mut observer, "checking_plans", &detail);
    assert_eq!(observer.0, vec![json!(["filling_field",{"value":"0.125"}])]);
}

#[test]
fn repair_preview_requires_the_original_scope_and_unique_complete_video_ids() {
    let request = json!({"advertiser_id":"100001","target_account_id":"MockA"});
    let mut proof = json!({"advertiser_id":"100001","target_account_id":"MockA","video_count":1,"added_video_ids":["200001"]});
    assert!(evidence::checks::valid_proof(&request, &proof));
    proof["target_account_id"] = json!("MockB");
    assert!(!evidence::checks::valid_proof(&request, &proof));
    proof["target_account_id"] = json!("MockA");
    proof["video_count"] = json!(true);
    assert!(!evidence::checks::valid_proof(&request, &proof));
    proof["video_count"] = json!(2);
    proof["added_video_ids"] = json!(["200001", "200001"]);
    assert!(!evidence::checks::valid_proof(&request, &proof));
}
