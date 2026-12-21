use super::{
    LiveclipHost, LiveclipInstance, WallClock,
    legacy::LegacyRootEvidence,
    resources::ResourceManifest,
    scheduler::ClaimedWork,
    speech::tests::{seed, stage_fixture},
    tests::{ports, temp},
};
use crate::liveclip_desktop::{PreviewMediaRead, PreviewMediaResolution};
use liveclip_service::*;
use media_process::{DirectoryGuard, FileGuard};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

fn host(data: &Path) -> Arc<LiveclipInstance> {
    LiveclipHost::new(
        data.into(),
        data.into(),
        ResourceManifest::default(),
        |_, _, _| Ok(ports(Arc::new(WallClock))),
    )
    .enter()
    .unwrap()
}

fn command(id: &str, revision: u64) -> RevisionRequest {
    RevisionRequest {
        request_id: id.into(),
        expected_revision: revision,
    }
}

fn claim(host: &LiveclipInstance, kind: TaskKind) -> ClaimedWork {
    host.scheduler()
        .dispatch_round(&[kind])
        .unwrap()
        .claims
        .pop()
        .unwrap()
        .unwrap()
}

#[test]
fn legacy_offline_preview_revalidates_and_replays_persisted_partial_batch() {
    let data = temp();
    let offline = temp();
    let first_host = host(data.path());
    fs::create_dir(offline.path().join("videos")).unwrap();
    fs::create_dir(offline.path().join("models")).unwrap();
    let video = offline.path().join("videos/封片 例.ts");
    let sensitive = offline.path().join("videos/token-hidden.ts");
    let model = offline.path().join("models/unrecognized.bin");
    for (path, bytes) in [
        (&video, "video"),
        (&sensitive, "PRIVATE-Test-Marker"),
        (&model, "untrusted-model"),
    ] {
        fs::write(path, bytes).unwrap();
    }
    let contents =
        || [&video, &sensitive, &model].map(|file| Sha256::digest(fs::read(file).unwrap()));
    let before = contents();
    let legacy = first_host.legacy();
    let preview = |legacy: &super::legacy::LegacyRuntime, evidence| {
        legacy.preview(
            offline.path().into(),
            DirectoryGuard::open(offline.path()).unwrap(),
            evidence,
        )
    };
    assert_eq!(
        preview(legacy, LegacyRootEvidence::Unproven)
            .err()
            .unwrap()
            .message,
        "liveclip_legacy_root_not_quiescent"
    );
    let evidence = LegacyRootEvidence::UserConfirmedOfflineCopy;
    let ticket = preview(legacy, evidence).unwrap();
    assert!(ticket.partial);
    let encoded = serde_json::to_string(&ticket).unwrap();
    assert!(!encoded.contains("token-hidden"));
    assert!(!encoded.contains("PRIVATE-Test-Marker"));
    assert!(!encoded.contains("untrusted-model"));
    assert!(
        !encoded.contains(
            &offline
                .path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        )
    );
    let (index, record) = ticket
        .report
        .preview
        .records
        .iter()
        .enumerate()
        .find(|(_, row)| row.source_kind == "videos" && row.sanitized_payload.is_object())
        .unwrap();
    let index = index as u32;
    assert!(
        legacy
            .confirm(&command("invalid-index", 0), &ticket.reference, &[u32::MAX])
            .is_err()
    );

    // Replace a leaf with identical bytes between preview and confirmation.
    let replacement = offline.path().join("videos/替换 例.ts");
    fs::rename(&video, &replacement).unwrap();
    fs::write(&video, b"video").unwrap();
    assert_eq!(
        legacy
            .confirm(&command("legacy-confirm", 0), &ticket.reference, &[index])
            .unwrap_err()
            .message,
        "liveclip_legacy_snapshot_changed"
    );
    fs::remove_file(&replacement).unwrap();
    let fresh = preview(legacy, evidence).unwrap();
    let receipt = legacy
        .confirm(&command("legacy-confirm", 0), &fresh.reference, &[index])
        .unwrap();
    let replay = legacy
        .confirm(
            &command("legacy-confirm", 0),
            &fresh.reference,
            &[index, index],
        )
        .unwrap();
    assert_eq!(receipt.task_id, replay.task_id);
    assert!(receipt.created && !replay.created);

    let work = claim(&first_host, TaskKind::Import);
    let progress = legacy.run(work).unwrap();
    assert_eq!(progress.batch.state, "partial");
    assert!(progress.unresolved > 0);
    assert_eq!(contents(), before);
    drop(first_host);
    let reopened = host(data.path());
    assert_eq!(
        reopened
            .service()
            .legacy_import_progress(&receipt.task_id)
            .unwrap(),
        progress
    );
    let mapping = reopened
        .service()
        .legacy_import_mapping(
            &LegacyImportSource {
                workspace_id: &fresh.report.preview.workspace_id,
                source_kind: &record.source_kind,
                source_key: &record.source_key,
                source_version: &record.source_version,
            },
            &record.content_sha256,
        )
        .unwrap()
        .unwrap();
    assert_eq!(mapping.compatibility, "missing_reference");
    assert_eq!(
        mapping.sanitized_payload.unwrap()["verification"],
        "pending"
    );
    let new_ticket = preview(reopened.legacy(), evidence).unwrap();
    let durable_replay = reopened
        .legacy()
        .confirm(
            &command("legacy-confirm", 0),
            &new_ticket.reference,
            &[index],
        )
        .unwrap();
    assert_eq!(durable_replay.task_id, receipt.task_id);
    assert!(!durable_replay.created);
    assert!(
        reopened
            .legacy()
            .confirm(&command("stale-preview", 0), &fresh.reference, &[index])
            .is_err()
    );
    assert_eq!(contents(), before);
}

