use super::*;
use crate::{
    AppInfo,
    data_root::DataRootGuard,
    handlers,
    modules::{Assembly, Host},
};
use aixkom_contracts::ShutdownCoordinator;
use image::{Rgba, RgbaImage};
use std::{cell::Cell, time::Duration};
static PREVIEW_TESTS: Mutex<()> = Mutex::new(());

#[test]
fn cache_hit_capacity_and_fifo_are_legacy_compatible() {
    let root = tempfile::tempdir().unwrap();
    let mut cache = Cache::default();
    for i in 0..7 {
        cache.insert(root.path(), i.to_string(), json!(i), true);
    }
    assert_eq!(cache.get(root.path(), "0"), Some(json!(0)));
    cache.insert(root.path(), "7".into(), json!(7), true);
    assert_eq!(cache.get(root.path(), "0"), None);
    assert_eq!(cache.get(root.path(), "7"), Some(json!(7)));
    cache.clear(root.path());
    for i in 0..8 {
        cache.insert(root.path(), i.to_string(), json!(i), false);
    }
    assert_eq!(cache.get(root.path(), "0"), Some(json!(0)));
    cache.insert(root.path(), "8".into(), json!(8), false);
    assert_eq!(cache.get(root.path(), "0"), None);
    assert_eq!(cache.get(root.path(), "1"), Some(json!(1)));
}

#[test]
fn cache_replaces_existing_key_without_reordering_and_sorts_nested_config() {
    let root = tempfile::tempdir().unwrap();
    let mut cache = Cache::default();
    for i in 0..7 {
        cache.insert(root.path(), i.to_string(), json!(i), false);
    }
    cache.insert(root.path(), "0".into(), json!("updated"), false);
    assert_eq!(cache.get(root.path(), "0"), Some(json!("updated")));
    cache.insert(root.path(), "7".into(), json!(7), false);
    assert!(cache.get(root.path(), "0").is_some());
    cache.insert(root.path(), "8".into(), json!(8), false);
    assert!(cache.get(root.path(), "0").is_none());
    let a: Value = serde_json::from_str(r#"{"z":{"b":2,"a":1},"a":3}"#).unwrap();
    let b: Value = serde_json::from_str(r#"{"a":3,"z":{"a":1,"b":2}}"#).unwrap();
    assert_eq!(cache::key(a), cache::key(b));
}

#[test]
fn clear_files_clears_cache_after_success_and_keeps_it_on_failure() {
    let dir = tempfile::tempdir().unwrap();
    let state = fixture(dir.path());
    let root = &state.info.data_root;
    let invoke = || {
        serde_json::to_value(state.registry.dispatch(
            &Context {
                state: &state,
                window: None,
            },
            &aixkom_contracts::BridgeRequest {
                method: "clear_files".into(),
                args: vec![],
                request_id: "clear".into(),
            },
        ))
        .unwrap()
    };
    PREVIEW_CACHE
        .lock()
        .unwrap()
        .insert(root, "same-image".into(), json!("cached"), true);
    assert_eq!(invoke()["ok"], true);
    assert_eq!(PREVIEW_CACHE.lock().unwrap().get(root, "same-image"), None);
    PREVIEW_CACHE
        .lock()
        .unwrap()
        .insert(root, "same-image".into(), json!("cached"), true);
    let index_path = root.join("r5-assets/index.json");
    fs::remove_file(&index_path).unwrap();
    fs::create_dir(&index_path).unwrap();
    let failed = invoke();
    assert_eq!(failed["error"], "无法保存素材索引。");
    assert_eq!(
        PREVIEW_CACHE.lock().unwrap().get(root, "same-image"),
        Some(json!("cached"))
    );
    fs::remove_dir(&index_path).unwrap();
    // A poisoned index is rejected before changing or persisting any assets.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _index = state.assets.index.lock().unwrap();
        panic!("fixture failure");
    }));
    assert_eq!(invoke()["ok"], false);
    assert_eq!(
        PREVIEW_CACHE.lock().unwrap().get(root, "same-image"),
        Some(json!("cached"))
    );
    clear_preview_cache(root);
}

