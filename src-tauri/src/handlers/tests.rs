use super::*;
use crate::modules::{Assembly, Host};
use aixkom_contracts::{EventSource, ShutdownCoordinator};
use std::{fs, time::Duration};

const DISABLED_NAME: &str = "test-registered-disabled";

#[test]
fn r19b_production_source_is_read_only_in_isolated_process() {
    use aixkom_upgrade_import::Upgrade;
    if std::env::var_os("R19B_SOURCE_CHILD").is_none() {
        use std::os::windows::process::CommandExt;
        let temp = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "handlers::tests::r19b_production_source_is_read_only_in_isolated_process",
                "--nocapture",
            ])
            .env("R19B_SOURCE_CHILD", temp.path())
            .env("LOCALAPPDATA", temp.path())
            .creation_flags(0x08000000 | 0x4000)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        return;
    }
    let temp = std::path::PathBuf::from(std::env::var_os("R19B_SOURCE_CHILD").unwrap());
    let source = temp.join("AIXKOM电商工具箱");
    fs::create_dir_all(source.join("watermarks")).unwrap();
    let image = source.join("watermarks/mark.png");
    image::RgbaImage::from_pixel(2, 2, image::Rgba([50, 60, 70, 255]))
        .save(&image)
        .unwrap();
    use sha2::{Digest, Sha256};
    fs::write(source.join("preferences.json"), br#"{"theme":"dark"}"#).unwrap();
    fs::write(source.join("watermarks.json"), json!([{"id":"mark","name":"Synthetic","file":"mark.png","sha256":format!("{:x}",Sha256::digest(fs::read(&image).unwrap()))}]).to_string()).unwrap();
    let snapshot = || {
        let mut paths = vec![];
        for entry in fs::read_dir(&source).unwrap() {
            let p = entry.unwrap().path();
            if p.is_dir() {
                paths.extend(fs::read_dir(p).unwrap().map(|e| e.unwrap().path()));
            } else {
                paths.push(p);
            }
        }
        paths.sort();
        paths
            .into_iter()
            .map(|p| {
                (
                    p.clone(),
                    fs::read(&p).unwrap(),
                    fs::metadata(p).unwrap().modified().unwrap(),
                )
            })
            .collect::<Vec<_>>()
    };
    let before = snapshot();
    let rust = temp.join("rust");
    assert!(aixkom_store::checked_root(&source).is_err());
    assert!(
        DataRootGuard::new(&temp, &temp)
            .unwrap()
            .resolve(Some(&source))
            .is_err()
    );
    assert!(Upgrade::read_source(&source, &rust).is_ok());
    let upgrade = Upgrade::new(&rust).unwrap();
    assert_eq!(upgrade.detect(Some(&source)).unwrap().phase, "detected");
    assert_eq!(upgrade.prepare().unwrap().phase, "pending");
    let records = upgrade.documents("watermarks.json").unwrap();
    assert_eq!(records.len(), 1);
    assert!(upgrade.media_path(&records[0]).unwrap().is_file());
    assert_eq!(snapshot(), before);
    assert!(aixkom_store::checked_root(&source).is_err());
}

fn assembly_with_disabled_fixture() -> Assembly {
    let mut assembly = Assembly::production().unwrap();
    assembly.methods.push(MethodSpec {
        name: DISABLED_NAME.into(),
        params: Vec::new(),
        required_args: 0,
        domain: "test".into(),
        status: MigrationStatus::NotMigrated,
        owner_task: "test".into(),
        blocked_on: Vec::new(),
    });
    assembly
}

fn noop(_: &Context<'_>, _: &[Value]) -> BridgeReply {
    BridgeReply::success(Value::Null)
}

#[test]
fn validates_unknown_duplicate_and_missing_registrations() {
    let assembly = assembly_with_disabled_fixture();
    const UNKNOWN: Domain = &[("not-listed", noop)];
    const DISABLED: Domain = &[(DISABLED_NAME, noop)];
    for domains in [
        vec![UNKNOWN],
        vec![DISABLED],
        vec![desktop::METHODS],
        vec![assets::METHODS],
        vec![desktop::METHODS, assets::METHODS, desktop::METHODS],
    ] {
        assert!(Registry::validated_handlers(&assembly.methods, &domains).is_err());
    }
    assert!(Registry::validated_handlers(&assembly.methods, &assembly.domains).is_ok());
}

