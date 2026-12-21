//! Wiring between a real private store (temporary directory) and L7's export input.
//! Media bytes are placeholders: every case here stops before a media tool would run, so the
//! tool paths only need to be absolute. Rendering is covered by `offline_export.rs`.

use liveclip_export::{
    ExportInput, GapEvidence, ItemOutcome, MediaExport, PlanHashVersion, StageFailure,
    StageOutcome, TranscriptContent, plan_sha256,
};
use liveclip_service::*;
use media_process::Tools;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;
use tempfile::{TempDir, tempdir};

const LEASE: Duration = Duration::from_millis(100);
const BYTES: &[u8] = b"verified sealed bytes";
const SRT: &str = "1\n00:00:00,100 --> 00:00:00,900\nCaption\n";

struct TestClock(AtomicI64);
impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct NoWake;
impl EventWake for NoWake {
    fn wake(&self) {}
}

struct Ownership(Arc<AtomicBool>);
struct Guard(Arc<AtomicBool>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl WriterGuard for Guard {
    fn previous_owner_status(&self, _: &TaskFence) -> TaskResult<PreviousOwnerStatus> {
        Ok(PreviousOwnerStatus::Reclaimed)
    }
}

impl WriterOwnershipPort for Ownership {
    fn acquire(&self, _: &WriteScope) -> TaskResult<Box<dyn WriterGuard>> {
        assert!(!self.0.swap(true, Ordering::SeqCst));
        Ok(Box::new(Guard(self.0.clone())))
    }
}

fn rev(id: &str, expected_revision: u64) -> RevisionRequest {
    RevisionRequest {
        request_id: id.into(),
        expected_revision,
    }
}

fn origin() -> ContainerOrigin {
    ContainerOrigin {
        stream_index: 2,
        pts: -90,
        numerator: 1,
        denominator: 90,
    }
}

fn monitor(service: &LiveclipService) -> MonitorRoom {
    let room = service
        .mutate_room(
            &rev("room", 0),
            &MonitorChange::Create(RoomSettings {
                provider: "fixture".into(),
                room_key: "room-key".into(),
                display_name: "主播".into(),
                source_ref: "test-room".into(),
                media_settings: json!({"quality":"source"}),
                route_settings: json!([{"lane":"product","rule_version_id":null,"parameters":{}}]),
            }),
        )
        .unwrap();
    service
        .mutate_room(
            &rev("arm", room.revision),
            &MonitorChange::SetArmed {
                room_id: room.room_id,
                armed: true,
            },
        )
        .unwrap()
}

fn sealed_file(store: &LiveclipStore, work: &RecordingWork, segment: u64) -> ClosedSegment {
    let base = format!(
        "{}/attempt-{}-segment-{segment}",
        work.relative_dir, work.view.attempt
    );
    let staged = format!("{base}.pending");
    fs::create_dir_all(store.storage_directory().join(&work.relative_dir)).unwrap();
    fs::write(store.storage_directory().join(&staged), BYTES).unwrap();
    ClosedSegment {
        segment,
        staged_relative_path: staged,
        destination_relative_path: format!("{base}.ts"),
        media: VerifiedMedia {
            media_id: format!("medium-{segment}"),
            sha256: format!("{:x}", Sha256::digest(BYTES)),
            file_bytes: BYTES.len() as u64,
            duration_ms: 3000,
            streams: json!([{"index":2}]),
            first_pts: Some(90),
            timebase: Some(TimeBase {
                numerator: 1,
                denominator: 90000,
            }),
            source_start_ms: None,
            source_time_basis: None,
        },
    }
}

struct PinnedFixture {
    project_id: String,
    paths: [(String, PathBuf); 3],
}

impl MediaReferencePort for PinnedFixture {
    fn resolve_readonly(&self, _: &str) -> TaskResult<PathBuf> {
        panic!("fixture has no rebinds")
    }

    fn hold_export_media(
        &self,
        request: &ExportMediaReference<'_>,
    ) -> TaskResult<Option<Box<dyn HeldExportMedia>>> {
        assert_eq!(request.project_id, self.project_id);
        let original = &self
            .paths
            .iter()
            .find(|(id, _)| id == request.media_id)
            .unwrap()
            .1;
        let ExportMediaLocator::Managed(path) = request.locator else {
            panic!("fixture has only managed originals")
        };
        assert_eq!(path, original);
        let dir = tempdir().unwrap();
        let readonly = dir.path().join("stable-copy");
        fs::copy(path, &readonly).unwrap();
        Ok(Some(Box::new(PinnedFile {
            _dir: dir,
            readonly,
        })))
    }
}

struct PinnedFile {
    _dir: TempDir,
    readonly: PathBuf,
}

impl HeldExportMedia for PinnedFile {
    fn readonly_path(&self) -> &Path {
        &self.readonly
    }
}

/// What the third medium carries at approval time.
#[derive(Clone, Copy)]
enum Third {
    /// No transcript: the frozen mapping records JSON null.
    Missing,
    /// A complete track whose latest revision has zero cues.
    ZeroCue,
}

/// A real store driven through sealing, approval (v2), export reservation and lease.
struct Wired {
    _root: TempDir,
    service: LiveclipService,
    export: TaskFence,
    project_id: String,
    review_id: String,
    media: [String; 3],
    primary: TranscriptView,
    alternate: TranscriptView,
    third: Option<TranscriptView>,
    draft_plan: ReviewPlan,
}

impl Wired {
    fn new(third: Third, gap: bool) -> Self {
        let root = tempdir().unwrap();
        let clock = Arc::new(TestClock(AtomicI64::new(1000)));
        let store = LiveclipStore::open(root.path()).unwrap();
        let service = LiveclipService::new(
            LiveclipStore::open(root.path()).unwrap(),
            clock.clone(),
            Arc::new(NoWake),
            Arc::new(Ownership(Arc::new(AtomicBool::new(false)))),
        );
        let room = monitor(&service);
        let receipt = service
            .claim_broadcast(&BroadcastClaim {
                room_id: room.room_id.clone(),
                identity: BroadcastIdentity::ProviderStable("broadcast".into()),
                recording_task: TaskSubmission {
                    request_id: "recording".into(),
                    kind: TaskKind::Recording,
                    input_version: 1,
                    input: json!({"value":"recording"}),
                    max_attempts: 3,
                },
            })
            .unwrap();
        let identity = service
            .claim("recorder", LEASE)
            .unwrap()
            .unwrap()
            .lease
            .identity;
        let work = store.recording_work(&identity, clock.now_ms()).unwrap();
        let files: [ClosedSegment; 3] =
            std::array::from_fn(|segment| sealed_file(&store, &work, segment as u64));
        for file in &files {
            service
                .seal_segment_with_origin(&identity, file, origin())
                .unwrap();
        }
        if gap {
            service
                .begin_gap(
                    &identity,
                    "fixture-gap",
                    &GapObservation {
                        observed_at_ms: 100,
                        end_ms: None,
                        time_basis: GapTimeBasis::RecordingRelative,
                        reason: "fixture gap".into(),
                    },
                )
                .unwrap();
        }
        service.finish(&identity, &TaskFinish::Succeeded).unwrap();
        let media = files.each_ref().map(|file| file.media.media_id.clone());
        let project = service
            .create_project(&rev("project", 0), "review", &media)
            .unwrap();
        let paths = files.each_ref().map(|file| {
            (
                file.media.media_id.clone(),
                store
                    .storage_directory()
                    .join(&file.destination_relative_path),
            )
        });
        let service = service.with_media_references(Arc::new(PinnedFixture {
            project_id: project.project_id.clone(),
            paths,
        }));
        let primary = service
            .import_srt_with_offset(&rev("primary", 0), &media[0], SRT, 0)
            .unwrap();
        let alternate = service
            .import_srt_with_offset(&rev("alternate", 0), &media[1], SRT, 14)
            .unwrap();
        let third = match third {
            Third::Missing => None,
            Third::ZeroCue => {
                // An empty SRT import is rejected, so the zero-cue revision is an edit that
                // removes every cue from an imported track.
                let imported = service
                    .import_srt_with_offset(&rev("third", 0), &media[2], SRT, 0)
                    .unwrap();
                Some(
                    service
                        .edit_transcript(&rev("zero-cue", 0), &imported.transcript_id, &[])
                        .unwrap(),
                )
            }
        };
        let rules = service
            .write_rule_version(
                &rev("rules", 0),
                &RulePackChange::Create {
                    display_name: "Rules".into(),
                    rules: json!({}),
                },
            )
            .unwrap();
        let draft_plan = ReviewPlan {
            version: 1,
            settings: json!({"aspect":"original","subtitles":"srt"}),
            segments: files
                .iter()
                .map(|file| PlanSegment {
                    media_id: file.media.media_id.clone(),
                    media_sha256: file.media.sha256.clone(),
                    source: TimeSpan {
                        start_ms: 20,
                        end_ms: 2000,
                    },
                })
                .collect(),
        };
        let draft = service
            .create_draft(&ReviewDraft {
                task_id: receipt.task_id.clone(),
                project_id: project.project_id.clone(),
                media_id: primary.media_id.clone(),
                transcript_id: primary.transcript_id.clone(),
                rule_version_id: rules.rule_version_id,
                plan: draft_plan.clone(),
                operator_id: "operator".into(),
                evidence_segment_ids: Vec::new(),
            })
            .unwrap();
        service
            .revise(&ReviewUpdate {
                task_id: receipt.task_id,
                review_id: draft.review_id.clone(),
                expected_revision: 1,
                operator_id: "operator".into(),
                change: ReviewChange::Approve,
                evidence_segment_ids: Vec::new(),
                reason: String::new(),
            })
            .unwrap();
        service
            .submit_export(
                &rev("export", 2),
                &ExportSubmission {
                    review_id: draft.review_id.clone(),
                    review_revision: 2,
                    destination_key: "destination".into(),
                },
            )
            .unwrap();
        let export = service
            .claim("exporter", LEASE)
            .unwrap()
            .unwrap()
            .lease
            .identity;
        Self {
            _root: root,
            service,
            export,
            project_id: project.project_id,
            review_id: draft.review_id,
            media,
            primary,
            alternate,
            third,
            draft_plan,
        }
    }

    fn frozen(&self) -> FrozenExportInput {
        self.service
            .frozen_export_input(&self.export, &self.project_id)
            .unwrap()
    }

    /// The hash the private store persisted for one review revision.
    fn stored_hash(&self, revision: u64) -> String {
        self.service
            .review_details(&self.review_id)
            .unwrap()
            .history
            .into_iter()
            .find(|item| item.revision == revision)
            .unwrap()
            .plan_sha256
    }
}

fn exporter() -> MediaExport {
    let unused = std::env::temp_dir().join("liveclip-unused-media-tools");
    MediaExport::new(Tools {
        ffmpeg: unused.join("ffmpeg.exe"),
        ffprobe: unused.join("ffprobe.exe"),
    })
    .unwrap()
}

fn medium<'a>(frozen: &'a mut FrozenExportInput, media_id: &str) -> &'a mut FrozenExportMedium {
    frozen
        .media
        .iter_mut()
        .find(|medium| medium.media.media_id == media_id)
        .unwrap()
}

