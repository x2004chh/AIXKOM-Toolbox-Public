use super::*;
use std::path::{Path, PathBuf};

#[path = "../l1xb/execution.rs"]
mod l1xb;

const SRT: &str = "1\n00:00:00,100 --> 00:00:02,000\nCaption\n";

struct LastWindow<F> {
    action: F,
    calls: AtomicUsize,
    no_audio: bool,
}

impl<F: Fn() + Send + Sync> SpeechPort for LastWindow<F> {
    fn transcribe_window(
        &self,
        input: &AsrInput,
        path: &Path,
        window: &AsrWindow,
        control: &dyn JobControl,
    ) -> TaskResult<WindowOutput> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        (self.action)();
        if self.no_audio {
            Ok(WindowOutput::NoAudio)
        } else {
            SpeechFixture(AtomicUsize::new(0)).transcribe_window(input, path, window, control)
        }
    }
}

fn tail_job(
    service: &LiveclipService,
    fixture: &Fixture,
) -> (AsrInput, [AsrWindow; 1], ClaimedTask) {
    let (_, media) = sealed_recording(service, fixture);
    let input = AsrInput {
        media,
        cache_key: "a".repeat(64),
        engine_build: "fixture".into(),
        model_sha256: "b".repeat(64),
        language: None,
        decode_parameters: json!({}),
        window_strategy_version: 1,
        decode_spec_version: 1,
        transcript_schema_version: 1,
    };
    let span = TimeSpan {
        start_ms: 0,
        end_ms: 3000,
    };
    let windows = [AsrWindow {
        number: 0,
        decode: span.clone(),
        core: span,
    }];
    service
        .submit(&request(TaskKind::Transcribe, "tail"))
        .unwrap();
    (
        input,
        windows,
        service.claim("original", LEASE).unwrap().unwrap(),
    )
}

#[test]
fn tail_cancel_keeps_the_committed_window_without_finishing_the_track() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let (input, windows, claim) = tail_job(&service, &fixture);
    let identity = claim.lease.identity;
    let adapter = LastWindow {
        action: || {
            service.cancel(&identity.task_id).unwrap();
        },
        calls: AtomicUsize::new(0),
        no_audio: false,
    };
    assert!(matches!(
        service
            .run_transcription(&identity, &input, &windows, &adapter, LEASE)
            .unwrap(),
        SpeechRunOutcome::Suspended {
            decision: CheckpointDecision::Cancel,
            ..
        }
    ));
    assert_eq!(
        service.task(&identity.task_id).unwrap().state,
        TaskState::Cancelled
    );
    assert_eq!(
        service.transcripts(&input.media.media_id).unwrap()[0].state,
        "pending"
    );
    assert_eq!(window_count(&fixture.store()), 1);
}

#[test]
fn tail_yield_resumes_from_the_end_without_running_the_window_twice() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let (input, windows, claim) = tail_job(&service, &fixture);
    let room = monitor(&service);
    let adapter = LastWindow {
        action: || {
            service
                .claim_broadcast(&broadcast(&room, "pressure", "pressure"))
                .unwrap();
        },
        calls: AtomicUsize::new(0),
        no_audio: false,
    };
    assert!(matches!(
        service
            .run_transcription(&claim.lease.identity, &input, &windows, &adapter, LEASE)
            .unwrap(),
        SpeechRunOutcome::Suspended {
            decision: CheckpointDecision::Yield,
            ..
        }
    ));
    let capture = service.claim("capture", LEASE).unwrap().unwrap();
    service
        .finish(&capture.lease.identity, &TaskFinish::Succeeded)
        .unwrap();
    let resumed = service.claim("resumed", LEASE).unwrap().unwrap();
    let progress = resumed.checkpoint.unwrap().position;
    assert_eq!(progress["next_window"], 1);
    assert_eq!(progress["completed_windows"], 1);
    assert_eq!(progress["total_windows"], 1);
    assert!(matches!(
        service
            .run_transcription(&resumed.lease.identity, &input, &windows, &adapter, LEASE)
            .unwrap(),
        SpeechRunOutcome::Complete { skipped: false, .. }
    ));
    assert_eq!(adapter.calls.load(Ordering::SeqCst), 1);
    assert_eq!(window_count(&fixture.store()), 1);
    let track = &service.transcripts(&input.media.media_id).unwrap()[0];
    assert_eq!(
        track.segments.as_ref().unwrap().as_array().unwrap().len(),
        1
    );
}

