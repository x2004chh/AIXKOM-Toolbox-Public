use liveclip_store::*;
use serde_json::json;

fn submit_files(store: &LiveclipStore, ids: &[u32], now: i64) -> String {
    let mut references = Vec::new();
    for id in ids {
        let reference = format!("{MEDIA_REFERENCE_PREFIX}{id:032x}");
        store
            .register_media_reference(&RegisteredMediaReference {
                reference: reference.clone(),
                purpose: MediaReferencePurpose::LocalImport,
                object_key: format!("{id:064x}"),
                sha256: format!("{id:064x}"),
                file_bytes: u64::from(*id) * 10,
                display_name: "同名录像.mp4".into(),
                expires_at_ms: 1000,
                consumed_task_id: None,
            })
            .unwrap();
        references.push(reference);
    }
    store
        .submit_local_media_import(
            &TaskSubmission {
                request_id: format!("import-{now}"),
                kind: TaskKind::Import,
                input_version: 1,
                input: json!({"media_refs": references}),
                max_attempts: 1,
            },
            now,
        )
        .unwrap()
        .task_id
}

#[test]
fn history_keeps_file_identity_across_partial_failure_rename_and_restart() {
    let root = tempfile::tempdir().unwrap();
    let store = LiveclipStore::open(root.path()).unwrap();
    let first = submit_files(&store, &[1, 2, 3], 10);
    let owner = store
        .claim("worker", 11, 100)
        .unwrap()
        .unwrap()
        .lease
        .identity;
    let rows = store.local_media_import_history().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].revision, store.task(&first).unwrap().revision);
    assert!(store.local_snapshot_candidates(20).unwrap().is_empty());
    assert_eq!(rows[0].state, TaskState::Running);
    assert_eq!(rows[1].state, TaskState::Queued);
    assert!(rows.iter().all(|r| r.media_id.is_none()));

    let item = store.next_local_media_import(&owner, 12).unwrap().unwrap();
    assert_eq!(rows[0].reserved_media_id, item.media_id);
    store
        .prepare_local_media_import(
            &owner,
            &item.media_id,
            &LocalMediaEvidence {
                format: LocalMediaFormat::Mp4,
                duration_ms: 4200,
                streams: json!([{"codec_type":"video"}]),
                origin: None,
            },
            13,
        )
        .unwrap();
    store
        .publish_local_media_import(&owner, &item.media_id, &item.reference.object_key, 14)
        .unwrap();
    let error = TaskError {
        code: ErrorCode::VerificationFailed,
        message: "video decode failed".into(),
        retryable: false,
        retry_at_ms: None,
    };
    store
        .finish(&owner, WorkCompletion::Failed, Some(&error), 15)
        .unwrap();
    let revision = store.media_metadata(&item.media_id).unwrap().revision;
    store
        .rename_media(
            &RevisionRequest {
                request_id: "rename".into(),
                expected_revision: revision,
            },
            &item.media_id,
            "早场录像",
            16,
        )
        .unwrap();
    let second = submit_files(&store, &[4], 17);
    drop(store);

    let reopened = LiveclipStore::open(root.path()).unwrap();
    let rows = reopened.local_media_import_history().unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].task_id, second);
    assert_eq!(rows[0].file_bytes, 40);
    assert_eq!(rows[0].display_name, "同名录像.mp4");
    assert_eq!(rows[0].state, TaskState::Queued);
    assert!(rows[1..].iter().all(|r| r.task_id == first));
    assert_eq!(rows[1].media_id.as_ref(), Some(&item.media_id));
    assert_eq!(rows[1].display_name, "早场录像");
    assert_eq!(rows[1].duration_ms, Some(4200));
    assert_eq!(rows[1].state, TaskState::Succeeded);
    assert!(rows[1].error.is_none());
    assert_eq!(rows[2].ordinal, 1);
    assert_eq!(rows[2].file_bytes, 20);
    assert_eq!(rows[2].state, TaskState::Failed);
    assert_eq!(rows[2].error.as_ref(), Some(&error));
    assert!(rows[3].waiting_for_previous);
    assert!(rows[3].error.is_none());
    assert!(rows[2..].iter().all(|r| r.media_id.is_none()));
    let snapshots = reopened.local_snapshot_candidates(20).unwrap();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].consumed_task_id.as_ref(), Some(&first));
    assert_eq!(snapshots[0].file_bytes, 20);
    assert!(reopened.local_snapshot_candidates(40).unwrap().is_empty());
    reopened.cancel(&second, 20).unwrap();
    assert_eq!(reopened.local_snapshot_candidates(40).unwrap().len(), 1);
    assert!(reopened.local_snapshot_candidates(41).unwrap().is_empty());
}