fn selected(frozen: &mut FrozenExportInput, media_id: &str) -> &'static str {
    match &medium(frozen, media_id).transcript {
        FrozenTranscriptSelection::NoSelectedTrack => "none",
        FrozenTranscriptSelection::Selected(_) => "selected",
    }
}

fn failure<T>(result: TaskResult<T>) -> TaskError {
    match result {
        Err(error) => error,
        Ok(_) => panic!("expected a failure"),
    }
}

fn track_ids(input: &ExportInput<'_>) -> Vec<(String, String)> {
    input
        .transcripts
        .iter()
        .map(|track| (track.media_id.clone(), track.transcript_id.clone()))
        .collect()
}

#[test]
fn real_store_v2_approval_hash_is_recomputed_byte_for_byte() {
    let w = Wired::new(Third::Missing, false);
    let frozen = w.frozen();
    let input = ExportInput::try_from(&frozen).unwrap();
    let stored = w.stored_hash(2);
    assert_eq!(input.plan_hash, PlanHashVersion::Frozen);
    assert_eq!(frozen.approved.plan_sha256, stored);
    assert_eq!(
        plan_sha256(&input.approved.plan, PlanHashVersion::Frozen).unwrap(),
        stored
    );
    assert_ne!(
        plan_sha256(&input.approved.plan, PlanHashVersion::Legacy).unwrap(),
        stored
    );
    let estimate = exporter().estimate(&input).unwrap();
    assert!(estimate.pcm_bytes > 0);
    assert!(estimate.scratch_bytes >= estimate.pcm_bytes * 2);
    let port = exporter().estimate_export_space(&frozen).unwrap();
    assert_eq!(port.scratch_bytes, estimate.scratch_bytes);
    assert_eq!(port.staging_bytes, estimate.staging_bytes);
}