#[test]
fn single_no_audio_window_completes_as_skipped() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let (input, windows, claim) = tail_job(&service, &fixture);
    let adapter = LastWindow {
        action: || {},
        calls: AtomicUsize::new(0),
        no_audio: true,
    };
    assert!(matches!(
        service
            .run_transcription(&claim.lease.identity, &input, &windows, &adapter, LEASE)
            .unwrap(),
        SpeechRunOutcome::Complete { skipped: true, .. }
    ));
    assert_eq!(
        service.task(&claim.lease.identity.task_id).unwrap().state,
        TaskState::Succeeded
    );
    assert_eq!(
        service.transcripts(&input.media.media_id).unwrap()[0].state,
        "skipped"
    );
    assert_eq!(window_count(&fixture.store()), 0);
}

#[test]
fn tail_drain_preserves_no_audio_for_resume() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let (input, windows, claim) = tail_job(&service, &fixture);
    let adapter = LastWindow {
        action: || {
            service.begin_drain().unwrap();
        },
        calls: AtomicUsize::new(0),
        no_audio: true,
    };
    assert!(matches!(
        service
            .run_transcription(&claim.lease.identity, &input, &windows, &adapter, LEASE)
            .unwrap(),
        SpeechRunOutcome::Suspended {
            decision: CheckpointDecision::Drain,
            ..
        }
    ));
    assert_eq!(
        service.task(&claim.lease.identity.task_id).unwrap().state,
        TaskState::Paused
    );
    assert_eq!(
        service.transcripts(&input.media.media_id).unwrap()[0].state,
        "pending"
    );
    let restarted = fixture.service();
    restarted
        .retry_task(
            &rev(
                "resume-drained",
                service
                    .task(&claim.lease.identity.task_id)
                    .unwrap()
                    .revision,
            ),
            &claim.lease.identity.task_id,
        )
        .unwrap();
    let resumed = restarted.claim("resumed", LEASE).unwrap().unwrap();
    assert!(matches!(
        restarted
            .run_transcription(&resumed.lease.identity, &input, &windows, &adapter, LEASE)
            .unwrap(),
        SpeechRunOutcome::Complete { skipped: true, .. }
    ));
    assert_eq!(adapter.calls.load(Ordering::SeqCst), 1);
}

struct ExpireAfterCommit {
    store: LiveclipStore,
    clock: Arc<TestClock>,
}

impl EventWake for ExpireAfterCommit {
    fn wake(&self) {
        if window_count(&self.store) == 1 {
            self.clock.0.store(5000, Ordering::SeqCst);
        }
    }
}

fn window_count(store: &LiveclipStore) -> usize {
    let cursor = EventCursor {
        sequence: 0,
        ..store.snapshot().unwrap().cursor
    };
    let EventRead::Page(page) = store.events(&cursor, 1000).unwrap() else {
        panic!("event page unexpectedly unavailable");
    };
    page.events
        .iter()
        .filter(|event| event.kind == "speech_window" && event.payload["no_audio"] != true)
        .count()
}

#[test]
fn expired_fence_after_tail_commit_prevents_completion() {
    let fixture = Fixture::new();
    let service = LiveclipService::new(
        fixture.store(),
        fixture.clock.clone(),
        Arc::new(ExpireAfterCommit {
            store: fixture.store(),
            clock: fixture.clock.clone(),
        }),
        fixture.ownership.clone(),
    );
    let (input, windows, claim) = tail_job(&service, &fixture);
    let error = service
        .run_transcription(
            &claim.lease.identity,
            &input,
            &windows,
            &SpeechFixture(AtomicUsize::new(0)),
            LEASE,
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::LeaseExpired);
    assert_eq!(
        service.task(&claim.lease.identity.task_id).unwrap().state,
        TaskState::Running
    );
    assert_eq!(
        service.transcripts(&input.media.media_id).unwrap()[0].state,
        "pending"
    );
    assert_eq!(window_count(&fixture.store()), 1);
}

fn origin() -> ContainerOrigin {
    ContainerOrigin {
        stream_index: 2,
        pts: -90,
        numerator: 1,
        denominator: 90,
    }
}

