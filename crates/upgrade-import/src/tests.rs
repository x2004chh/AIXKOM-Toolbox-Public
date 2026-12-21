use super::*;

#[test]
fn styles_require_confirmation_and_keep_newer_observations_with_explicit_correction() {
    let (_dir, u, _) = fixture();
    seed(&u);
    let source = u
        .state()
        .unwrap()
        .input
        .unwrap()
        .join("qianchuan.sqlite3")
        .to_string_lossy()
        .into_owned();
    for (id, clock) in [("900001", 99), ("900002", 100), ("900003", 101)] {
        u.store
            .batch_transaction(|tx| {
                tx.observe_style(Some(id), "current", "", 100)?;
                tx.correct_style(Some(id), "current correction")?;
                Ok(())
            })
            .unwrap();
        u.store.record_legacy(&[LegacyRecord{source_path:source.clone(),source_table:"qc_product_styles".into(),source_key:json!([id]).to_string(),source_version:"python-1.11.0/sqlite-0".into(),migration_batch:"upgrade".into(),payload:json!({"product":id,"code":"legacy","issue":"","checked_at":clock,"correction":"legacy correction"})}]).unwrap();
    }
    let rows = u.list("qianchuan").unwrap();
    let selected: Vec<_> = rows
        .iter()
        .filter(|i| i.table == "qc_product_styles")
        .map(|i| {
            assert!(i.conflict && !i.selected);
            i.id.clone()
        })
        .collect();
    u.apply("qianchuan", &selected, &rows).unwrap();
    u.store
        .read_snapshot(|r| {
            for (id, code, clock) in [
                ("900001", "current", 100),
                ("900002", "legacy", 100),
                ("900003", "legacy", 101),
            ] {
                let p = r
                    .batch_row(BatchTable::ProductStyle, &[json!(id)])?
                    .unwrap();
                assert_eq!(p["code"], code);
                assert_eq!(p["checked_at"], clock);
                assert_eq!(p["correction"], "legacy correction");
            }
            Ok(())
        })
        .unwrap();
}

#[test]
fn multiple_sources_default_unchecked_and_reject_multiple_candidates() {
    let (_dir, u, _) = fixture();
    seed(&u);
    let mut state = u.state().unwrap();
    let first = state.input.clone().unwrap();
    let second = u.base.join("sources/second/input");
    state.inputs = vec![first.clone(), second.clone()];
    u.save(&state).unwrap();
    let mut record = u
        .store
        .read_snapshot(|r| {
            r.legacy_records(
                &first.join("qianchuan.sqlite3").to_string_lossy(),
                "qc_preferences",
            )
        })
        .unwrap()
        .remove(0);
    record.source_path = second
        .join("qianchuan.sqlite3")
        .to_string_lossy()
        .into_owned();
    record.payload["value"] = json!("second");
    u.store.record_legacy(&[record]).unwrap();
    let rows = u.list("qianchuan").unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|i| i.conflict && !i.selected));
    assert!(
        u.apply(
            "qianchuan",
            &rows.iter().map(|i| i.id.clone()).collect::<Vec<_>>(),
            &rows
        )
        .is_err()
    );
    assert!(u.state().unwrap().applied.is_empty());
}

#[cfg(windows)]
#[test]
fn running_legacy_only_prompts_and_does_not_copy() {
    use windows_sys::Win32::{Foundation::CloseHandle, System::Threading::CreateMutexW};
    let (_dir, u, source) = fixture();
    let name = mutex_name(&source).unwrap();
    let wide: Vec<_> = name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: the name is derived solely from this test's random temporary root.
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, wide.as_ptr());
        assert!(!handle.is_null());
        assert_eq!(u.prepare().unwrap().phase, "waiting_close");
        assert!(!u.base.join("staging").exists());
        CloseHandle(handle);
    }
}