#[test]
fn preview_cache_survives_hits_and_reimport_after_clear_recomputes() {
    let _test = PREVIEW_TESTS.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let state = fixture(dir.path());
    let item = asset(&state.info.data_root, "cache-preview");
    RgbaImage::from_pixel(32, 32, Rgba([22, 44, 66, 255]))
        .save(&item.path)
        .unwrap();
    state.assets.index.lock().unwrap().items.push(item.clone());
    let context = Context {
        state: &state,
        window: None,
    };
    let args = [
        json!(item.id),
        json!("compressor"),
        json!({"output_mode":"compression","watermark_mode":"without"}),
    ];
    let first = serde_json::to_value(preview(&context, &args)).unwrap();
    assert_eq!(first["ok"], true, "{first}");
    let second = serde_json::to_value(preview(&context, &args)).unwrap();
    assert_eq!(first, second); // cached temporary path proves no second render
    let mut explicit_defaults = args.clone();
    explicit_defaults[2]["width"] = json!(0);
    explicit_defaults[2]["height"] = json!(0);
    let explicit = serde_json::to_value(preview(&context, &explicit_defaults)).unwrap();
    assert_eq!(explicit["ok"], true, "{explicit}");
    assert_ne!(first["data"]["path"], explicit["data"]["path"]);
    assert_eq!(first["data"]["url"], explicit["data"]["url"]);
    let clear = aixkom_contracts::BridgeRequest {
        method: "clear_files".into(),
        args: vec![],
        request_id: "clear".into(),
    };
    assert_eq!(
        serde_json::to_value(state.registry.dispatch(&context, &clear)).unwrap()["ok"],
        true
    );
    state.assets.index.lock().unwrap().items.push(item.clone());
    let third = serde_json::to_value(preview(&context, &args)).unwrap();
    assert_eq!(third["ok"], true, "{third}");
    assert_ne!(first["data"]["path"], third["data"]["path"]);
    assert_eq!(first["data"]["url"], third["data"]["url"]);
    let mut resized = args.clone();
    resized[2]["width"] = json!(16);
    resized[2]["height"] = json!(16);
    let resized = serde_json::to_value(preview(&context, &resized)).unwrap();
    assert_eq!(resized["data"]["width"], 16);
    // Source and catalog changes invalidate keys, without adding clearing sites.
    RgbaImage::from_pixel(32, 32, Rgba([200, 100, 40, 255]))
        .save(&item.path)
        .unwrap();
    let changed = serde_json::to_value(preview(&context, &args)).unwrap();
    assert_ne!(third["data"]["url"], changed["data"]["url"]);
    fs::write(
        state.info.data_root.join("platform_rules.json"),
        aixkom_compression::DEFAULT_RULES,
    )
    .unwrap();
    let rule_changed = serde_json::to_value(preview(&context, &args)).unwrap();
    assert_eq!(rule_changed["ok"], true, "{rule_changed}");
    assert_ne!(changed["data"]["path"], rule_changed["data"]["path"]);
    clear_preview_cache(&state.info.data_root);
}

#[test]
fn preview_key_preserves_original_config_fields_and_types() {
    let dir = tempfile::tempdir().unwrap();
    let state = fixture(dir.path());
    let context = Context {
        state: &state,
        window: None,
    };
    let config = json!({"output_mode":"compression","watermark_mode":"without","target_percent":"50","width":"0","custom_field":[1,2]});
    let spec = compressor(&context, &config).unwrap();
    let key_config = cache_config(&config, &spec, true);
    assert_eq!(key_config["target_percent"], "50");
    assert_eq!(key_config["width"], "0");
    assert!(key_config.get("height").is_none());
    assert!(key_config.get("target_kb").is_none());
    assert_eq!(key_config["custom_field"], json!([1, 2]));
    assert_eq!(key_config["watermark"]["_asset_snapshot"], true);
    assert_eq!(key_config["watermark"], spec.settings["watermark"]);
    let empty = json!({"rule_keys":[super::super::compression::listing(&context).unwrap()[0]["key"]],"watermark_mode":"without"});
    let spec = compressor(&context, &empty).unwrap();
    let key_config = cache_config(&empty, &spec, true);
    assert!(key_config.get("output_mode").is_none());
    assert_eq!(key_config["target_percent"], 50);
    let estimate_config = cache_config(&empty, &spec, false);
    assert!(
        estimate_config["watermark"]
            .get("_asset_snapshot")
            .is_none()
    );
    assert_eq!(estimate_config["watermark"]["enabled"], false);
}

#[test]
fn queued_preview_discards_obsolete_revision() {
    let (old, _) = overlapping_previews(40, 60);
    assert_eq!(old["data"], json!({"cancelled":true}));
}