#[test]
fn sealing_validates_and_persists_container_origin_without_inferring_legacy_values() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let store = fixture.store();
    let (_, claim, _) = recording(&service);
    let work = store
        .recording_work(&claim.lease.identity, fixture.clock.now_ms())
        .unwrap();
    let mut closed = closed_segment(&store, &work);
    closed.media.streams = json!([{"index":2}]);
    for invalid in [
        ContainerOrigin {
            stream_index: 0,
            ..origin()
        },
        ContainerOrigin {
            denominator: 0,
            ..origin()
        },
        ContainerOrigin {
            denominator: 1,
            pts: i64::MAX,
            ..origin()
        },
    ] {
        assert_eq!(
            service
                .seal_segment_with_origin(&claim.lease.identity, &closed, invalid)
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
    }
    service
        .seal_segment_with_origin(&claim.lease.identity, &closed, origin())
        .unwrap();
    assert_eq!(origin().checked_milliseconds(), Some(-1000));
    assert_eq!(
        fixture
            .store()
            .media_container_origin(&closed.media.media_id)
            .unwrap(),
        Some(origin())
    );
    closed = subsequent_segment(&store, &closed, 1);
    service
        .publish_segment(&claim.lease.identity, &closed)
        .unwrap();
    assert!(closed.media.first_pts.is_some());
    assert_eq!(
        store
            .media_container_origin(&closed.media.media_id)
            .unwrap(),
        None
    );
}

fn subsequent_segment(
    store: &LiveclipStore,
    previous: &ClosedSegment,
    number: u64,
) -> ClosedSegment {
    let mut next = previous.clone();
    let old = format!("segment-{}", previous.segment);
    let new = format!("segment-{number}");
    next.segment = number;
    next.staged_relative_path = next.staged_relative_path.replace(&old, &new);
    next.destination_relative_path = next.destination_relative_path.replace(&old, &new);
    next.media.media_id = format!("medium-{number}");
    fs::write(
        store.storage_directory().join(&next.staged_relative_path),
        BYTES,
    )
    .unwrap();
    next
}

struct ExportFixture {
    fixture: Fixture,
    service: LiveclipService,
    project: ProjectView,
    files: [ClosedSegment; 3],
    primary: TranscriptView,
    alternate: TranscriptView,
    draft: ReviewReceipt,
    approve: ReviewUpdate,
}

impl ExportFixture {
    fn new(conflict: bool) -> Self {
        let fixture = Fixture::new();
        let store = fixture.store();
        let service = fixture.service();
        let (receipt, claim, recording) = recording(&service);
        let identity = claim.lease.identity;
        let work = store
            .recording_work(&identity, fixture.clock.now_ms())
            .unwrap();
        let mut first = closed_segment(&store, &work);
        first.media.streams = json!([{"index":2}]);
        let second = subsequent_segment(&store, &first, 1);
        let third = subsequent_segment(&store, &second, 2);
        for file in [&first, &second, &third] {
            service
                .seal_segment_with_origin(&identity, file, origin())
                .unwrap();
        }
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
        service.finish(&identity, &TaskFinish::Succeeded).unwrap();
        let files = [first, second, third];
        let project = service
            .create_project(
                &rev("project", 0),
                "review",
                &files.each_ref().map(|file| file.media.media_id.clone()),
            )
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
            replacement: fixture.root.path().join("replacement.ts"),
        }));
        let primary = service
            .import_srt_with_offset(&rev("primary", 0), &files[0].media.media_id, SRT, 0)
            .unwrap();
        let alternate = service
            .import_srt_with_offset(&rev("alternate", 0), &files[1].media.media_id, SRT, 14)
            .unwrap();
        let rules = service
            .write_rule_version(
                &rev("rules", 0),
                &RulePackChange::Create {
                    display_name: "Rules".into(),
                    rules: json!({}),
                },
            )
            .unwrap();
        let mut settings = json!({});
        if conflict {
            settings["transcript_ids"] =
                json!({ (primary.media_id.clone()): alternate.transcript_id });
        }
        let draft = service
            .create_draft(&ReviewDraft {
                task_id: receipt.task_id.clone(),
                project_id: project.project_id.clone(),
                media_id: primary.media_id.clone(),
                transcript_id: primary.transcript_id.clone(),
                rule_version_id: rules.rule_version_id,
                plan: ReviewPlan {
                    version: 1,
                    settings,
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
                },
                operator_id: "operator".into(),
                evidence_segment_ids: Vec::new(),
            })
            .unwrap();
        let approve = ReviewUpdate {
            task_id: receipt.task_id,
            review_id: draft.review_id.clone(),
            expected_revision: 1,
            operator_id: "operator".into(),
            change: ReviewChange::Approve,
            evidence_segment_ids: Vec::new(),
            reason: String::new(),
        };
        assert_eq!(
            service
                .recording_gaps(&recording.recording_id)
                .unwrap()
                .len(),
            1
        );
        Self {
            fixture,
            service,
            project,
            files,
            primary,
            alternate,
            draft,
            approve,
        }
    }

    fn reserve(&self) -> TaskFence {
        self.service
            .submit_export(
                &rev("export", 2),
                &ExportSubmission {
                    review_id: self.draft.review_id.clone(),
                    review_revision: 2,
                    destination_key: "destination".into(),
                },
            )
            .unwrap();
        self.service
            .claim("exporter", LEASE)
            .unwrap()
            .unwrap()
            .lease
            .identity
    }

    fn frozen(&self, identity: &TaskFence) -> TaskResult<FrozenExportInput> {
        self.service
            .frozen_export_input(identity, &self.project.project_id)
    }
}

