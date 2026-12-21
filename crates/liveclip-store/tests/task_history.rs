use liveclip_store::*;
use serde_json::{Value, json};

fn revision(id: &str, expected_revision: u64) -> RevisionRequest {
    RevisionRequest {
        request_id: id.into(),
        expected_revision,
    }
}

fn job(id: &str, kind: TaskKind, input: Value) -> TaskSubmission {
    TaskSubmission {
        request_id: id.into(),
        kind,
        input,
        input_version: 1,
        max_attempts: 1,
    }
}

fn import(store: &LiveclipStore, names: &[&str]) -> TaskFence {
    let mut refs = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let reference = format!("{MEDIA_REFERENCE_PREFIX}{i:032x}");
        store
            .register_media_reference(&RegisteredMediaReference {
                reference: reference.clone(),
                purpose: MediaReferencePurpose::LocalImport,
                object_key: format!("{i:064x}"),
                sha256: format!("{i:064x}"),
                file_bytes: 42,
                display_name: (*name).into(),
                expires_at_ms: 1000,
                consumed_task_id: None,
            })
            .unwrap();
        refs.push(reference);
    }
    store
        .submit_local_media_import(
            &job("import", TaskKind::Import, json!({"media_refs":refs})),
            1,
        )
        .unwrap();
    store
        .claim("fixture", 2, 100)
        .unwrap()
        .unwrap()
        .lease
        .identity
}

#[test]
fn later_import_requires_every_original_content_hash_even_with_identical_names() {
    let root = tempfile::tempdir().unwrap();
    let store = LiveclipStore::open(root.path()).unwrap();
    let owner = import(&store, &["早场.mp4", "晚场.mp4"]);
    store
        .finish(
            &owner,
            WorkCompletion::Failed,
            Some(&TaskError {
                code: ErrorCode::VerificationFailed,
                message: "invalid".into(),
                retryable: false,
                retry_at_ms: None,
            }),
            3,
        )
        .unwrap();
    for (index, digest) in [7, 0, 1].into_iter().enumerate() {
        let n = 10 + index as i64 * 5;
        let reference = format!("{MEDIA_REFERENCE_PREFIX}{n:032x}");
        store
            .register_media_reference(&RegisteredMediaReference {
                reference: reference.clone(),
                purpose: MediaReferencePurpose::LocalImport,
                object_key: format!("{n:064x}"),
                sha256: format!("{digest:064x}"),
                file_bytes: 42,
                display_name: if digest == 7 {
                    "早场.mp4"
                } else {
                    "改名.mp4"
                }
                .into(),
                expires_at_ms: 1000,
                consumed_task_id: None,
            })
            .unwrap();
        store
            .submit_local_media_import(
                &job(
                    &format!("import-{n}"),
                    TaskKind::Import,
                    json!({"media_refs":[reference]}),
                ),
                n,
            )
            .unwrap();
        let id = store
            .claim("test", n + 1, 100)
            .unwrap()
            .unwrap()
            .lease
            .identity;
        let item = store.next_local_media_import(&id, n + 2).unwrap().unwrap();
        store
            .prepare_local_media_import(
                &id,
                &item.media_id,
                &LocalMediaEvidence {
                    format: LocalMediaFormat::Mp4,
                    duration_ms: 5000,
                    streams: json!([]),
                    origin: None,
                },
                n + 2,
            )
            .unwrap();
        store
            .publish_local_media_import(&id, &item.media_id, &item.reference.object_key, n + 3)
            .unwrap();
        let rows = store.task_history_rows().unwrap();
        let old = rows
            .iter()
            .find(|r| r.task.task_id == owner.task_id)
            .unwrap();
        assert_eq!(old.task.state, TaskState::Failed);
        assert_eq!(old.completed_later, digest == 1);
        assert!(
            rows.iter()
                .filter(|r| r.task.state == TaskState::Succeeded)
                .all(|r| !r.completed_later)
        );
    }
}

#[test]
fn interrupted_batch_can_only_resume_an_exact_task() {
    let root = tempfile::tempdir().unwrap();
    let store = LiveclipStore::open(root.path()).unwrap();
    let mut req = job(
        "quick-speech-a",
        TaskKind::Transcribe,
        json!({"media_id":"one"}),
    );
    let id = store.submit(&req, 1).unwrap().task_id;
    assert!(store.matches_submission(&id, &req).unwrap());
    assert!(!store.matches_submission("missing", &req).unwrap());
    req.input = json!({"media_id":"two"});
    assert!(!store.matches_submission(&id, &req).unwrap());
    req.input = json!({"media_id":"one"});
    req.request_id = "quick-speech-b".into();
    assert!(!store.matches_submission(&id, &req).unwrap());
}