#[test]
fn dispatch_preserves_bootstrap_and_distinguishes_disabled_from_unknown() {
    let assembly = assembly_with_disabled_fixture();
    let root = tempfile::tempdir().unwrap();
    let guard = DataRootGuard::new(root.path(), root.path()).unwrap();
    let data = guard.resolve(Some(&root.path().join("test-data"))).unwrap();
    let registry = Registry::new(&assembly, &data, Host::Isolated).unwrap();
    let methods = assembly.methods;
    let state = ShellState {
        registry,
        assets: AssetContext::new(data.join("r5-assets"), guard).unwrap(),
        info: crate::AppInfo::from_methods(data, &methods),
        methods,
        events: TaskEvents::default(),
        shutdown: Mutex::new(ShutdownCoordinator::new(Duration::from_secs(10))),
    };
    let context = Context {
        state: &state,
        window: None,
    };
    let call = |method: &str, args| {
        serde_json::to_value(state.registry.dispatch(
            &context,
            &BridgeRequest {
                method: method.into(),
                args,
                request_id: "test".into(),
            },
        ))
        .unwrap()
    };
    assert_eq!(call("unknown-method", vec![])["code"], "invalid_args");
    assert_eq!(call(DISABLED_NAME, vec![])["code"], "not_migrated");
    assert_eq!(call("bootstrap", vec![Value::Null])["code"], "invalid_args");
    let bootstrap = call("bootstrap", vec![]);
    assert_eq!(bootstrap["data"]["items"], json!([]));
    assert_eq!(bootstrap["data"]["output"], "");
    assert_eq!(bootstrap["data"]["bridge_features"]["bootstrap"], true);
    assert_eq!(bootstrap["data"]["bridge_features"]["import_paths"], true);
    assert_eq!(bootstrap["data"]["bridge_features"][DISABLED_NAME], false);
    assert_eq!(
        bootstrap["data"]["rules"].as_array().map(Vec::len),
        Some(22)
    );
    fs::create_dir_all(&state.info.data_root).unwrap();
    fs::write(
        state.info.data_root.join("platform_rules.json"),
        "{ not json",
    )
    .unwrap();
    let degraded = call("bootstrap", vec![]);
    assert_eq!(degraded["data"]["rules"], json!([]));
    assert_eq!(degraded["data"]["items"], json!([]));
    let r5: Vec<_> = state
        .methods
        .iter()
        .filter(|method| method.owner_task == "R5")
        .collect();
    assert_eq!(r5.len(), 8);
    assert!(
        r5.iter()
            .all(|method| method.status == MigrationStatus::Migrated)
    );
    assert!(state.info.migrated_method_count >= 8);
    assert_eq!(
        state.info.transitional_method_count,
        state
            .methods
            .iter()
            .filter(|method| method.status == MigrationStatus::Transitional)
            .count()
    );
    assert_eq!(
        call("import_paths", vec![json!([])])["data"]["items"],
        json!([])
    );
    let snapshot = state.events.snapshot(Some(0)).unwrap();
    assert_eq!(snapshot.cursor, 2);
    assert_eq!(snapshot.events[0].kind, "started");
    assert_eq!(snapshot.events[1].kind, "completed");
    assert_eq!(snapshot.events[0].job_id, snapshot.events[1].job_id);
    assert_eq!(state.events.snapshot(Some(1)).unwrap().events.len(), 1);
    assert!(state.events.snapshot(Some(3)).is_err());

    let external = root.path().join("external.png");
    fs::write(&external, b"synthetic invalid image").unwrap();
    assert_eq!(
        call("import_paths", vec![json!([external])])["code"],
        "invalid_args"
    );
    state.assets.grant_drop(&[external.to_str().unwrap()]);
    assert_eq!(
        call("import_paths", vec![json!([external])])["data"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        call("import_paths", vec![json!([external])])["code"],
        "invalid_args"
    );

    // Only touch a synthetic production-name directory when creating the fixture.
    let forbidden = root.path().join("AIXKOM电商工具箱");
    fs::create_dir(&forbidden).unwrap();
    assert_eq!(
        call("import_paths", vec![json!([forbidden])])["code"],
        "invalid_args"
    );
}

pub(super) fn isolated_state(root: &Path) -> ShellState {
    let assembly = Assembly::production().unwrap();
    let guard = DataRootGuard::new(root, root).unwrap();
    let data = guard.resolve(Some(&root.join("test-data"))).unwrap();
    fs::create_dir_all(&data).unwrap();
    let registry = Registry::new(&assembly, &data, Host::Isolated).unwrap();
    let methods = assembly.methods;
    ShellState {
        registry,
        assets: AssetContext::new(data.join("r5-assets"), guard).unwrap(),
        info: crate::AppInfo::from_methods(data, &methods),
        methods,
        events: TaskEvents::default(),
        shutdown: Mutex::new(ShutdownCoordinator::new(Duration::from_secs(10))),
    }
}

pub(super) fn synthetic_asset(path: &Path, id: &str) -> aixkom_assets::Asset {
    serde_json::from_value(json!({
        "id":id,"path":path,"name":"sample.png","relative_dir":"",
        "sku":"Fixture","category":"","width":1,"height":1,"size_kb":1.0,
        "import_root":"","import_folder":"","import_folder_group":""
    }))
    .unwrap()
}

#[test]
fn short_compression_update_is_rejected_before_indexing_arguments() {
    let root = tempfile::tempdir().unwrap();
    let state = isolated_state(root.path());
    let context = Context {
        state: &state,
        window: None,
    };
    let result = state.registry.dispatch(
        &context,
        &BridgeRequest {
            method: "update_rule".into(),
            args: vec![json!("douyin|Main|square")],
            request_id: "short".into(),
        },
    );
    assert_eq!(
        serde_json::to_value(result).unwrap()["code"],
        "invalid_args"
    );
    assert!(
        !state
            .info
            .data_root
            .join("platform_rules.backup.json")
            .exists()
    );
}

pub(super) fn write_test_png(path: &Path) {
    // Synthetic 1×1 RGB PNG with a single solid pixel.
    fs::write(
        path,
        [
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
            8, 2, 0, 0, 0, 144, 119, 83, 222, 0, 0, 0, 15, 73, 68, 65, 84, 120, 1, 1, 4, 0, 251,
            255, 0, 200, 20, 40, 2, 172, 1, 5, 144, 89, 7, 207, 0, 0, 0, 0, 73, 69, 78, 68, 174,
            66, 96, 130,
        ],
    )
    .unwrap();
}