#[test]
fn queued_preview_returns_cached_result_for_obsolete_revision() {
    let (old, latest) = overlapping_previews(60, 60);
    assert_eq!(old, latest);
}

fn overlapping_previews(old_percent: u8, latest_percent: u8) -> (Value, Value) {
    use aixkom_contracts::EventSource;
    let _test = PREVIEW_TESTS.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let old_state = fixture(dir.path());
    let latest_state = fixture(dir.path());
    let item = asset(&old_state.info.data_root, "revision");
    RgbaImage::from_pixel(32, 32, Rgba([0, 0, 0, 255]))
        .save(&item.path)
        .unwrap();
    for state in [&old_state, &latest_state] {
        state.assets.index.lock().unwrap().items.push(item.clone());
    }
    let invoke = |state: &ShellState, percent| {
        serde_json::to_value(preview(
            &Context {
                state,
                window: None,
            },
            &[
                json!(item.id),
                json!("compressor"),
                json!({
                    "output_mode": "compression",
                    "watermark_mode": "without",
                    "target_percent": percent,
                }),
            ],
        ))
        .unwrap()
    };
    let (old, latest) = std::thread::scope(|scope| {
        let gate = old_state.assets.index.lock().unwrap();
        let old = scope.spawn(|| invoke(&old_state, old_percent));
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let started = loop {
            if old_state
                .events
                .snapshot(Some(0))
                .unwrap()
                .events
                .iter()
                .any(|event| event.kind == "started")
            {
                break true;
            }
            if std::time::Instant::now() >= deadline {
                break false;
            }
            std::thread::yield_now();
        };
        let latest = started.then(|| invoke(&latest_state, latest_percent));
        drop(gate);
        (old.join().unwrap(), latest)
    });
    clear_preview_cache(&old_state.info.data_root);
    let latest = latest.expect("old preview did not announce its revision");
    assert_eq!(latest["ok"], true, "{latest}");
    assert_eq!(latest["data"]["type"], "result", "{latest}");
    assert_eq!(old["ok"], true, "{old}");
    (old, latest)
}

#[test]
fn rule_edit_idle_guard_rejects_running_and_unknown_status() {
    let dir = tempfile::tempdir().unwrap();
    let export = Export::load(dir.path());
    let message = "请在批量任务结束后编辑规则。";
    for value in [json!(true), Value::Null, json!("false")] {
        export.0.lock().unwrap().status["running"] = value;
        let reply = export
            .while_idle_message(message, || Ok(json!("must not run")))
            .unwrap_err();
        assert_eq!(serde_json::to_value(reply).unwrap()["error"], message);
    }
}

fn fixture(dir: &Path) -> ShellState {
    let assembly = Assembly::production().unwrap();
    let guard = DataRootGuard::new(dir, dir).unwrap();
    let data = guard.resolve(Some(&dir.join("isolated"))).unwrap();
    fs::create_dir_all(&data).unwrap();
    let registry = handlers::Registry::new(&assembly, &data, Host::Isolated).unwrap();
    let methods = assembly.methods;
    ShellState {
        registry,
        assets: handlers::AssetContext::new(data.join("r5-assets"), guard).unwrap(),
        info: AppInfo::from_methods(data, &methods),
        events: Default::default(),
        methods,
        shutdown: Mutex::new(ShutdownCoordinator::new(Duration::from_secs(10))),
    }
}

fn asset(root: &Path, name: &str) -> Asset {
    serde_json::from_value(json!({
        "id":name,"path":root.join(format!("{name}.png")),"name":format!("{name}.png"),
        "relative_dir":"","sku":"sku","category":"","width":32,"height":32,
        "size_kb":1.0,"import_root":"","import_folder":"","import_folder_group":"",
    }))
    .unwrap()
}

fn mark(id: &str) -> watermark::Prepared {
    watermark::Prepared {
        id: id.into(),
        name: id.into(),
        settings: Default::default(),
        image: Arc::new(RgbaImage::from_pixel(6, 6, Rgba([255, 0, 0, 255]))),
    }
}

#[test]
fn pairs_use_asset_order_and_different_marks() {
    let dir = tempfile::tempdir().unwrap();
    let items = [asset(dir.path(), "a"), asset(dir.path(), "b")];
    let rows = pairs(&items, &[mark("red"), mark("green")]);
    assert_eq!(
        rows.iter()
            .map(|p| (p.asset.id.as_str(), p.mark.id.as_str()))
            .collect::<Vec<_>>(),
        [("a", "red"), ("a", "green"), ("b", "red"), ("b", "green")]
    );
}