#[test]
fn task_history_links_retry_and_cancel_receipts_to_the_import_in_ordinal_order() {
    let root = tempfile::tempdir().unwrap();
    let store = LiveclipStore::open(root.path()).unwrap();
    let names = ["晚场.mp4", "早场.mp4", "早场.mp4"];
    let owner = import(&store, &names);
    let pending = store.local_media_import_history().unwrap();
    assert!(
        pending
            .iter()
            .all(|i| i.media_id.is_none() && !i.reserved_media_id.is_empty())
    );
    assert_ne!(pending[1].reserved_media_id, pending[2].reserved_media_id);
    let failed = store
        .finish(
            &owner,
            WorkCompletion::Failed,
            Some(&TaskError {
                code: ErrorCode::VerificationFailed,
                message: "liveclip_local_import_decode_error".into(),
                retryable: false,
                retry_at_ms: None,
            }),
            3,
        )
        .unwrap();
    let first = store.task_history_rows().unwrap();
    assert_eq!(
        first[0].task.error.as_ref().unwrap().message,
        "liveclip_local_import_decode_error"
    );
    let retried = store
        .retry_task(&revision("retry", failed.revision), &owner.task_id, 4)
        .unwrap();
    store
        .cancel_checked(&revision("cancel", retried.revision), &owner.task_id, 5)
        .unwrap();
    let rows = store.task_history_rows().unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| (r.title.as_str(), r.operation))
            .collect::<Vec<_>>(),
        [
            ("取消导入录像", true),
            ("重试导入录像", true),
            ("导入录像", false)
        ]
    );
    assert!(
        rows.iter()
            .all(|r| r.names == names && r.task.checkpoint.is_none())
    );
    assert_eq!(rows[2].task.state, TaskState::Cancelled);
    let public = serde_json::to_string(&rows).unwrap();
    assert!(
        !public.contains(MEDIA_REFERENCE_PREFIX) && !public.contains(&pending[0].reserved_media_id)
    );
}

#[test]
fn task_history_returns_the_whole_timeline_and_projects_only_numeric_speech_progress() {
    let root = tempfile::tempdir().unwrap();
    let store = LiveclipStore::open(root.path()).unwrap();
    store
        .submit(
            &job("asr", TaskKind::Transcribe, json!({"media_id":"PRIVATE"})),
            1,
        )
        .unwrap();
    let owner = store
        .claim("worker", 2, 100)
        .unwrap()
        .unwrap()
        .lease
        .identity;
    store.checkpoint(&owner, &Checkpoint { version:1, position:json!({
        "completed_windows":3,"total_windows":8,"transcript_id":"PRIVATE","input":"PRIVATE"
    })}, false, 3).unwrap();
    store
        .finish(
            &owner,
            WorkCompletion::Failed,
            Some(&TaskError {
                code: ErrorCode::InvalidInput,
                message: "C:/PRIVATE/source.mp4".into(),
                retryable: false,
                retry_at_ms: None,
            }),
            4,
        )
        .unwrap();
    for i in 5..60 {
        store
            .submit(
                &job(
                    &format!("job-{i}"),
                    TaskKind::Rules,
                    json!({"media_id":"PRIVATE"}),
                ),
                i,
            )
            .unwrap();
    }
    let rows = store.task_history_rows().unwrap();
    assert_eq!(rows.len(), 56);
    assert!(
        rows.windows(2)
            .all(|r| r[0].created_at_ms > r[1].created_at_ms)
    );
    let last = rows.last().unwrap();
    assert_eq!(last.title, "转写字幕");
    assert!(last.names.is_empty());
    assert_eq!(
        last.task.checkpoint.as_ref().unwrap().position,
        json!({"completed_windows":3,"total_windows":8})
    );
    assert!(!serde_json::to_string(&rows).unwrap().contains("PRIVATE"));
    assert_eq!(
        store.task(&owner.task_id).unwrap().error.unwrap().message,
        "C:/PRIVATE/source.mp4"
    );
}

#[test]
fn task_history_uses_room_names_and_hides_room_secrets_and_paths() {
    let root = tempfile::tempdir().unwrap();
    let store = LiveclipStore::open(root.path()).unwrap();
    let room = store
        .mutate_room(
            &revision("room", 0),
            &MonitorChange::Create(RoomSettings {
                provider: "fixture".into(),
                room_key: "PRIVATE".into(),
                display_name: "男装直播间".into(),
                source_ref: "PRIVATE".into(),
                media_settings: json!({}),
                route_settings: json!([]),
            }),
            1,
        )
        .unwrap();
    store
        .claim_broadcast(
            &BroadcastRegistration {
                room_id: &room.room_id,
                broadcast_id: "PRIVATE",
                identity_source: "confirmed_session",
                request: &job("record", TaskKind::Recording, json!({})),
            },
            2,
        )
        .unwrap();
    store
        .write_rule_version(
            &revision("pack", 0),
            &RulePackChange::Create {
                display_name: "C:/PRIVATE/settings.json".into(),
                rules: json!({"secret":"PRIVATE"}),
            },
            3,
        )
        .unwrap();
    let rows = store.task_history_rows().unwrap();
    assert_eq!(rows[0].title, "保存规则包");
    assert!(rows[0].names.is_empty());
    assert_eq!(rows[1].title, "录制直播");
    assert_eq!(rows[1].names, ["男装直播间"]);
    assert_eq!(rows[2].names, ["男装直播间"]);
    assert!(!serde_json::to_string(&rows).unwrap().contains("PRIVATE"));
}