#[test]
fn copy_hash_mismatch_fails_and_cleans_then_retries() {
    let (_dir, u, source) = fixture();
    fs::write(source.join("preferences.json"), br#"{"theme":"dark"}"#).unwrap();
    let failed = u.prepare_with(
        |stage| {
            fs::write(stage.join("preferences.json"), b"changed")?;
            Ok(())
        },
        |_, _| panic!("must not import a corrupt copy"),
    );
    assert!(failed.is_err());
    assert!(!u.base.join("staging").exists());
    assert_eq!(u.prepare().unwrap().phase, "pending");
}

#[test]
fn import_checkpoint_failure_retries_without_duplicate_history() {
    let (_dir, u, source) = fixture();
    fs::write(source.join("preferences.json"), br#"{"theme":"dark"}"#).unwrap();
    assert!(
        u.prepare_with(
            |_| Ok(()),
            |store, input| {
                aixkom_legacy_import::import(
                    store,
                    aixkom_legacy_import::ImportOptions {
                        source_copy: input,
                        migration_batch: "upgrade",
                        templates: &[],
                    },
                )
                .unwrap();
                Err(Error::Invalid("synthetic crash after checkpoint"))
            }
        )
        .is_err()
    );
    assert!(!u.base.join("staging").exists());
    u.prepare().unwrap();
    let input = u.state().unwrap().input.unwrap();
    assert_eq!(
        u.store
            .read_snapshot(|r| r.legacy_records(
                &input.join("preferences.json").to_string_lossy(),
                "preferences.json"
            ))
            .unwrap()
            .len(),
        1
    );
}
fn fixture() -> (tempfile::TempDir, Upgrade, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("legacy");
    fs::create_dir(&source).unwrap();
    let upgrade = Upgrade::new(&dir.path().join("rust")).unwrap();
    upgrade.detect(Some(&source)).unwrap();
    (dir, upgrade, source)
}
fn seed(upgrade: &Upgrade) {
    let mut s = upgrade.state().unwrap();
    s.input = Some(upgrade.base.join("sources/test/input"));
    s.phase = "pending".into();
    upgrade.save(&s).unwrap();
    upgrade
        .store
        .record_legacy(&[LegacyRecord {
            source_path: s
                .input
                .unwrap()
                .join("qianchuan.sqlite3")
                .to_string_lossy()
                .into_owned(),
            source_table: "qc_preferences".into(),
            source_key: "[\"\",\"palette\"]".into(),
            source_version: "python-1.11.0/sqlite-0".into(),
            migration_batch: "upgrade".into(),
            payload: json!({"account":"","name":"palette","value":"legacy"}),
        }])
        .unwrap();
}
#[test]
fn decisions_persist_and_reopen() {
    let (_dir, u, _) = fixture();
    u.decision("deferred").unwrap();
    assert_eq!(u.state().unwrap().phase, "deferred");
    u.decision("declined").unwrap();
    assert!(u.detect(None).unwrap().declined);
    u.decision("reopen").unwrap();
    assert!(!u.state().unwrap().declined);
}
#[test]
fn conflict_default_retains_and_selected_overwrites_idempotently() {
    let (_dir, u, _) = fixture();
    seed(&u);
    u.store
        .batch_transaction(|tx| tx.replace_preference(Some(""), Some("palette"), "current"))
        .unwrap();
    let list = u.list("qianchuan").unwrap();
    assert!(list[0].conflict);
    assert!(!list[0].selected);
    u.apply("qianchuan", &[], &list).unwrap();
    assert_eq!(
        u.store
            .read_snapshot(|r| r.preference(Some(""), Some("palette")))
            .unwrap()
            .as_deref(),
        Some("current")
    );
    let ids = vec![list[0].id.clone()];
    u.apply("qianchuan", &ids, &list).unwrap();
    u.apply("qianchuan", &ids, &list).unwrap();
    assert!(u.list("qianchuan").unwrap()[0].applied);
    assert_eq!(
        u.store
            .read_snapshot(|r| r.preference(Some(""), Some("palette")))
            .unwrap()
            .as_deref(),
        Some("legacy")
    );
}
#[test]
fn concurrent_conflict_requires_refresh_and_rolls_back() {
    let (_dir, u, _) = fixture();
    seed(&u);
    let list = u.list("qianchuan").unwrap();
    u.store
        .batch_transaction(|tx| tx.replace_preference(Some(""), Some("palette"), "changed"))
        .unwrap();
    assert!(u.apply("qianchuan", &[list[0].id.clone()], &list).is_err());
    assert!(u.state().unwrap().applied.is_empty());
}
#[test]
fn import_retry_uses_fixed_provenance_and_cleans_raw_staging() {
    let (_dir, u, source) = fixture();
    fs::write(source.join("preferences.json"), br#"{"theme":"dark"}"#).unwrap();
    u.prepare().unwrap();
    let first = u.state().unwrap().input.unwrap();
    assert!(!u.base.join("staging").exists());
    assert!(!first.exists());
    u.prepare().unwrap();
    assert_eq!(u.state().unwrap().input.as_ref(), Some(&first));
    let rows = u
        .store
        .read_snapshot(|r| {
            r.legacy_records(
                &first.join("preferences.json").to_string_lossy(),
                "preferences.json",
            )
        })
        .unwrap();
    assert_eq!(rows.len(), 1);
}
#[test]
fn startup_cleanup_removes_only_private_staging() {
    let (_dir, u, source) = fixture();
    fs::create_dir_all(u.base.join("staging")).unwrap();
    fs::write(u.base.join("staging/raw"), b"synthetic").unwrap();
    u.cleanup().unwrap();
    assert!(source.is_dir());
    assert!(!u.base.join("staging").exists());
}