#[test]
fn legacy_preview_refuses_nested_junction() {
    let data = temp();
    let offline = temp();
    let foreign = temp();
    let root = offline.path().join("videos");
    fs::create_dir(&root).unwrap();
    let link = root.join("跳转 目录");
    let command = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&link)
        .arg(foreign.path())
        .output()
        .unwrap();
    assert!(command.status.success(), "{command:?}");
    let host = host(data.path());
    let result = host.legacy().preview(
        offline.path().into(),
        DirectoryGuard::open(offline.path()).unwrap(),
        LegacyRootEvidence::UserConfirmedOfflineCopy,
    );
    fs::remove_dir(&link).unwrap();
    assert_eq!(
        result.err().unwrap().message,
        "liveclip_legacy_snapshot_unverified"
    );
}

#[test]
fn rule_reports_use_frozen_track_and_rule_version_and_require_approval() {
    let data = temp();
    let host = host(data.path());
    let service = host.service();
    seed(&host, "rules-clip", b"sealed", 12_000, None);
    let original = service
        .import_srt(
            &command("frozen-srt", 0),
            "rules-clip",
            "1\n00:00:01,000 --> 00:00:05,000\n夹克\n",
        )
        .unwrap();
    let newer = service
        .import_srt(
            &command("later-srt", 0),
            "rules-clip",
            "1\n00:00:02,000 --> 00:00:06,000\n长裤\n",
        )
        .unwrap();
    let canonical = |id: &str, name: &str| {
        let pack: liveclip_rules::RulePack =
            serde_json::from_value(json!({"products":[{"id":id,"name":name}]})).unwrap();
        serde_json::to_value(pack.canonical().unwrap()).unwrap()
    };
    let frozen = service
        .write_rule_version(
            &command("rules-frozen", 0),
            &RulePackChange::Create {
                display_name: "fixture".into(),
                rules: canonical("jacket", "夹克"),
            },
        )
        .unwrap();
    service
        .write_rule_version(
            &command("rules-newer", 1),
            &RulePackChange::NewVersion {
                pack_id: frozen.pack_id.clone(),
                rules: canonical("trousers", "长裤"),
            },
        )
        .unwrap();
    let project = service
        .create_project(
            &command("rules-project", 0),
            "fixture",
            &["rules-clip".into()],
        )
        .unwrap();
    let ticket = service.submit(&TaskSubmission {
        request_id: "frozen-match".into(), kind: TaskKind::Rules, input_version: 1, max_attempts: 1,
        input: json!({"media_id":"rules-clip","transcript_id":original.transcript_id,"rule_version_id":frozen.rule_version_id}),
    }).unwrap();
    assert_eq!(host.rules_report(&ticket.task_id).unwrap(), None);
    let work = claim(&host, TaskKind::Rules);
    let report = host.run_rules(work).unwrap();
    assert_eq!(report.transcript_revision_id, original.transcript_id);
    assert_eq!(report.rule_sha256, frozen.sha256);
    let candidate = &report.candidates[0];
    assert_eq!(candidate.product_key, "jacket");
    assert_eq!(candidate.time.start_ms, 1000);
    assert_eq!(
        host.rules_report(&ticket.task_id).unwrap(),
        Some(report.clone())
    );
    let mut draft = ReviewDraft {
        task_id: ticket.task_id,
        project_id: project.project_id,
        media_id: "rules-clip".into(),
        transcript_id: newer.transcript_id,
        rule_version_id: frozen.rule_version_id,
        plan: ReviewPlan {
            version: 1,
            segments: vec![PlanSegment {
                media_id: "rules-clip".into(),
                media_sha256: format!("{:x}", Sha256::digest(b"sealed")),
                source: candidate.time.clone(),
            }],
            settings: json!({}),
        },
        operator_id: "tester".into(),
        evidence_segment_ids: candidate.evidence_segment_ids.clone(),
    };
    assert!(
        host.create_rules_draft(&command("rules-draft", 0), &draft)
            .is_err()
    );
    draft.transcript_id = original.transcript_id;
    let receipt = host
        .create_rules_draft(&command("rules-draft", 0), &draft)
        .unwrap();
    assert!(
        service
            .submit_export(
                &command("unapproved", receipt.revision),
                &ExportSubmission {
                    review_id: receipt.review_id,
                    review_revision: receipt.revision,
                    destination_key: "native-dest".into(),
                }
            )
            .is_err()
    );
    assert!(service.exports().unwrap().is_empty());
}

