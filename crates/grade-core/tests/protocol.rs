use aixkom_grade_core::{current, normalize, reply, request};
use serde_json::{Value, json};

#[test]
fn rpc_matches_numeric_request_id_and_rejects_bad_frames() {
    let id = 9_007_199_254_740_993;
    assert_eq!(
        request(id, "initialize", json!({})),
        json!({"jsonrpc":"2.0","id":id,"method":"initialize","params":{}})
    );
    assert_eq!(reply("{\"id\":2,\"result\":true}", id), Ok(None));
    assert_eq!(reply("{\"id\":\"2\",\"result\":true}", 2), Ok(None));
    assert_eq!(
        reply("{\"id\":2,\"result\":null}", 2),
        Ok(Some(Value::Null))
    );
    assert!(reply("{\"id\":2,", 2).is_err());
    assert!(reply("{} {}", 2).is_err());
    assert!(reply("{\"id\":2}", 2).is_err());
    assert!(
        reply("{\"id\":2,\"error\":{\"message\":\"fixture\"}}", 2)
            .unwrap_err()
            .contains("fixture")
    );
}

#[test]
fn only_latest_preview_generation_is_current() {
    assert!(current(8, 8));
    assert!(!current(7, 8));
    assert!(!current(9, 8));
}

#[test]
fn normalization_rounds_values_and_removes_global_defaults() {
    assert_eq!(
        normalize(
            &json!({"light.exposure":0,"wb.temp":6500,"mixer.red.sat":1.23456789,"spots":[]})
        )
        .unwrap(),
        json!({"mixer.red.sat":1.234568})
    );
    assert!(normalize(&json!({"light.exposure":5.000001})).is_err());
    assert!(normalize(&json!({"wb.temp":"6500"})).is_err());
    assert!(normalize(&json!({"mixer.cyan.sat":0})).is_err());
}

#[test]
fn local_adjustments_materialize_defaults_and_require_paired_source_coordinates() {
    assert_eq!(
        normalize(&json!({"masks":[{"x":0.1,"y":0.4}],"spots":[{"x":0.6,"y":0.2}]})).unwrap(),
        json!({"masks":[{"x":0.1,"y":0.4,"rx":0.2,"ry":0.2,"feather":0.3,"exposure":0.75}],
               "spots":[{"x":0.6,"y":0.2,"mode":"heal","size":0.03}]})
    );
    assert!(normalize(&json!({"spots":[{"x":0.1,"y":0.4,"sx":0.1}]})).is_err());
    assert!(normalize(&json!({"masks":[{"x":0.1,"y":0.4,"extra":1}]})).is_err());
}