#[test]
fn real_store_v1_hash_matches_and_legacy_input_projects_only_the_primary_track() {
    let w = Wired::new(Third::Missing, false);
    let legacy = w.stored_hash(1);
    assert_eq!(
        plan_sha256(&w.draft_plan, PlanHashVersion::Legacy).unwrap(),
        legacy
    );
    assert_ne!(
        plan_sha256(&w.draft_plan, PlanHashVersion::Frozen).unwrap(),
        legacy
    );

    // A legacy approval is the draft plan without a mapping, hashed with v1.
    let mut frozen = w.frozen();
    let mut plan = frozen.approved.plan.clone();
    plan.settings
        .as_object_mut()
        .unwrap()
        .remove("transcript_ids")
        .unwrap();
    assert_eq!(plan, w.draft_plan);
    frozen.approved.plan = plan;
    frozen.approved.plan_sha256 = legacy;
    frozen.transcript_ids = None;

    // Without a mapping, a selected non-primary track is not part of the approval.
    assert_eq!(selected(&mut frozen, &w.media[1]), "selected");
    assert_eq!(
        failure(ExportInput::try_from(&frozen)).code,
        ErrorCode::InvalidInput
    );
    medium(&mut frozen, &w.media[1]).transcript = FrozenTranscriptSelection::NoSelectedTrack;

    let input = ExportInput::try_from(&frozen).unwrap();
    assert_eq!(input.plan_hash, PlanHashVersion::Legacy);
    assert_eq!(
        track_ids(&input),
        [(w.media[0].clone(), w.primary.transcript_id.clone())]
    );
    exporter().estimate(&input).unwrap();
}