#[test]
fn both_tools_share_one_running_slot_and_summary() {
    let dir = tempfile::tempdir().unwrap();
    let state = Export::load(dir.path());
    let mut batch = state.0.lock().unwrap();
    assert!(batch.check_idle(BUSY).is_ok());
    batch.status["running"] = json!(true);
    batch.record(json!({"source":"a","error":"missing"}));
    batch.record(json!({"source":"b","compliant":false}));
    assert_eq!(message(&batch.check_idle(BUSY).unwrap_err()), BUSY);
    let summary = batch.snapshot(true);
    assert_eq!(summary["done"], 2);
    assert_eq!(summary["success"], 1);
    assert_eq!(summary["failed_count"], 1);
    assert!(summary.get("results").is_none());
    assert!(summary.get("failures").is_none());
    batch.status["running"] = json!(false);
    assert_eq!(batch.snapshot(true)["results"].as_array().unwrap().len(), 2);
}

#[test]
fn retries_only_the_failed_source_and_watermark_pair() {
    let dir = tempfile::tempdir().unwrap();
    let items = vec![asset(dir.path(), "a"), asset(dir.path(), "b")];
    let job = Job {
        output: dir.path().into(),
        work: Work::Watermark(pairs(&items, &[mark("red"), mark("green")])),
        items,
    };
    let again = job
        .retry(&[
            json!({"source":job.items[0].path,"watermark_id":"green","error":"missing"}),
            json!({"source":job.items[1].path,"watermark_id":"red","error":"missing"}),
        ])
        .unwrap();
    assert_eq!(again.total(), 2);
    let Work::Watermark(rows) = again.work else {
        panic!("水印任务")
    };
    assert_eq!(rows[0].asset.id, "a");
    assert_eq!(rows[0].mark.id, "green");
    assert_eq!(rows[1].asset.id, "b");
    assert_eq!(rows[1].mark.id, "red");
}

#[test]
fn retry_preserves_compression_rule_and_variant() {
    let dir = tempfile::tempdir().unwrap();
    let item = asset(dir.path(), "a");
    let job = Job {
        output: dir.path().into(),
        items: vec![item.clone()],
        work: Work::Compressor(Box::new(Compressor {
            settings: json!({}),
            key_watermark: json!({}),
            mark: None,
        })),
    };
    let failure = json!({"source":item.path,"rule_key":"p|a|b","compression_only":true,"watermark_variant":"with"});
    let retry = job.retry(std::slice::from_ref(&failure)).unwrap();
    let Work::Compressor(spec) = retry.work else {
        panic!("压缩任务")
    };
    assert_eq!(spec.settings["only_tasks"], json!([failure]));
}

#[test]
fn cancellation_between_pairs_keeps_whole_outputs() {
    let tmp = tempfile::tempdir().unwrap();
    let app = fixture(tmp.path());
    let ctx = Context {
        state: &app,
        window: None,
    };
    let root = &app.info.data_root;
    let item = asset(root, "a");
    RgbaImage::from_pixel(32, 32, Rgba([24, 50, 13, 255]))
        .save(&item.path)
        .unwrap();
    let items = vec![item];
    let job = Job {
        output: root.join("outputs"),
        work: Work::Watermark(pairs(&items, &[mark("keep"), mark("skip")])),
        items,
    };
    let state = Export::load(root);
    {
        let mut lock = state.0.lock().unwrap();
        lock.status["running"] = json!(true);
        lock.status["total"] = json!(2);
    }
    let checks = Cell::new(0);
    assert!(
        run(&ctx, &state, &job, &|| {
            let n = checks.get();
            checks.set(n + 1);
            n >= 1
        })
        .is_err()
    );
    let status = read_json::<Value>(&root.join(LAST_JOB)).unwrap();
    assert_eq!(status["cancelled"], true);
    assert_eq!(status["done"], 1);
    let output = Path::new(status["results"][0]["path"].as_str().unwrap());
    assert_eq!(image::open(output).unwrap().width(), 32);
    assert_eq!(fs::read_dir(output.parent().unwrap()).unwrap().count(), 1);
    assert!(!job.output.join("批量添加水印").join("skip").exists());
}

