use aixkom_compression::{Request, execute, execute_with_watermark};
use image::{GenericImageView, Rgba, RgbaImage};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    fs,
    path::{Path, PathBuf},
};

struct Fixture {
    dir: tempfile::TempDir,
    source: PathBuf,
    rules: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.png");
        RgbaImage::from_pixel(16, 32, Rgba([200, 20, 40, 255]))
            .save(&source)
            .unwrap();
        let rules = dir.path().join("rules.json");
        fs::write(
            &rules,
            json!({"platforms":[{"name":"Shop","code":"shop","rules":[{
                "image_type":"Main","folder_name":"square","width":32,"height":32,
                "output_format":"png", "max_file_kb":100
            }]}]})
            .to_string(),
        )
        .unwrap();
        Self { dir, source, rules }
    }

    fn request(&self, operation: &str, settings: Value) -> Request {
        serde_json::from_value(json!({
            "operation":operation, "output_dir":self.dir.path().join("out"),
            "preview_path":self.dir.path().join("preview.png"), "rules_path":self.rules,
            "rule_keys":["shop|Main|square"],
            "items":[{"path":self.source,"sku":"SKU","original_size_bytes":91713}],
            "settings":settings,
        }))
        .unwrap()
    }
}

fn run(request: Request, cancel: &dyn Fn() -> bool) -> (i32, Vec<Value>) {
    let mut events = Vec::new();
    let code = execute(request, cancel, &mut |event| events.push(event));
    (code, events)
}

#[test]
fn estimate_reports_exact_limit_for_platform_and_copy_without_writing() {
    let fixture = Fixture::new();
    let original = fs::read(&fixture.source).unwrap();
    let (code, events) = run(
        fixture.request(
            "estimate",
            json!({
                "output_mode":"both","compression_target":"percent","target_percent":64.2
            }),
        ),
        &|| false,
    );
    assert_eq!(code, 0, "{events:?}");
    assert_eq!(events[0], json!({"type":"started","total":2}));
    for (event, width, copy) in [(&events[1], 32, false), (&events[2], 16, true)] {
        assert_eq!(event["width"], width);
        assert_eq!(event["height"], 32);
        assert_eq!(event["limit_kb"], 58_879.0 / 1024.0);
        assert_eq!(event["compression_only"], copy);
        assert_eq!(event["compliant"], true);
        assert_eq!(event["estimated"], true);
        assert!(event.get("path").is_none());
    }
    assert_eq!(fs::read_dir(fixture.dir.path()).unwrap().count(), 2);
    assert_eq!(fs::read(&fixture.source).unwrap(), original);
}