#[test]
fn tampered_plan_hash_version_or_mapping_is_rejected() {
    let w = Wired::new(Third::Missing, false);
    let frozen = w.frozen();
    let input = ExportInput::try_from(&frozen).unwrap();
    exporter().estimate(&input).unwrap();

    let mut changed = input.clone();
    changed.approved.plan.segments[0].source.end_ms -= 1;
    assert_eq!(
        failure(exporter().estimate(&changed)).code,
        ErrorCode::VerificationFailed
    );

    let mut changed = input.clone();
    changed.plan_hash = PlanHashVersion::Legacy;
    assert_eq!(
        failure(exporter().estimate(&changed)).code,
        ErrorCode::VerificationFailed
    );

    let mut changed = input.clone();
    changed.approved.plan.settings["transcript_ids"][w.media[2].as_str()] =
        json!(w.alternate.transcript_id);
    assert_eq!(
        failure(exporter().estimate(&changed)).code,
        ErrorCode::VerificationFailed
    );

    let mut changed = input.clone();
    changed.approved.plan_sha256 = "0".repeat(64);
    assert_eq!(
        failure(exporter().estimate(&changed)).code,
        ErrorCode::VerificationFailed
    );
    drop(input);

    let mut frozen = frozen;
    frozen.approved.plan_sha256 = "0".repeat(64);
    assert_eq!(
        failure(exporter().estimate_export_space(&frozen)).code,
        ErrorCode::VerificationFailed
    );

    // The service copy of the mapping must agree with the hashed plan settings.
    let mut frozen = w.frozen();
    frozen
        .transcript_ids
        .as_mut()
        .unwrap()
        .insert(w.media[2].clone(), Some(w.alternate.transcript_id.clone()));
    assert_eq!(
        failure(ExportInput::try_from(&frozen)).code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn frozen_null_entry_is_no_selected_track_and_the_export_proceeds() {
    let w = Wired::new(Third::Missing, false);
    let mut frozen = w.frozen();
    let ids = frozen.transcript_ids.clone().unwrap();
    assert_eq!(ids.len(), 3);
    assert_eq!(ids[&w.media[2]], None);
    assert_eq!(selected(&mut frozen, &w.media[2]), "none");

    let input = ExportInput::try_from(&frozen).unwrap();
    assert_eq!(
        track_ids(&input),
        [
            (w.media[0].clone(), w.primary.transcript_id.clone()),
            (w.media[1].clone(), w.alternate.transcript_id.clone()),
        ]
    );
    let alternate = input
        .transcripts
        .iter()
        .find(|track| track.media_id == w.media[1])
        .unwrap();
    assert_eq!(alternate.offset_ms, Some(14));
    exporter().estimate(&input).unwrap();
}

#[test]
fn zero_cue_complete_track_is_selected_and_not_rejected() {
    let w = Wired::new(Third::ZeroCue, false);
    let third = w.third.as_ref().unwrap();
    assert_eq!(third.state, "complete");
    let frozen = w.frozen();
    assert_eq!(
        frozen.transcript_ids.as_ref().unwrap()[&w.media[2]].as_deref(),
        Some(third.transcript_id.as_str())
    );

    let input = ExportInput::try_from(&frozen).unwrap();
    let track = input
        .transcripts
        .iter()
        .find(|track| track.media_id == w.media[2])
        .unwrap();
    assert_eq!(track.transcript_id, third.transcript_id);
    assert!(matches!(&track.content, TranscriptContent::Complete(cues) if cues.is_empty()));
    exporter().estimate(&input).unwrap();
}

#[test]
fn primary_track_conflicts_are_invalid_input() {
    let w = Wired::new(Third::Missing, false);

    // The frozen primary selection must be the approval's transcript.
    let mut frozen = w.frozen();
    let FrozenTranscriptSelection::Selected(track) =
        &mut medium(&mut frozen, &w.media[0]).transcript
    else {
        panic!("primary track is selected")
    };
    track.transcript_id = w.alternate.transcript_id.clone();
    assert_eq!(
        failure(ExportInput::try_from(&frozen)).code,
        ErrorCode::InvalidInput
    );

    // A correctly hashed mapping that names another primary track is a conflict.
    let frozen = w.frozen();
    let mut input = ExportInput::try_from(&frozen).unwrap();
    input.approved.plan.settings["transcript_ids"][w.media[0].as_str()] =
        json!(w.alternate.transcript_id);
    input.approved.plan_sha256 =
        plan_sha256(&input.approved.plan, PlanHashVersion::Frozen).unwrap();
    assert_eq!(
        failure(exporter().estimate(&input)).code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn unknown_origin_offset_and_continuity_are_not_guessed() {
    let w = Wired::new(Third::Missing, false);

    let mut frozen = w.frozen();
    medium(&mut frozen, &w.media[1]).container_origin = None;
    let input = ExportInput::try_from(&frozen).unwrap();
    assert!(input.media[1].origin.is_none());
    let error = failure(exporter().estimate(&input));
    assert_eq!(error.code, ErrorCode::VerificationFailed);
    assert!(error.message.contains("segment 2"), "{}", error.message);

    let mut frozen = w.frozen();
    medium(&mut frozen, &w.media[1]).plan_offset_ms = None;
    let input = ExportInput::try_from(&frozen).unwrap();
    assert!(input.media[1].origin.is_none());
    assert_eq!(
        failure(exporter().estimate(&input)).code,
        ErrorCode::VerificationFailed
    );

    let mut frozen = w.frozen();
    medium(&mut frozen, &w.media[1]).plan_offset_ms = Some(5);
    assert_eq!(
        failure(ExportInput::try_from(&frozen)).code,
        ErrorCode::InvalidInput
    );

    let mut frozen = w.frozen();
    let FrozenTranscriptSelection::Selected(track) =
        &mut medium(&mut frozen, &w.media[1]).transcript
    else {
        panic!("alternate track is selected")
    };
    track.media_offset_ms = None;
    let input = ExportInput::try_from(&frozen).unwrap();
    assert!(
        input
            .transcripts
            .iter()
            .any(|track| track.media_id == w.media[1] && track.offset_ms.is_none())
    );
    let error = failure(exporter().estimate(&input));
    assert_eq!(error.code, ErrorCode::VerificationFailed);
    assert!(error.message.contains("segment 2"), "{}", error.message);

    // Unverified continuity is left to L7's PTS probe, never assumed continuous.
    let frozen = w.frozen();
    assert!(
        frozen
            .media
            .iter()
            .all(|m| m.continuity.continuous_ranges.is_none())
    );
    let input = ExportInput::try_from(&frozen).unwrap();
    assert!(
        input
            .media
            .iter()
            .all(|m| matches!(&m.gaps, GapEvidence::Checked(gaps) if gaps.is_empty()))
    );

    // Raw recording gaps cannot be placed in media-local time and stay unresolved.
    let gapped = Wired::new(Third::Missing, true);
    let frozen = gapped.frozen();
    let input = ExportInput::try_from(&frozen).unwrap();
    assert!(
        input
            .media
            .iter()
            .all(|m| matches!(m.gaps, GapEvidence::Unresolved))
    );
}

struct Control;
impl JobControl for Control {
    fn heartbeat(&self) -> TaskResult<()> {
        Ok(())
    }
    fn checkpoint(&self, _: &Checkpoint) -> TaskResult<CheckpointDecision> {
        Ok(CheckpointDecision::Continue)
    }
}

fn assert_redacted(error: &TaskError, secrets: &[String]) {
    let message = &error.message;
    assert!(
        !secrets
            .iter()
            .any(|secret| message.contains(secret.as_str()))
            && !message.contains(":\\")
            && !message.contains(":/"),
        "diagnostic leaks a host path or scratch token: {message}"
    );
}

#[test]
fn stage_with_context_failures_carry_no_host_paths_or_scratch_token() {
    let w = Wired::new(Third::Missing, false);
    let mut frozen = w.frozen();
    let root = tempdir().unwrap();
    let scratch = ExportScratch {
        key: "scratch-token-7f3a".into(),
        directory: root.path().join("scratch"),
    };
    let staging = ExportStaging {
        export_id: "export".into(),
        staging_dir: root.path().join("staging"),
    };
    fs::create_dir(&scratch.directory).unwrap();
    fs::create_dir(&staging.staging_dir).unwrap();
    let context = ExportStageContext {
        scratch: &scratch,
        checkpoint: None,
        capacity: ExportAvailableSpace {
            scratch_bytes: u64::MAX / 4,
            staging_bytes: u64::MAX / 4,
            shared_volume: false,
        },
        control: &Control,
    };
    let mut secrets = vec![
        scratch.key.clone(),
        scratch.directory.to_string_lossy().into_owned(),
        staging.staging_dir.to_string_lossy().into_owned(),
        root.path().to_string_lossy().into_owned(),
    ];
    secrets.extend(
        frozen
            .media
            .iter()
            .map(|m| m.readonly.readonly_path().to_string_lossy().into_owned()),
    );

    // Placeholder bytes and absent tools cannot render: whatever fails is redacted.
    let ExportStageOutcome::Failed { error, items } =
        exporter().stage_with_context(&frozen, &staging, &context)
    else {
        panic!("placeholder media must not stage")
    };
    assert_redacted(&error, &secrets);
    for item in &items {
        assert!(!matches!(item, ExportStageItem::Verified(_)));
        if let ExportStageItem::Failed(_, error) = item {
            assert_redacted(error, &secrets);
        }
    }

    // A conversion failure is reported through the outcome, not a panic or a bare error.
    medium(&mut frozen, &w.media[1]).transcript = FrozenTranscriptSelection::NoSelectedTrack;
    let ExportStageOutcome::Failed { error, items } =
        exporter().stage_with_context(&frozen, &staging, &context)
    else {
        panic!("an inconsistent selection must not stage")
    };
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_redacted(&error, &secrets);
    assert!(
        !items
            .iter()
            .any(|item| matches!(item, ExportStageItem::Verified(_)))
    );
}

fn problem(code: ErrorCode) -> TaskError {
    TaskError {
        code,
        message: "fixture failure".into(),
        retryable: false,
        retry_at_ms: None,
    }
}

#[test]
fn stage_outcomes_map_and_continue_is_not_a_suspension() {
    assert!(matches!(
        ExportStageOutcome::from(StageOutcome::Suspended(CheckpointDecision::Yield)),
        ExportStageOutcome::Suspended(CheckpointDecision::Yield)
    ));
    assert!(matches!(
        ExportStageOutcome::from(StageOutcome::Suspended(CheckpointDecision::Drain)),
        ExportStageOutcome::Suspended(CheckpointDecision::Drain)
    ));
    assert!(matches!(
        ExportStageOutcome::from(StageOutcome::Suspended(CheckpointDecision::Cancel)),
        ExportStageOutcome::Suspended(CheckpointDecision::Cancel)
    ));
    let ExportStageOutcome::Failed { error, items } =
        ExportStageOutcome::from(StageOutcome::Suspended(CheckpointDecision::Continue))
    else {
        panic!("Continue must not suspend an export")
    };
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        !items
            .iter()
            .any(|item| matches!(item, ExportStageItem::Verified(_)))
    );

    let ExportStageOutcome::Failed { error, items } =
        ExportStageOutcome::from(StageOutcome::Failed(StageFailure {
            error: problem(ErrorCode::DiskFull),
            items: vec![
                ItemOutcome::Failed(ExportItemKind::Video, problem(ErrorCode::DiskFull)),
                ItemOutcome::Pending(ExportItemKind::Subtitles),
                ItemOutcome::Pending(ExportItemKind::Manifest),
            ],
        }))
    else {
        panic!("failure must stay a failure")
    };
    assert_eq!(error.code, ErrorCode::DiskFull);
    assert!(matches!(
        items.as_slice(),
        [
            ExportStageItem::Failed(ExportItemKind::Video, failed),
            ExportStageItem::Pending(ExportItemKind::Subtitles),
            ExportStageItem::Pending(ExportItemKind::Manifest),
        ] if failed.code == ErrorCode::DiskFull
    ));
}