#[test]
fn validates_output_path_before_creation() {
    let tmp = tempfile::tempdir().unwrap();
    let app = fixture(tmp.path());
    let ctx = Context {
        state: &app,
        window: None,
    };
    for arg in [Value::Null, json!(" "), json!([])] {
        assert_eq!(
            message(&output_dir(&ctx, &arg).unwrap_err()),
            "请选择输出文件夹。"
        );
    }
    let existing = tmp.path().join("existing");
    fs::write(&existing, "keep").unwrap();
    assert!(output_dir(&ctx, &json!(existing)).is_err());
    assert_eq!(fs::read_to_string(existing).unwrap(), "keep");
    let missing = app.info.data_root.join("new").join("sub");
    assert_eq!(output_dir(&ctx, &json!(missing)).unwrap(), missing);
    assert!(!missing.exists());
}

#[test]
fn history_is_atomic_retained_and_newest_first() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(HISTORY);
    let before: Vec<_> = (0..102).map(|id| json!({"id":id})).collect();
    atomic_json(&path, &before).unwrap();
    let status = json!({"id":"latest","tool":"compressor","created_at":"date","output":"out",
        "total":3,"success":2,"cancelled":false,"failures":[{"error":"a"}],
        "results":[{"compliant":false,"error":"a"},{"compliant":false},{"compliant":true}]});
    write_history(dir.path(), &status).unwrap();
    let rows = read_json::<Vec<Value>>(&path).unwrap();
    assert_eq!(rows.len(), 103);
    assert_eq!(rows[102]["id"],101);
    assert_eq!(rows[0]["id"], "latest");
    assert_eq!(rows[0]["failed"], 1);
    assert_eq!(rows[0]["needs_review"], 1);
    assert_eq!(rows[99]["id"], 98);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn bad_state_files_fall_back_and_interrupted_state_is_recovered() {
    let dir = tempfile::tempdir().unwrap();
    let last = dir.path().join(LAST_JOB);
    let history = dir.path().join(HISTORY);
    fs::write(&last, b"{bad").unwrap();
    fs::write(&history, b"{bad").unwrap();
    assert_eq!(
        Export::load(dir.path()).0.lock().unwrap().status,
        initial_status()
    );
    let mut status = initial_status();
    status["running"] = json!(true);
    atomic_json(&last, &status).unwrap();
    let recovered = Export::load(dir.path());
    let recovered = &recovered.0.lock().unwrap().status;
    assert_eq!(recovered["running"], false);
    assert_eq!(recovered["interrupted"], true);
    assert_eq!(recovered["cancelled"], true);
    write_history(dir.path(), recovered).unwrap();
    assert_eq!(fs::read(&history).unwrap(),b"{bad");
    assert!(history_issue(dir.path()));
    atomic_json(&history,&vec![json!({"id":"old"})]).unwrap();
    write_history(dir.path(),recovered).unwrap();
    assert!(!history_issue(dir.path()));
    assert_eq!(read_json::<Vec<Value>>(&history).unwrap().len(), 2);
}

#[test]
fn compressor_config_validates_original_error_messages() {
    let tmp = tempfile::tempdir().unwrap();
    let app = fixture(tmp.path());
    let ctx = Context {
        state: &app,
        window: None,
    };
    for (config, expected) in [
        (json!({"output_mode":"x"}), "输出模式无效。"),
        (json!({}), "请至少选择一种输出规格。"),
        (
            json!({"rule_keys":["absent"]}),
            "规格已不存在，请重新选择。",
        ),
        (
            json!({"output_mode":"compression","watermark_mode":"x"}),
            "请选择有水印、无水印或两种版本。",
        ),
        (
            json!({"output_mode":"compression","compression_target":"x"}),
            "压缩体积方式无效。",
        ),
        (
            json!({"output_mode":"compression","width":16001}),
            "尺寸必须在 0 至 16000 像素之间。",
        ),
    ] {
        assert_eq!(message(&compressor(&ctx, &config).err().unwrap()), expected);
    }
}

#[test]
fn history_large_pages_are_recoverable() {
 let dir=tempfile::tempdir().unwrap();let root=dir.path();
 let before:Vec<_>=(0..10000).map(|id|json!({"id":id})).collect();
 atomic_json(&root.join(HISTORY),&before).unwrap();
 write_history(root,&json!({"id":"new"})).unwrap();
 let mut rows=read_history(&root.join(HISTORY)).unwrap();
 assert_eq!(rows.len(),500);
 for i in 0..20{rows.extend(older_images(root,i).unwrap()["rows"].as_array().unwrap().clone());}
 assert_eq!(&rows[1..],before);
}
