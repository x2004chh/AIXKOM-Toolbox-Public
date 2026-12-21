use aixkom_legacy_import::{ImportOptions, import, relocate};
use aixkom_store::{LegacyRecord, Store};
use rusqlite::Connection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn hashes(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (
                entry.file_name().into_string().unwrap(),
                Sha256::digest(fs::read(entry.path()).unwrap()).to_vec(),
            )
        })
        .collect()
}

#[test]
fn python_wal_archive_settings_and_interrupted_job_match_legacy_readback() {
    let Some(python) = std::env::var_os("RUST_ANYTHING_PYTHON") else {
        eprintln!("Python parity requires RUST_ANYTHING_PYTHON");
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let tool = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migration/r08/make_fixture.py");
    let root = temp.path();
    let status = Command::new(python)
        .arg(tool)
        .arg(root)
        .env("LOCALAPPDATA", root.join("local"))
        .env("APPDATA", root.join("roaming"))
        .env("AIXKOM_RUST_DATA_ROOT", root.join("legacy-copy"))
        .env("PYTHONUTF8", "1")
        .env("PYTHONPYCACHEPREFIX", root.join("cache"))
        .status()
        .unwrap();
    assert!(status.success());
    let old = root.join("legacy-copy");
    let store = Store::open(&root.join("new")).unwrap();
    let before = hashes(&old);
    let templates = ["template.json", "future.json"].map(PathBuf::from);
    let canonical = aixkom_store::checked_root(&old).unwrap();
    let pathname = |file| canonical.join(file).to_string_lossy().into_owned();
    let expected: Value =
        serde_json::from_slice(&fs::read(root.join("expected.json")).unwrap()).unwrap();

    // Seed a committed checkpoint exactly as an interrupted previous run would.
    store
        .record_legacy(&[LegacyRecord {
            source_path: pathname("preferences.json"),
            source_table: "preferences.json".into(),
            source_key: "document".into(),
            source_version: "python-1.11.0".into(),
            migration_batch: "prior-checkpoint".into(),
            payload: expected["preferences"].clone(),
        }])
        .unwrap();

    let first = import(
        &store,
        ImportOptions {
            source_copy: &old,
            migration_batch: "fixture-1",
            templates: &templates,
        },
    )
    .unwrap();
    let expected_imports = 10;
    assert_eq!(first.imported.values().sum::<usize>(), expected_imports);
    assert_eq!(first.duplicates["preferences.json"], 1);
    assert_eq!(first.skipped["credential_entries"], 1);
    assert_eq!(first.skipped["credential_tables"], 1);
    assert_eq!(first.skipped["credential_fields"], 2);
    assert_eq!(first.skipped["liveclip_entries"], 1);
    assert_eq!(first.skipped["unknown_versions"], 1);
    assert!(first.skipped["unknown_fields"] >= 2);
    assert!(first.source_unchanged);
    assert!(
        first
            .paths_needing_relocation
            .contains(r"Z:\r08-fixture\old.jpg")
    );
    let report = serde_json::to_string(&first).unwrap();
    for marker in [
        "synthetic-secret-marker",
        "grant_state",
        "access_token",
        "千川本机授权",
        "discard-marker",
    ] {
        assert!(!report.contains(marker));
    }

    let second = import(
        &store,
        ImportOptions {
            source_copy: &old,
            migration_batch: "fixture-2",
            templates: &templates,
        },
    )
    .unwrap();
    assert!(second.imported.is_empty());
    assert_eq!(
        second.duplicates.values().sum::<usize>(),
        expected_imports + 1
    );
    assert_eq!(before, hashes(&old));

    store
        .read_snapshot(|view| {
            let read = |file, table| -> LegacyRecord {
                let rows = view.legacy_records(&pathname(file), table).unwrap();
                assert_eq!(rows.len(), 1);
                rows.into_iter().next().unwrap()
            };
            let preference = read("preferences.json", "preferences.json");
            assert_eq!(preference.migration_batch, "prior-checkpoint");
            assert_eq!(preference.payload, expected["preferences"]);
            let item = read("qianchuan.sqlite3", "qc_workbench_batch_items");
            assert!(item.source_version.ends_with("product-key"));
            assert_eq!(item.source_key, r#"["fixture-batch","90000001"]"#);
            assert_eq!(item.payload, expected["item"]);
            assert_eq!(
                read("qianchuan.sqlite3", "qc_batch_archive").payload["value"],
                expected["archive"]
            );
            assert_eq!(
                read("session.json", "session.json").payload["session"],
                expected["session"]
            );
            assert_eq!(
                read("last_job.json", "last_job.json").payload,
                expected["last_job"]
            );
            assert!(view.job("disk-job")?.is_none());
            let roster = read("qianchuan.sqlite3", "qc_roster_observations");
            assert_eq!(roster.payload["data"]["roster_complete"], json!(true));
            Ok(())
        })
        .unwrap();
    let replacement = root.join("relocated.jpg");
    fs::write(&replacement, b"synthetic").unwrap();
    relocate(&store, r"Z:\r08-fixture\old.jpg", &replacement).unwrap();
    assert_eq!(
        store
            .read_snapshot(|view| view.relocation(r"Z:\r08-fixture\old.jpg"))
            .unwrap(),
        Some(replacement)
    );
}

#[test]
fn unknown_database_version_and_sensitive_columns_never_load_values() {
    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("copy");
    fs::create_dir(&old).unwrap();
    let db = Connection::open(old.join("qianchuan.sqlite3")).unwrap();
    db.execute_batch("PRAGMA user_version=99;
        CREATE TABLE qc_workbench_batches (batch TEXT PRIMARY KEY, account TEXT, config TEXT, created REAL, started INTEGER);
        INSERT INTO qc_workbench_batches VALUES('fixture','fixture','{}',1,0);
        CREATE TABLE access_tokens (value TEXT);
        INSERT INTO access_tokens VALUES('synth-secret');").unwrap();
    drop(db);
    let store = Store::open(&temp.path().join("store")).unwrap();
    let report = import(
        &store,
        ImportOptions {
            source_copy: &old,
            migration_batch: "first",
            templates: &[],
        },
    )
    .unwrap();
    assert!(report.imported.is_empty());
    assert_eq!(report.skipped["credential_tables"], 1);
    assert_eq!(report.skipped["unknown_versions"], 1);
}

#[cfg(windows)]
#[test]
fn rejects_production_spelling_children_junction_and_hardlinks() {
    use std::os::windows::process::CommandExt;
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("new")).unwrap();
    let import_path = |path: &Path| {
        import(
            &store,
            ImportOptions {
                source_copy: path,
                migration_batch: "blocked",
                templates: &[],
            },
        )
    };
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
    let formal = local.join("AIXKOM电商工具箱");
    for path in [
        formal.clone(),
        formal.join("nested"),
        local.join("elsewhere/../aixkom电商工具箱"),
        PathBuf::from(format!(r"\\?\{}", formal.display())),
        local.join("AIXKOM电商工具箱."),
        local.join("AIXKOM电商工具箱:stream"),
    ] {
        assert!(import_path(&path).is_err());
        assert!(Store::open(&path).is_err());
    }
    let old = temp.path().join("test-copy");
    fs::create_dir(&old).unwrap();
    let cmd = format!(
        r#"mklink /J "{}" "{}""#,
        temp.path().join("alias").display(),
        old.display()
    );
    assert!(
        Command::new("cmd")
            .raw_arg(format!("/d /c {cmd}"))
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(import_path(&temp.path().join("alias")).is_err());

    let outside = temp.path().join("external.json");
    fs::write(&outside, b"{}").unwrap();
    fs::hard_link(&outside, old.join("preferences.json")).unwrap();
    assert!(import_path(&old).is_err());
}
