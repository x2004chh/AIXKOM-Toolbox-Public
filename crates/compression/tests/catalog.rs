use aixkom_compression::{DEFAULT_RULES, catalog};
use serde_json::{Value, json};
use std::fs;

const KEY: &str = "shop|Main|square";

fn fixture() -> Value {
    json!({"platforms":[
        {"code":"shop", "name":"Shop", "rules":[
            {"image_type":"Main","folder_name":"square","width":48,"height":64,"max_file_kb":100},
            {"image_type":"Hidden","folder_name":"hidden","width":32,"height":32,"enabled":false}
        ]},
        {"code":"off","name":"Disabled","enabled":false,"rules":[
            {"image_type":"Main","folder_name":"square","width":32,"height":32}
        ]}
    ]})
}

#[test]
fn missing_catalog_falls_back_and_bom_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rules.json");
    assert_eq!(
        catalog::read(&path).unwrap(),
        serde_json::from_str::<Value>(DEFAULT_RULES).unwrap()
    );
    assert!(!path.exists());
    fs::write(&path, format!("\u{feff}{}", fixture())).unwrap();
    assert_eq!(catalog::read(&path).unwrap(), fixture());
}

#[test]
fn rejects_corrupt_json() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rules.json");
    fs::write(&path, "{broken").unwrap();
    assert!(catalog::read(&path).is_err());
}

#[test]
fn listing_filters_disabled_platforms_and_rules_and_joins_key() {
    assert_eq!(
        catalog::listing(&fixture()).unwrap(),
        vec![json!({
            "key":KEY,"platform":"Shop","platform_code":"shop","name":"Main",
            "width":48,"height":64,"max_kb":100,"notes":""
        })]
    );
}

#[test]
fn updates_at_inclusive_limits_and_retains_previous_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rules.json");
    let backup = path.with_extension("backup.json");
    let mut old = fixture();
    fs::write(&path, old.to_string()).unwrap();
    for (w, h, kb) in [(16, 16000, 1), (16000, 16, 102400)] {
        let reply = catalog::update(&path, KEY, w, h, kb).unwrap();
        assert_eq!(catalog::read(&backup).unwrap(), old);
        let rule = &mut old["platforms"][0]["rules"][0];
        rule["width"] = json!(w);
        rule["height"] = json!(h);
        rule["max_file_kb"] = json!(kb);
        rule["ratio"] = json!(format!("{w}:{h}"));
        assert_eq!(catalog::read(&path).unwrap(), old);
        assert_eq!(reply["rules"], json!(catalog::listing(&old).unwrap()));
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn rejects_out_of_range_and_unknown_updates_without_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rules.json");
    let original = fixture().to_string();
    fs::write(&path, &original).unwrap();
    for (w, h, kb) in [
        (15, 16, 1),
        (16001, 16, 1),
        (16, 15, 1),
        (16, 16001, 1),
        (16, 16, 0),
        (16, 16, 102401),
    ] {
        assert!(
            catalog::update(&path, KEY, w, h, kb)
                .unwrap_err()
                .to_string()
                .contains("尺寸范围")
        );
    }
    assert!(
        catalog::update(&path, "missing", 16, 16, 1)
            .unwrap_err()
            .to_string()
            .contains("规则不存在")
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn backup_failure_prevents_replacing_active_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rules.json");
    let original = fixture().to_string();
    fs::write(&path, &original).unwrap();
    fs::create_dir(path.with_extension("backup.json")).unwrap();
    assert!(catalog::update(&path, KEY, 16, 16, 1).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn update_rejects_scalar_catalog_with_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rules.json");
    fs::write(&path, "42").unwrap();
    assert!(catalog::update(&path, KEY, 16, 16, 1).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "42");
    assert!(!path.with_extension("backup.json").exists());
}

#[test]
fn malformed_catalogs_fail_read_listing_and_update_without_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rules.json");
    for malformed in [
        json!(42),
        json!(null),
        json!([]),
        json!({}),
        json!({"platforms":{}}),
        json!({"platforms":[42]}),
        json!({"platforms":[{"code":"shop","name":"Shop"}]}),
        json!({"platforms":[{"code":"shop","name":"Shop","rules":{}}]}),
        json!({"platforms":[{"code":"shop","name":"Shop","rules":[[]]}]}),
        json!({"platforms":[{"code":"shop","name":"Shop","rules":[{"image_type":"Main","folder_name":"square","width":32}]}]}),
        json!({"platforms":[{"code":"shop","name":"Shop","rules":[{"image_type":"Main","folder_name":"square","width":32,"height":"bad"}]}]}),
    ] {
        let original = malformed.to_string();
        fs::write(&path, &original).unwrap();
        for error in [
            catalog::read(&path).unwrap_err(),
            catalog::listing(&malformed).unwrap_err(),
            catalog::update(&path, KEY, 16, 16, 1).unwrap_err(),
        ] {
            assert!(error.to_string().contains("平台规则格式无效"), "{error}");
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert!(!path.with_extension("backup.json").exists());
    }
}