#[test]
fn task_history_tracks_renamed_media_and_distinct_export_sources_in_plan_order() {
    let root = tempfile::tempdir().unwrap();
    let store = LiveclipStore::open(root.path()).unwrap();
    let owner = import(&store, &["早场.mp4", "晚场.mp4"]);
    let mut ids = Vec::new();
    for i in 0..2 {
        let item = store
            .next_local_media_import(&owner, 3 + i)
            .unwrap()
            .unwrap();
        store
            .prepare_local_media_import(
                &owner,
                &item.media_id,
                &LocalMediaEvidence {
                    format: LocalMediaFormat::Mp4,
                    duration_ms: 5000,
                    streams: json!([]),
                    origin: None,
                },
                3 + i,
            )
            .unwrap();
        store
            .publish_local_media_import(&owner, &item.media_id, &item.reference.object_key, 3 + i)
            .unwrap();
        ids.push(item.media_id);
    }
    let history = store.local_media_import_history().unwrap();
    assert_eq!(history[0].reserved_media_id, ids[0]);
    assert_eq!(history[0].media_id.as_ref(), Some(&ids[0]));
    store
        .rename_media(&revision("rename", 1), &ids[0], "新品早场", 5)
        .unwrap();
    let project = store
        .create_project(&revision("project", 0), "测试项目", &ids, 6)
        .unwrap();
    let track = store
        .import_srt_track(&revision("subtitle", 0), &ids[0], &json!([]), 7)
        .unwrap();
    let version = store
        .write_rule_version(
            &revision("pack", 0),
            &RulePackChange::Create {
                display_name: "裤装".into(),
                rules: json!({}),
            },
            8,
        )
        .unwrap();
    store
        .submit(
            &job("speech", TaskKind::Transcribe, json!({"media_id":ids[0]})),
            9,
        )
        .unwrap();
    let rules = store
        .submit(
            &job(
                "match",
                TaskKind::Rules,
                json!({
                    "media_id":ids[0],"ai_mode":"supplement","ai_instructions":"PRIVATE"
                }),
            ),
            10,
        )
        .unwrap();
    let span = |i: usize| {
        json!({"media_id":ids[i],"media_sha256":format!("{i:064x}"),
        "source":{"start_ms":10,"end_ms":200}})
    };
    let draft = store
        .create_review(
            Some(&revision("draft", 0)),
            &StoredReviewDraft {
                task_id: rules.task_id.clone(),
                project_id: project.project_id,
                media_id: ids[0].clone(),
                transcript_id: track.transcript_id,
                rule_version_id: version.rule_version_id,
                plan: json!({"segments":[span(1),span(0),span(1)]}),
                operator_id: "fixture".into(),
                evidence_segment_ids: vec![],
            },
            11,
        )
        .unwrap();
    let approved = store
        .revise_review(
            Some(&revision("approve", 1)),
            &StoredReviewUpdate {
                task_id: rules.task_id,
                review_id: draft.review_id,
                expected_revision: 1,
                operator_id: "fixture".into(),
                change: StoredReviewChange::Approve,
                evidence_segment_ids: vec![],
                reason: String::new(),
            },
            12,
        )
        .unwrap();
    store
        .submit_export(
            &revision("export", approved.revision),
            &ExportSubmission {
                review_id: approved.review_id,
                review_revision: approved.revision,
                destination_key: "PRIVATE".into(),
            },
            13,
        )
        .unwrap();
    let rows = store.task_history_rows().unwrap();
    assert_eq!(rows[0].title, "导出视频");
    assert_eq!(rows[0].names, ["晚场.mp4", "新品早场"]);
    for title in [
        "创建审片草稿",
        "更新审片结果",
        "AI 选段",
        "转写字幕",
        "导入字幕",
        "重命名录像",
    ] {
        assert_eq!(
            rows.iter().find(|r| r.title == title).unwrap().names,
            ["新品早场"]
        );
    }
    assert!(!serde_json::to_string(&rows).unwrap().contains("PRIVATE"));
}
