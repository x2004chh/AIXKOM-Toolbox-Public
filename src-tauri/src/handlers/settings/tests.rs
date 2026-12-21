use super::*;
use tempfile::tempdir;
#[test]
fn original_session_fixture_roundtrips_byte_for_byte() {
    let bytes = include_bytes!("../../../../migration/r08b/python-session.json");
    let data: Value = serde_json::from_slice(bytes).unwrap();
    let d = tempdir().unwrap();
    let p = d.path().join("session.json");
    write(&p, &data).unwrap();
    assert_eq!(fs::read(p).unwrap(), bytes);
}
#[test]
fn missing_corrupt_and_unreadable_files_fall_back() {
    let d = tempdir().unwrap();
    let r = d.path();
    for name in [
        "watermark_presets.json",
        "preferences.json",
        "session.json",
        "history.json",
    ] {
        fs::write(r.join(name), b"\xff{").unwrap();
    }
    assert_eq!(
        preferences(r),
        json!({"theme":"light","reduce_motion":false})
    );
    assert_eq!(presets(r), json!([]));
    assert_eq!(history(r), json!([]));
    initialize(r);
    assert_eq!(session(r)["schema_version"], 2);
    fs::remove_file(r.join("history.json")).unwrap();
    assert_eq!(history(r), json!([]));
    fs::create_dir(r.join("history.json")).unwrap();
    assert_eq!(history(r), json!([]));
}
#[test]
fn history_observes_atomic_export_replacements() {
    let d = tempdir().unwrap();
    let r = d.path();
    for id in 1..4 {
        let rows = json!([{"id":id}]);
        write(&r.join("history.json"), &rows).unwrap();
        assert_eq!(history(r), rows)
    }
}
#[test]
fn failed_atomic_replace_removes_temporary_file() {
    let d = tempdir().unwrap();
    let p = d.path().join("existing");
    fs::create_dir(&p).unwrap();
    assert!(write(&p, &json!("x")).is_err());
    assert!(p.is_dir());
    assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
}
#[test]
fn preferences_follow_python_truthiness() {
    let d = tempdir().unwrap();
    for (v, expected) in [
        (
            json!({"theme":"dark","reduce_motion":"false"}),
            json!({"theme":"dark","reduce_motion":true}),
        ),
        (
            json!({"theme":"auto","reduce_motion":[]}),
            json!({"theme":"light","reduce_motion":false}),
        ),
    ] {
        assert_eq!(set_preferences(d.path(), &v).unwrap(), expected);
        assert_eq!(preferences(d.path()), expected);
    }
}
#[test]
fn session_preserves_python_items_and_migrates_only_on_restart() {
    let d = tempdir().unwrap();
    let r = d.path();
    let p = r.join("session.json");
    write(
        &p,
        &json!({"items":[{"custom":1}],"output":"E:/output","session":{}}),
    )
    .unwrap();
    store_session(r, &json!({"schema_version":1,"tool":"photo-editor"}), None).unwrap();
    assert_eq!(session(r)["schema_version"], 1);
    initialize(r);
    assert_eq!(session(r)["tool"], "home");
    assert_eq!(session(r)["compressor"]["target_percent"], 50);
    assert_eq!(envelope(r)["items"][0]["custom"], 1);
    assert_eq!(envelope(r)["output"], "E:/output");
    assert!(store_session(r, &json!([]), None).is_err());
    store_session(r, &json!({}), Some(json!({"items":[],"output":"D:/new"}))).unwrap();
    assert_eq!(envelope(r)["output"], "D:/new");
}
#[test]
fn presets_validate_names_ids_settings_and_unicode_duplicates() {
    let d = tempdir().unwrap();
    let r = d.path();
    let cfg = json!({"item_ids":[],"original":true,"_asset_snapshot":true,"opacity":"65"});
    let add = |name: &Value| change_preset(r, Some(name), Some(&cfg), None);
    for name in [" ".into(), "名".repeat(81)] {
        assert_eq!(add(&json!(name)).unwrap_err(), "名称请填写 1–80 个字符。")
    }
    let list = add(&json!(" Straße/A ")).unwrap();
    let item = &list["presets"][0];
    assert_eq!(item["config"], json!({"opacity":"65"}));
    assert_eq!(item["name"], "Straße/A");
    assert_eq!(
        uuid::Uuid::parse_str(item["id"].as_str().unwrap())
            .unwrap()
            .get_version_num(),
        4
    );
    assert!(add(&json!("STRASSE/A")).unwrap_err().contains("同名"));
    let id = Some(&item["id"]);
    assert_eq!(
        change_preset(r, Some(&json!("新")), None, id).unwrap()["presets"][0]["name"],
        "新"
    );
    assert!(
        change_preset(r, Some(&json!("新")), Some(&json!({"opacity":0})), id)
            .unwrap_err()
            .contains("opacity")
    );
    assert_eq!(
        change_preset(r, None, None, id).unwrap()["presets"],
        json!([])
    );
    assert_eq!(
        change_preset(r, None, None, id).unwrap()["presets"],
        json!([])
    );
    for cfg in [Some(&cfg), None] {
        assert_eq!(
            change_preset(r, Some(&json!("新")), cfg, id).unwrap_err(),
            "预设不存在。"
        )
    }
}
#[test]
fn template_dialog_cancel_and_extension() {
    let d = tempdir().unwrap();
    let r = d.path();
    let t = json!("compressor");
    let c = json!({"output_mode":"compression","item_ids":[]});
    assert_eq!(save(r, &t, &c, || None).unwrap(), json!({"cancelled":true}));
    assert_eq!(load(r, None).unwrap(), json!({"cancelled":true}));
    for (name, actual) in [("a", "a.json"), ("b.JSON", "b.JSON")] {
        let p = r.join(actual);
        assert_eq!(
            save(r, &t, &c, || Some(r.join(name))).unwrap(),
            json!({"path":p})
        );
        assert_eq!(
            load(r, Some(p)).unwrap(),
            json!({"tool":t,"config":{"output_mode":"compression"}})
        )
    }
}
#[test]
fn template_rejects_invalid_files_and_upgrades_legacy() {
    let d = tempdir().unwrap();
    let r = d.path();
    let p = r.join("legacy.json");
    for v in [
        json!({}),
        json!({"version":2,"settings":{}}),
        json!({"version":1,"tool":"compressor","config":[]}),
    ] {
        write(&p, &v).unwrap();
        assert_eq!(load(r, Some(p.clone())).unwrap_err(), "模板格式无效。")
    }
    write(
        &p,
        &json!({"version":1,"settings":{"watermark_ids":["builtin","builtin"]}}),
    )
    .unwrap();
    assert_eq!(load(r, Some(p.clone())).unwrap()["tool"], "watermark");
    fs::write(&p, b"{").unwrap();
    assert!(load(r, Some(p)).is_err());
    assert!(save(r, &json!("bad"), &json!({}), || panic!()).is_err());
}
#[test]
fn invalid_template_settings_are_rejected_before_dialog() {
    let d = tempdir().unwrap();
    for (tool, cfg, msg) in [
        ("compressor", json!({}), "请至少选择一种输出规格。"),
        ("compressor", json!({"output_mode":"bad"}), "输出模式无效。"),
        (
            "watermark",
            json!({"watermark_configs":[]}),
            "请至少选择一个水印。",
        ),
        (
            "watermark",
            json!({"watermark_configs":[{"watermark_id":"builtin"},{"watermark_id":"builtin"}]}),
            "同一个水印只能选择一次，请合并该水印的参数。",
        ),
        (
            "watermark",
            json!({"watermark_id":"missing"}),
            "选中的水印素材不存在，请重新选择。",
        ),
        (
            "watermark",
            json!({"kind":"文字水印","text":" "}),
            "请输入文字水印内容。",
        ),
    ] {
        assert_eq!(
            save(d.path(), &json!(tool), &cfg, || panic!()).unwrap_err(),
            msg
        )
    }
}

