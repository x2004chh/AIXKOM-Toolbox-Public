use std::{collections::HashSet, fs, path::Path, sync::Barrier};

use aixkom_watermark::{
    BatchMark, BatchSource, Entry, Pair, Settings, export_batch, export_one, open_source,
    prepare_watermark,
};

fn fixtures() -> &'static Path {
    Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../migration/r04/fixtures"
    ))
}

fn test_dir() -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::create_dir_all(root).unwrap();
    tempfile::tempdir_in(root).unwrap()
}

fn settings() -> Settings {
    Settings {
        image_path: fixtures().join("logo.png"),
        trim: false,
        width_percent: 20.0,
        opacity: 67,
        margin: 5,
        ..Settings::default()
    }
}

fn source(path: &str, relative: &str) -> Entry {
    Entry {
        path: fixtures().join(path),
        relative_dir: relative.into(),
    }
}

#[test]
fn png_export_matches_pillow_and_preserves_existing_files_during_concurrent_publication() {
    let output = test_dir();
    let settings = settings();
    let base = prepare_watermark(&settings, None).unwrap();
    let entry = source("男装/款式甲/商品.png", "男装/黑色");
    let before = fs::read(&entry.path).unwrap();
    let group = output.path().join(&entry.relative_dir);
    fs::create_dir_all(&group).unwrap();
    let sentinel = group.join("商品_水印.png");
    fs::write(&sentinel, b"KEEP EXISTING").unwrap();
    let barrier = Barrier::new(2);
    let mut paths = std::thread::scope(|scope| {
        let write = || {
            barrier.wait();
            export_one(&entry, output.path(), &base, &settings)
                .unwrap()
                .path
        };
        let a = scope.spawn(write);
        let b = scope.spawn(write);
        [a.join().unwrap(), b.join().unwrap()]
    });
    paths.sort();
    assert_eq!(paths[0], group.join("商品_水印_2.png"));
    assert_eq!(paths[1], group.join("商品_水印_3.png"));
    assert_eq!(fs::read(sentinel).unwrap(), b"KEEP EXISTING");
    assert_eq!(fs::read(entry.path).unwrap(), before);
    assert_eq!(fs::read_dir(&group).unwrap().count(), 3);
    let expected = fixtures().join("../golden/fixed_transparent/男装/黑色/商品_水印_2.png");
    let expected = open_source(&expected, None).unwrap().pixels;
    assert_eq!(expected.dimensions(), (245, 137));
    for path in paths {
        assert_eq!(open_source(&path, None).unwrap().pixels, expected);
    }
}

#[test]
fn batch_groups_failures_and_retries_by_source_and_mark() {
    let output = test_dir();
    let good = BatchSource {
        entry: source("男装/款式甲/商品.png", "细节"),
        import_folder_group: Some("款式甲".into()),
        category: "备选/图".into(),
    };
    let bad = BatchSource {
        entry: Entry {
            path: output.path().join("缺图.png"),
            relative_dir: "细节".into(),
        },
        ..good.clone()
    };
    let first = BatchMark {
        id: "a".into(),
        name: "品牌/A".into(),
        settings: settings(),
    };
    let second = BatchMark {
        id: "b".into(),
        name: "品牌_A".into(),
        settings: Settings {
            position: "居中".into(),
            ..settings()
        },
    };
    let marks = [first, second];
    let items = [good, bad];
    let initial = export_batch(&items, &marks, output.path(), None, None, || false).unwrap();
    assert_eq!(initial.len(), 4);
    assert_eq!(initial.iter().filter(|row| row.result.is_ok()).count(), 2);
    assert_ne!(initial[0].output_group, initial[1].output_group);
    let retry = HashSet::from([Pair {
        source: items[1].entry.path.clone(),
        watermark_id: "b".into(),
    }]);
    fs::copy(&items[0].entry.path, &items[1].entry.path).unwrap();
    let mut marks = marks;
    marks[0].settings.image_path = output.path().join("不可用水印.png");
    let rows = export_batch(&items, &marks, output.path(), None, Some(&retry), || false).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].pair, initial[3].pair);
    assert!(
        rows[0]
            .result
            .as_ref()
            .unwrap()
            .path
            .ends_with("细节/缺图_水印.png")
    );
}

#[test]
fn exif_is_applied_once_and_other_metadata_survives_export() {
    let temp = test_dir();
    let entry = source("方向6.JPG", "");
    let original = open_source(&entry.path, None).unwrap();
    for format in ["无损 PNG（原尺寸）", "统一为 JPG"] {
        let settings = Settings {
            output_format: format.into(),
            ..settings()
        };
        let base = prepare_watermark(&settings, None).unwrap();
        let result = export_one(&entry, temp.path(), &base, &settings).unwrap();
        let saved = open_source(&result.path, None).unwrap();
        assert_eq!(saved.pixels.dimensions(), (91, 146));
        assert_eq!(saved.metadata.icc_profile, original.metadata.icc_profile);
        let exif = exif::Reader::new()
            .read_raw(saved.metadata.exif.unwrap())
            .unwrap();
        assert!(
            exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)
                .is_none()
        );
        assert!(exif.get_field(exif::Tag::Make, exif::In::PRIMARY).is_some());
        let (x, y) = saved.metadata.dpi.unwrap();
        assert!((x - 144.0).abs() <= 0.03 && (y - 120.0).abs() <= 0.03);
    }
}
