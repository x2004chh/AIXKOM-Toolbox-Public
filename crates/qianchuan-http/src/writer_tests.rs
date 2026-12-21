use super::*;
#[test]
fn decimal_and_id_checks_do_not_silently_round_outbound_numbers() {
    assert!(numeric_id(&json!(true), "计划").is_err());
    assert!(numeric_id(&json!("9223372036854775808"), "计划").is_err());
    assert_eq!(numeric_id(&json!("000123"), "计划").unwrap(), 123);
    assert!(number(&json!("9007199254740993"), "ROI", true).is_err());
    assert!(number(&json!("1.001"), "ROI", true).is_err());
    assert!(number(&json!("NaN"), "ROI", true).is_err());
    assert_eq!(number(&json!("1.20e+1"), "ROI", true).unwrap(), 12.);
}
#[test]
fn business_error_classification_is_not_based_on_http_status() {
    for (code, rejected) in [
        (Some(40001), true),
        (Some(61002), true),
        (Some(61003), true),
        (Some(50000), false),
        (None, false),
    ] {
        let e = WriteError::platform(Error {
            category: "platform",
            message: "合成错误".into(),
            status: Some(403),
            business_code: code,
            retry_after: None,
            request_id: None,
        });
        assert_eq!(e.rejected, rejected);
        assert!(!format!("{e:?}").contains("合成错误"));
    }
}
#[test]
fn log_children_and_non_bid_edits_follow_the_original_roi_window() {
    let plan = 100005;
    let row = json!({"object_id":plan,"object_type":"AD","create_time":"2033-05-18 11:33:20","content_title":"修改计划名称","sub_logs":[{"content_title":"修改 ROI","create_time":2000000000}]});
    assert_eq!(
        last_log(&row, plan, 1999996400., 2000000000., &Value::Null).unwrap(),
        2000000000.
    );
    assert!(
        last_log(
            &json!({"content_title":"修改 ROI","create_time":2000000001}),
            plan,
            1999996400.,
            2000000000.,
            &Value::Null
        )
        .is_err()
    );
}