#[test]
fn unreadable_session_target_still_bootstraps() {
    let d = tempdir().unwrap();
    fs::create_dir(d.path().join("session.json")).unwrap();
    initialize(d.path());
    assert_eq!(session(d.path())["schema_version"], 2);
    assert!(store_session(d.path(), &json!({}), None).is_err());
}
#[test]
fn preference_and_preset_write_errors_preserve_existing_targets() {
    let d = tempdir().unwrap();
    assert!(set_preferences(d.path(), &json!([])).is_err());
    fs::create_dir(d.path().join("preferences.json")).unwrap();
    assert!(set_preferences(d.path(), &json!({})).is_err());
    fs::create_dir(d.path().join("watermark_presets.json")).unwrap();
    assert!(change_preset(d.path(), None, None, Some(&json!("x"))).is_err());
}

#[test]
fn newer_python_session_takes_precedence_over_stale_asset_index() {
    use std::time::{Duration, SystemTime};
    let d = tempdir().unwrap();
    let r = d.path();
    initialize(r);
    assert!(!latest_assets(r));
    let dir = r.join("r5-assets");
    fs::create_dir(&dir).unwrap();
    let index = fs::File::create(dir.join("index.json")).unwrap();
    index
        .set_modified(SystemTime::now() + Duration::from_secs(10))
        .unwrap();
    assert!(latest_assets(r));
    index
        .set_modified(SystemTime::now() - Duration::from_secs(10))
        .unwrap();
    assert!(!latest_assets(r));
}