#[test]
fn preview_pixels_distinguish_white_padding_from_center_crop() {
    let fixture = Fixture::new();
    for (mode, edge_pixel) in [
        ("padding", Rgba([255; 4])),
        ("center_crop", Rgba([200, 20, 40, 255])),
    ] {
        let (code, events) = run(
            fixture.request("preview", json!({"fit_mode":mode})),
            &|| false,
        );
        assert_eq!(code, 0, "{events:?}");
        let path = Path::new(events[1]["path"].as_str().unwrap());
        let preview = image::open(path).unwrap();
        assert_eq!(preview.dimensions(), (32, 32));
        assert_eq!(preview.get_pixel(0, 16), edge_pixel);
        assert_eq!(preview.get_pixel(16, 16), Rgba([200, 20, 40, 255]));
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn png_with_impossible_byte_target_reports_noncompliance() {
    let fixture = Fixture::new();
    let mut request = serde_json::to_value(json!({"items":[]})).unwrap();
    request["items"] = json!([{"path":fixture.source, "original_size_bytes":100}]);
    request["operation"] = json!("estimate");
    request["rules_path"] = json!(fixture.rules);
    request["rule_keys"] = json!(["shop|Main|square"]);
    request["settings"] = json!({"compression_target":"percent","target_percent":1});
    let (code, events) = run(serde_json::from_value(request).unwrap(), &|| false);
    assert_eq!(code, 0, "{events:?}");
    assert_eq!(events[1]["compliant"], false);
    assert_eq!(events[1]["limit_kb"], 1.0 / 1024.0);
    assert_eq!(
        events[1]["warnings"],
        json!(["PNG 压缩后仍超出目标大小限制"])
    );
}

#[test]
fn concurrent_exports_preserve_existing_file_and_publish_complete_images() {
    let fixture = Fixture::new();
    let (code, initial) = run(fixture.request("export", json!({})), &|| false);
    assert_eq!(code, 0, "{initial:?}");
    let existing = PathBuf::from(initial[1]["path"].as_str().unwrap());
    fs::write(&existing, b"keep existing").unwrap();
    let paths = std::thread::scope(|scope| {
        let jobs = (0..3)
            .map(|_| {
                scope.spawn(|| {
                    let (code, events) = run(fixture.request("export", json!({})), &|| false);
                    assert_eq!(code, 0, "{events:?}");
                    PathBuf::from(events[1]["path"].as_str().unwrap())
                })
            })
            .collect::<Vec<_>>();
        jobs.into_iter()
            .map(|job| job.join().unwrap())
            .collect::<std::collections::HashSet<_>>()
    });
    assert_eq!(paths.len(), 3);
    for path in paths {
        assert_eq!(image::open(path).unwrap().dimensions(), (32, 32));
    }
    assert_eq!(fs::read(&existing).unwrap(), b"keep existing");
    assert_eq!(fs::read_dir(existing.parent().unwrap()).unwrap().count(), 4);
}

#[test]
fn preview_can_atomically_replace_an_existing_path() {
    let fixture = Fixture::new();
    let path = fixture.dir.path().join("preview.png");
    fs::write(&path, b"old preview").unwrap();

    for color in [[200, 20, 40, 255], [40, 200, 20, 255], [20, 40, 200, 255]] {
        RgbaImage::from_pixel(16, 32, Rgba(color))
            .save(&fixture.source)
            .unwrap();
        let (code, events) = run(fixture.request("preview", json!({})), &|| false);
        assert_eq!(code, 0, "{events:?}");
        assert_eq!(events[1]["path"], json!(path));
        let preview = image::open(&path).unwrap();
        assert_eq!(preview.dimensions(), (32, 32));
        assert_eq!(preview.get_pixel(16, 16), Rgba(color));
        assert_eq!(fs::read_dir(fixture.dir.path()).unwrap().count(), 3);
    }
}

#[test]
fn cancelled_preview_keeps_previous_file_and_removes_staged_image() {
    let fixture = Fixture::new();
    let path = fixture.dir.path().join("preview.png");
    let initial = run(fixture.request("preview", json!({})), &|| false);
    assert_eq!(initial.0, 0, "{:?}", initial.1);
    let old = fs::read(&path).unwrap();
    let staged = Cell::new(false);
    let cancel = || {
        if staged.get() || fs::read_dir(fixture.dir.path()).unwrap().count() == 4 {
            assert_eq!(fs::read(&path).unwrap(), old);
            staged.set(true);
        }
        staged.get()
    };
    let (code, events) = run(
        fixture.request("preview", json!({"fit_mode": "padding"})),
        &cancel,
    );
    assert_eq!(code, 3, "{events:?}");
    assert!(staged.get());
    assert_eq!(
        events,
        [
            json!({"type":"started","total":1}),
            json!({"type":"done","total":1,"success":0,"failed":0,"cancelled":true}),
        ]
    );
    assert_eq!(fs::read(&path).unwrap(), old);
    assert_eq!(fs::read_dir(fixture.dir.path()).unwrap().count(), 3);
}

#[test]
fn preview_cannot_replace_the_source_image() {
    let fixture = Fixture::new();
    let original = fs::read(&fixture.source).unwrap();
    let request = serde_json::from_value(json!({
        "operation":"preview", "preview_path":fixture.source.with_extension("jpg"),
        "rules_path":fixture.rules, "rule_keys":["shop|Main|square"],
        "items":[{"path":fixture.source,"sku":"SKU"}],
    }))
    .unwrap();
    let (code, events) = run(request, &|| false);
    assert_eq!(code, 2, "{events:?}");
    assert_eq!(events[1]["error"], "输出文件不能与原图相同。");
    assert_eq!(fs::read(&fixture.source).unwrap(), original);
    assert_eq!(fs::read_dir(fixture.dir.path()).unwrap().count(), 2);
}

#[test]
fn watermarked_preview_replaces_existing_preview_at_the_same_path() {
    let fixture = Fixture::new();
    let path = fixture.dir.path().join("preview.png");
    let (code, events) = run(
        fixture.request("preview", json!({"fit_mode":"center_crop"})),
        &|| false,
    );
    assert_eq!(code, 0, "{events:?}");

    let mut events = Vec::new();
    let mark = Rgba([12, 34, 56, 255]);
    let code = execute_with_watermark(
        fixture.request(
            "preview",
            json!({"watermark_mode":"both","fit_mode":"center_crop"}),
        ),
        &|canvas| {
            canvas.put_pixel(16, 16, mark);
            Ok(())
        },
        &|| false,
        &mut |event| events.push(event),
    );
    assert_eq!(code, 0, "{events:?}");
    assert_eq!(events[0]["total"], 1);
    assert_eq!(events[1]["watermark_variant"], "with");
    assert_eq!(events[1]["path"], json!(path));
    assert_eq!(image::open(&path).unwrap().get_pixel(16, 16), mark);
    assert_eq!(fs::read_dir(fixture.dir.path()).unwrap().count(), 3);
}

#[test]
fn export_allocates_next_name_when_the_first_is_taken() {
    let fixture = Fixture::new();
    for (layout, first, second) in [
        ("", "SKU_square_01.png", "SKU_square_02.png"),
        ("commerce_v12", "source_01.png", "source_02.png"),
    ] {
        let request = || fixture.request("export", json!({"output_layout":layout}));
        let (code, events) = run(request(), &|| false);
        assert_eq!(code, 0, "{events:?}");
        let existing = PathBuf::from(events[1]["path"].as_str().unwrap());
        assert_eq!(existing.file_name().unwrap(), first);
        fs::write(&existing, b"existing export").unwrap();

        let (code, events) = run(request(), &|| false);
        assert_eq!(code, 0, "{events:?}");
        let new = existing.with_file_name(second);
        assert_eq!(events[1]["path"], json!(new));
        assert_eq!(image::open(new).unwrap().dimensions(), (32, 32));
        assert_eq!(fs::read(&existing).unwrap(), b"existing export");
        assert_eq!(fs::read_dir(existing.parent().unwrap()).unwrap().count(), 2);
    }
}

fn subject_fixture() -> Fixture {
    let fixture = Fixture::new();
    let mut rules: Value = serde_json::from_slice(&fs::read(&fixture.rules).unwrap()).unwrap();
    let r = &mut rules["platforms"][0]["rules"][0];
    r["width"] = json!(20);
    r["height"] = json!(40);
    r["use_subject_detection"] = json!(true);
    r["safe_crop"] = json!(true);
    fs::write(&fixture.rules, rules.to_string()).unwrap();
    RgbaImage::from_fn(80, 40, |x, y| Rgba([x as u8 * 3, y as u8 * 6, 40, 255]))
        .save(&fixture.source)
        .unwrap();
    fixture
}

#[test]
fn enabled_subject_rule_auto_uses_center_crop() {
    let f = subject_fixture();
    let (code, a) = run(f.request("preview", json!({})), &|| false);
    assert_eq!(code, 0, "{a:?}");
    let auto = fs::read(a[1]["path"].as_str().unwrap()).unwrap();
    let (code, b) = run(
        f.request("preview", json!({"fit_mode":"center_crop"})),
        &|| false,
    );
    assert_eq!(code, 0);
    assert_eq!(auto, fs::read(b[1]["path"].as_str().unwrap()).unwrap());
}

#[test]
fn explicit_safe_crop_uses_full_image_without_analysis() {
    let f = subject_fixture();
    for anchored in [false, true] {
        let ratio = if anchored { 1.2 } else { 0.0 };
        let (code, events) = run(
            f.request(
                "preview",
                json!({"fit_mode":"safe_crop", "unify_ratio":ratio,"anchor":"bottom_right"}),
            ),
            &|| false,
        );
        assert_eq!(code, 0, "{events:?}");
        let source = image::open(&f.source).unwrap();
        let (x, y, w, h) = aixkom_compression_core::unified_crop((80, 40), ratio, "bottom_right");
        // Legacy full-image subject plus margins clamps to the entire unified source.
        for full in [false, true] {
            for garment in [false, true] {
                assert_eq!(
                    aixkom_compression_core::safe_crop(
                        (w, h),
                        (20, 40),
                        (0, 0, w, h),
                        0,
                        full,
                        garment
                    ),
                    (0, 0, w, h)
                );
            }
        }
        let expected = source
            .crop_imm(x, y, w, h)
            .resize_exact(20, 40, image::imageops::FilterType::CatmullRom)
            .to_rgba8();
        assert_eq!(
            image::open(events[1]["path"].as_str().unwrap())
                .unwrap()
                .to_rgba8(),
            expected
        );
    }
}

#[test]
fn removed_subject_field_is_ignored_like_other_unknown_fields() {
    let f = subject_fixture();
    let request = |extra: Value| {
        serde_json::from_value::<Request>(json!({
            "operation":"preview","preview_path":f.dir.path().join("preview.png"),
            "rules_path":f.rules,"rule_keys":["shop|Main|square"],
            "items":[{"path":f.source,"transitional_subject":extra,"unknown":true}],
            "settings":{"fit_mode":"safe_crop"},"unknown":42
        }))
        .unwrap()
    };
    let (_, baseline) = run(request(Value::Null), &|| false);
    let bytes = fs::read(baseline[1]["path"].as_str().unwrap()).unwrap();
    for extra in [
        json!("invalid former schema"),
        json!({"subject":[0,0,1,1],"face_height":500}),
    ] {
        let (code, events) = run(request(extra), &|| false);
        assert_eq!(code, 0);
        assert_eq!(
            bytes,
            fs::read(events[1]["path"].as_str().unwrap()).unwrap()
        );
    }
}