struct PinnedFixture {
    project_id: String,
    paths: [(String, PathBuf); 3],
    replacement: PathBuf,
}

impl MediaReferencePort for PinnedFixture {
    fn resolve_readonly(&self, reference: &str) -> TaskResult<PathBuf> {
        assert_eq!(reference, "approved-file");
        Ok(self.replacement.clone())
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
        let source = match request.locator {
            ExportMediaLocator::Managed(path) => {
                assert_eq!(path, original);
                path
            }
            ExportMediaLocator::ProjectRebind(key) => {
                assert_eq!(key, "approved-file");
                &self.replacement
            }
            ExportMediaLocator::OriginalReadonly(_) => panic!("fixture has only managed originals"),
        };
        let dir = tempdir().unwrap();
        let readonly = dir.path().join("stable-copy");
        fs::copy(source, &readonly).unwrap();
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

#[test]
fn approval_freezes_versions_and_null_including_offsets_and_raw_gap_evidence() {
    let f = ExportFixture::new(false);
    f.service.revise(&f.approve).unwrap();
    let approved = f.service.approved_plan(&f.draft.review_id, 2).unwrap();
    let identity = f.reserve();
    let newer = f
        .service
        .edit_transcript(
            &rev("new-cues", 0),
            &f.alternate.transcript_id,
            &[TranscriptSegment {
                segment_id: "revision-1".into(),
                time: TimeSpan {
                    start_ms: 100,
                    end_ms: 500,
                },
                text: "changed after approval".into(),
                raw_segment_ids: vec!["srt:1".into()],
            }],
        )
        .unwrap();
    f.service
        .import_srt(
            &rev("previously-missing", 0),
            &f.files[2].media.media_id,
            SRT,
        )
        .unwrap();
    let frozen = f.frozen(&identity).unwrap();
    assert_eq!(frozen.approved, approved);
    let ids = frozen.transcript_ids.as_ref().unwrap();
    assert_eq!(
        ids[&f.primary.media_id].as_deref(),
        Some(f.primary.transcript_id.as_str())
    );
    assert_eq!(
        ids[&f.alternate.media_id].as_deref(),
        Some(f.alternate.transcript_id.as_str())
    );
    assert!(ids[&f.files[2].media.media_id].is_none());
    assert_eq!(
        frozen.approved.plan.settings["transcript_ids"],
        serde_json::to_value(ids).unwrap()
    );
    assert_eq!(
        f.service
            .approved_transcript_ids(&f.draft.review_id, 2)
            .unwrap()
            .as_ref(),
        Some(ids)
    );
    let alternate = frozen
        .media
        .iter()
        .find(|medium| medium.media.media_id == f.alternate.media_id)
        .unwrap();
    let FrozenTranscriptSelection::Selected(track) = &alternate.transcript else {
        panic!("missing selected track");
    };
    assert_ne!(track.transcript_id, newer.transcript_id);
    assert_eq!(track.transcript_id, f.alternate.transcript_id);
    assert_eq!(track.revision, 0);
    assert_eq!(track.state, "complete");
    assert_eq!(track.media_offset_ms, Some(14));
    assert_eq!(track.segments[0].text, "Caption");
    assert_eq!(alternate.container_origin, Some(origin()));
    assert_eq!(alternate.plan_offset_ms, Some(0));
    assert!(alternate.continuity.continuous_ranges.is_none());
    assert!(
        alternate.continuity.recording_gaps.as_ref().unwrap()[0]
            .end_ms
            .is_none()
    );
    let empty = frozen
        .media
        .iter()
        .find(|medium| medium.media.media_id == f.files[2].media.media_id)
        .unwrap();
    assert!(matches!(
        empty.transcript,
        FrozenTranscriptSelection::NoSelectedTrack
    ));
}

#[test]
fn approval_rejects_conflicting_primary_selection() {
    let f = ExportFixture::new(true);
    assert_eq!(
        f.service.revise(&f.approve).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        f.service.review_state(&f.draft.review_id).unwrap().revision,
        1
    );
}

#[test]
fn export_checks_project_membership_and_uses_only_that_projects_confirmed_rebind() {
    let f = ExportFixture::new(false);
    f.service.revise(&f.approve).unwrap();
    let identity = f.reserve();
    let other = f
        .service
        .create_project(
            &rev("second-project", 0),
            "other",
            std::slice::from_ref(&f.primary.media_id),
        )
        .unwrap();
    assert_eq!(
        f.service
            .frozen_export_input(&identity, &other.project_id)
            .err()
            .unwrap()
            .code,
        ErrorCode::NotFound
    );

    let replacement = f.fixture.root.path().join("replacement.ts");
    fs::write(&replacement, BYTES).unwrap();
    let mut binding = ProjectRebind {
        project_id: other.project_id,
        media_id: f.primary.media_id.clone(),
        readonly_ref: "approved-file".into(),
        sha256: f.files[0].media.sha256.clone(),
    };
    f.service
        .rebind_project_media(&rev("rebind-other", 1), &binding)
        .unwrap();
    fs::remove_file(
        f.fixture
            .store()
            .storage_directory()
            .join(&f.files[0].destination_relative_path),
    )
    .unwrap();
    assert_eq!(
        f.frozen(&identity).err().unwrap().code,
        ErrorCode::VerificationFailed
    );
    binding.project_id = f.project.project_id.clone();
    f.service
        .rebind_project_media(&rev("rebind-current", 1), &binding)
        .unwrap();
    assert!(f.frozen(&identity).is_ok());
}

#[test]
fn export_retains_held_source_and_rejects_a_replaced_path() {
    let f = ExportFixture::new(false);
    f.service.revise(&f.approve).unwrap();
    let identity = f.reserve();
    let frozen = f.frozen(&identity).unwrap();
    let source = f
        .fixture
        .store()
        .storage_directory()
        .join(&f.files[0].destination_relative_path);
    fs::remove_file(&source).unwrap();
    fs::write(&source, b"replaced media").unwrap();
    let original = frozen
        .media
        .iter()
        .find(|medium| medium.media.media_id == f.primary.media_id)
        .unwrap();
    assert_eq!(fs::read(original.readonly.readonly_path()).unwrap(), BYTES);
    assert_eq!(
        f.frozen(&identity).err().unwrap().code,
        ErrorCode::VerificationFailed
    );
}

#[test]
fn export_never_substitutes_another_medium_with_identical_bytes() {
    let f = ExportFixture::new(false);
    f.service.revise(&f.approve).unwrap();
    let identity = f.reserve();
    let frozen = f.frozen(&identity).unwrap();
    assert_eq!(frozen.media.len(), 3);
    assert!(
        frozen
            .media
            .iter()
            .all(|medium| medium.media.sha256 == f.files[0].media.sha256)
    );
    let store = f.fixture.store();
    fs::remove_file(
        store
            .storage_directory()
            .join(&f.files[0].destination_relative_path),
    )
    .unwrap();
    assert_eq!(
        fs::read(
            store
                .storage_directory()
                .join(&f.files[1].destination_relative_path)
        )
        .unwrap(),
        BYTES
    );
    assert_eq!(
        f.frozen(&identity).err().unwrap().code,
        ErrorCode::VerificationFailed
    );
}