struct Rebind {
    file: PathBuf,
    project: Mutex<Option<String>>,
}

struct HeldBinding {
    path: PathBuf,
    _guard: FileGuard,
}

impl HeldExportMedia for HeldBinding {
    fn readonly_path(&self) -> &Path {
        &self.path
    }
}

impl MediaReferencePort for Rebind {
    fn resolve_readonly(&self, reference: &str) -> TaskResult<PathBuf> {
        assert_eq!(reference, "native-readonly");
        Ok(self.file.clone())
    }

    fn hold_export_media(
        &self,
        request: &ExportMediaReference<'_>,
    ) -> TaskResult<Option<Box<dyn HeldExportMedia>>> {
        assert_eq!(
            self.project.lock().unwrap().as_deref(),
            Some(request.project_id)
        );
        assert_eq!(request.media_id, "preview-ready");
        assert!(matches!(
            request.locator,
            ExportMediaLocator::ProjectRebind("native-readonly")
        ));
        Ok(Some(Box::new(HeldBinding {
            path: self.file.clone(),
            _guard: FileGuard::open(&self.file).unwrap(),
        })))
    }
}

#[test]
fn preview_resolves_current_rebind_and_published_media_but_never_staging() {
    let data = temp();
    let external = temp();
    let file = external.path().join("只读 重绑.ts");
    let bytes = vec![0x47; 2 * 188];
    fs::write(&file, &bytes).unwrap();
    let rebind = Arc::new(Rebind {
        file: file.clone(),
        project: Mutex::default(),
    });
    let host = LiveclipHost::new(
        data.path().into(),
        data.path().into(),
        ResourceManifest::default(),
        {
            let rebind = rebind.clone();
            move |_, _, _| {
                let mut ports = ports(Arc::new(WallClock));
                ports.media_references = rebind.clone();
                Ok(ports)
            }
        },
    )
    .enter()
    .unwrap();
    seed(&host, "preview-ready", &bytes, 1200, None);
    let service = host.service();
    let project = service
        .create_project(
            &command("preview-project", 0),
            "fixture",
            &["preview-ready".into()],
        )
        .unwrap();
    *rebind.project.lock().unwrap() = Some(project.project_id.clone());
    service
        .rebind_project_media(
            &command("preview-rebind", project.revision),
            &ProjectRebind {
                project_id: project.project_id.clone(),
                media_id: "preview-ready".into(),
                readonly_ref: "native-readonly".into(),
                sha256: format!("{:x}", Sha256::digest(&bytes)),
            },
        )
        .unwrap();
    let PreviewMediaResolution::Ready(rebound) = host
        .preview_reader(Some(&project.project_id))
        .resolve("preview-ready")
        .unwrap()
    else {
        panic!("expected project binding")
    };
    let reference = FileGuard::open(&file).unwrap();
    assert!(rebound.guard.same_file(&reference));
    let PreviewMediaResolution::Ready(recording) =
        host.preview_reader(None).resolve("preview-ready").unwrap()
    else {
        panic!("expected managed capture")
    };
    assert!(!recording.guard.same_file(&reference));

    let (owner, segment) = stage_fixture(&host, "preview-pending", &bytes, 1200);
    let capture = host
        .store
        .recording_work(&owner, WallClock.now_ms())
        .unwrap();
    host.store
        .prepare_intent(
            &owner,
            &Publication::Segment(Box::new(SegmentPublication {
                recording_id: capture.view.recording_id,
                attempt: capture.view.attempt,
                segment: segment.segment,
                staging_relative_path: segment.staged_relative_path,
                destination_relative_path: segment.destination_relative_path,
                metadata: SegmentMetadata {
                    media_id: segment.media.media_id,
                    sha256: segment.media.sha256,
                    file_bytes: segment.media.file_bytes,
                    duration_ms: segment.media.duration_ms,
                    streams: json!([]),
                    first_pts: None,
                    timebase: None,
                    source_start_ms: None,
                    source_time_basis: None,
                },
                dispatch: Vec::new(),
            })),
            WallClock.now_ms(),
        )
        .unwrap();
    assert!(matches!(
        host.preview_reader(None).resolve("preview-pending"),
        Ok(PreviewMediaResolution::PendingSeal)
    ));
    assert!(
        host.preview_reader(None)
            .resolve("unknown-preview")
            .is_err()
    );

    drop(rebound);
    drop(reference);
    fs::write(&file, vec![0x47; 3 * 188]).unwrap();
    assert!(
        host.preview_reader(Some(&project.project_id))
            .resolve("preview-ready")
            .is_err()
    );
}

#[test]
fn ai_task_pins_the_model_and_only_returns_confirmed_transcript_ranges() {
    let data = temp();
    let host = host(data.path());
    let service = host.service();
    seed(&host, "ai-media", b"sealed", 32_000, None);
    let original = service.import_srt(
        &command("ai-srt", 0), "ai-media",
        "1\n00:00:00,000 --> 00:00:11,000\n西装面料\n\n2\n00:00:12,000 --> 00:00:15,000\n点关注测试\n\n3\n00:00:17,000 --> 00:00:30,000\n测试 138 0000 0000\n",
    ).unwrap();
    let pack: liveclip_rules::RulePack =
        serde_json::from_value(json!({"products":[{"id":"suit","name":"西装"}]})).unwrap();
    let rules = service
        .write_rule_version(
            &command("ai-pack", 0),
            &RulePackChange::Create {
                display_name: "fixture".into(),
                rules: serde_json::to_value(pack.canonical().unwrap()).unwrap(),
            },
        )
        .unwrap();
    let (url, received) = crate::liveclip_ai::tests::local_response(
        200,
        "",
        json!({
            "choices":[{"message":{"content":r#"{"clips":[{"start":1,"end":1,"reason":"面料讲解"}]}"#}}]
        }),
    );
    let cfg = crate::liveclip_ai::settings(
        data.path(),
        "save",
        &json!({
            "base_url":url,"model":"fixture","api_key":"synthetic-key"
        }),
    )
    .unwrap();
    let request = |id: &str, pin: serde_json::Value| TaskSubmission {
        request_id: id.into(),
        kind: TaskKind::Rules,
        input_version: 1,
        max_attempts: 1,
        input: json!({"media_id":"ai-media","transcript_id":original.transcript_id,
            "transcript_revision":0,"rule_version_id":rules.rule_version_id,
            "ai_mode":"supplement","ai_config_id":pin,"ai_instructions":"保留面料",
            "ai_remote_confirmed":false}),
    };
    let changed = service
        .submit(&request("ai-old", json!("0".repeat(64))))
        .unwrap();
    assert_eq!(
        host.run_rules(claim(&host, TaskKind::Rules))
            .unwrap_err()
            .message,
        "liveclip_ai_config"
    );
    assert!(host.rules_report(&changed.task_id).unwrap().is_none());
    let accepted = service
        .submit(&request("ai-test", cfg["config_id"].clone()))
        .unwrap();
    let report = host.run_rules(claim(&host, TaskKind::Rules)).unwrap();
    let (_, _, body) = received.join().unwrap();
    let sent = String::from_utf8(body).unwrap();
    assert!(sent.contains("西装面料") && sent.contains("保留面料"));
    assert!(
        !sent.contains("点关注测试")
            && !sent.contains("138 0000")
            && !sent.contains("synthetic-key")
    );
    assert_eq!(report.candidates.len(), 1);
    assert_eq!(report.candidates[0].time.end_ms, 11000);
    assert_eq!(host.rules_report(&accepted.task_id).unwrap(), Some(report));
    assert!(service.exports().unwrap().is_empty());
}

/// Explicitly opt in with an isolated root containing a user-protected
/// *loopback* profile. Only this synthetic transcript is analysed.
#[test]
#[ignore = "requires a running local Basalt model and a separate protected test config"]
fn ai_basalt_local_from_srt_to_unapproved_draft() {
    let root = PathBuf::from(std::env::var_os("AIXKOM_AI_FIXTURE_ROOT").unwrap());
    let data = temp();
    let host = host(data.path());
    let service = host.service();
    let cfg = crate::liveclip_ai::settings(&root, "get", &json!({})).unwrap();
    assert_eq!(cfg["base_url"], "http://127.0.0.1:8093/v1");
    assert_eq!(cfg["local"], true);
    fs::copy(
        root.join("liveclip-ai.dpapi"),
        data.path().join("liveclip-ai.dpapi"),
    )
    .unwrap();
    let rule: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("rule.json")).unwrap()).unwrap();
    let rule = service
        .write_rule_version(
            &command("testpack", 0),
            &RulePackChange::Create {
                display_name: "fixture".into(),
                rules: rule,
            },
        )
        .unwrap();
    seed(&host, "fixture-media", b"sample", 50000, None);
    let original = service.import_srt(
        &command("fixture-srt", 0), "fixture-media",
        "1\n00:00:00,000 --> 00:00:06,000\n这件西装选用的是羊毛混纺面料，春秋通勤穿正合适。\n\n2\n00:00:06,000 --> 00:00:12,000\n西装肩线稍微向外扩了一厘米，穿上会显得人很挺拔。\n\n3\n00:00:12,000 --> 00:00:19,000\n西装后摆做了双开衩，坐下也不会堆起来。\n\n4\n00:00:20,000 --> 00:00:24,000\n点关注我们，公屏回复，链接已放。\n\n5\n00:00:26,000 --> 00:00:32,000\n换个角度给大家看看，上身显瘦的关键藏在这里。\n\n6\n00:00:32,000 --> 00:00:40,000\n我们把腰线提高两厘米，正面看比例就拉长了。\n\n7\n00:00:40,000 --> 00:00:47,000\n手臂这样抬起来也不紧绷，这就是立体裁剪的好处。\n"
    ).unwrap();
    let project = service
        .create_project(
            &command("fixture-project", 0),
            "fixture",
            &["fixture-media".into()],
        )
        .unwrap();
    for mode in ["review", "supplement", "highlight"] {
        let job = TaskSubmission {
            request_id: format!("fixture-{mode}"),
            kind: TaskKind::Rules,
            input_version: 1,
            max_attempts: 1,
            input: json!({"media_id":"fixture-media","transcript_id":original.transcript_id,"transcript_revision":original.revision,
                "rule_version_id":rule.rule_version_id,"ai_mode":mode,"ai_instructions":cfg["prompt"],
                "ai_config_id":cfg["config_id"],"ai_remote_confirmed":false}),
        };
        let receipt = service.submit(&job).unwrap();
        let report = host.run_rules(claim(&host, TaskKind::Rules)).unwrap();
        assert_eq!(
            host.rules_report(&receipt.task_id).unwrap().unwrap(),
            report
        );
        assert!(!report.candidates.is_empty());
        assert!(
            report
                .candidates
                .iter()
                .all(|c| c.time.end_ms <= 20000 || c.time.start_ms >= 24000)
        );
        let draft = ReviewDraft {
            task_id: receipt.task_id,
            project_id: project.project_id.clone(),
            media_id: "fixture-media".into(),
            transcript_id: original.transcript_id.clone(),
            rule_version_id: rule.rule_version_id.clone(),
            plan: ReviewPlan {
                version: 1,
                settings: json!({}),
                segments: report
                    .candidates
                    .iter()
                    .map(|c| PlanSegment {
                        media_id: "fixture-media".into(),
                        media_sha256: format!("{:x}", Sha256::digest(b"sample")),
                        source: c.time.clone(),
                    })
                    .collect(),
            },
            evidence_segment_ids: report
                .candidates
                .iter()
                .flat_map(|c| c.evidence_segment_ids.clone())
                .collect(),
            operator_id: "fixture".into(),
        };
        host.create_rules_draft(&command(&format!("draft-{mode}"), 0), &draft)
            .unwrap();
        println!(
            "{mode}: {} candidates, manual review draft saved",
            report.candidates.len()
        );
    }
    assert!(service.exports().unwrap().is_empty());
}
