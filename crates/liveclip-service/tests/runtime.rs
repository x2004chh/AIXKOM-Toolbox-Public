use liveclip_service::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Duration;
use tempfile::{TempDir, tempdir};

const LEASE: Duration = Duration::from_millis(100);
const BYTES: &[u8] = b"verified sealed bytes";

struct TestClock(AtomicI64);
impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct DropWake(AtomicUsize);
impl EventWake for DropWake {
    fn wake(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

struct Ownership {
    status: Arc<AtomicU8>,
    held: Arc<AtomicBool>,
    checked: Arc<AtomicUsize>,
}

struct Guard {
    status: Arc<AtomicU8>,
    held: Arc<AtomicBool>,
    checked: Arc<AtomicUsize>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.held.store(false, Ordering::SeqCst);
    }
}

impl WriterGuard for Guard {
    fn previous_owner_status(&self, _: &TaskFence) -> TaskResult<PreviousOwnerStatus> {
        self.checked.fetch_add(1, Ordering::SeqCst);
        Ok(match self.status.load(Ordering::SeqCst) {
            1 => PreviousOwnerStatus::Active,
            2 => PreviousOwnerStatus::Reclaimed,
            _ => PreviousOwnerStatus::Unverified,
        })
    }
}

impl WriterOwnershipPort for Ownership {
    fn acquire(&self, _: &WriteScope) -> TaskResult<Box<dyn WriterGuard>> {
        assert!(!self.held.swap(true, Ordering::SeqCst));
        Ok(Box::new(Guard {
            status: self.status.clone(),
            held: self.held.clone(),
            checked: self.checked.clone(),
        }))
    }
}

struct Fixture {
    root: TempDir,
    clock: Arc<TestClock>,
    wake: Arc<DropWake>,
    ownership: Arc<Ownership>,
}

impl Fixture {
    fn new() -> Self {
        Self {
            root: tempdir().unwrap(),
            clock: Arc::new(TestClock(AtomicI64::new(1000))),
            wake: Arc::new(DropWake(AtomicUsize::new(0))),
            ownership: Arc::new(Ownership {
                status: Arc::new(AtomicU8::new(2)),
                held: Arc::new(AtomicBool::new(false)),
                checked: Arc::new(AtomicUsize::new(0)),
            }),
        }
    }
    fn store(&self) -> LiveclipStore {
        LiveclipStore::open(self.root.path()).unwrap()
    }
    fn service(&self) -> LiveclipService {
        LiveclipService::new(
            self.store(),
            self.clock.clone(),
            self.wake.clone(),
            self.ownership.clone(),
        )
    }
    fn expire(&self) {
        self.clock.0.fetch_add(101, Ordering::SeqCst);
    }
}

fn request(kind: TaskKind, id: &str) -> TaskSubmission {
    TaskSubmission {
        request_id: id.into(),
        kind,
        input_version: 1,
        input: json!({"value":id}),
        max_attempts: 3,
    }
}

fn rev(id: &str, expected_revision: u64) -> RevisionRequest {
    RevisionRequest {
        request_id: id.into(),
        expected_revision,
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

fn broadcast(room: &MonitorRoom, id: &str, request_id: &str) -> BroadcastClaim {
    BroadcastClaim {
        room_id: room.room_id.clone(),
        identity: BroadcastIdentity::ProviderStable(id.into()),
        recording_task: request(TaskKind::Recording, request_id),
    }
}

fn recording(service: &LiveclipService) -> (SubmissionReceipt, ClaimedTask, RecordingView) {
    let room = monitor(service);
    let receipt = service
        .claim_broadcast(&broadcast(&room, "broadcast", "recording"))
        .unwrap();
    let claim = service.claim("worker-old", LEASE).unwrap().unwrap();
    let view = service.snapshot().unwrap().recordings.remove(0);
    (receipt, claim, view)
}

fn closed_segment(store: &LiveclipStore, work: &RecordingWork) -> ClosedSegment {
    let staging = format!(
        "{}/attempt-{}-segment-0.pending",
        work.relative_dir, work.view.attempt
    );
    let final_path = format!(
        "{}/attempt-{}-segment-0.ts",
        work.relative_dir, work.view.attempt
    );
    fs::create_dir_all(store.storage_directory().join(&work.relative_dir)).unwrap();
    fs::write(store.storage_directory().join(&staging), BYTES).unwrap();
    ClosedSegment {
        segment: 0,
        staged_relative_path: staging,
        destination_relative_path: final_path,
        media: VerifiedMedia {
            media_id: "media-1".into(),
            sha256: format!("{:x}", Sha256::digest(BYTES)),
            file_bytes: BYTES.len() as u64,
            duration_ms: 3000,
            streams: json!({"video":true}),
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

fn prepared_fixture(closed: &ClosedSegment, work: &RecordingWork) -> Publication {
    Publication::Segment(Box::new(SegmentPublication {
        recording_id: work.view.recording_id.clone(),
        attempt: work.view.attempt,
        segment: closed.segment,
        staging_relative_path: closed.staged_relative_path.clone(),
        destination_relative_path: closed.destination_relative_path.clone(),
        metadata: SegmentMetadata {
            media_id: closed.media.media_id.clone(),
            sha256: closed.media.sha256.clone(),
            file_bytes: closed.media.file_bytes,
            duration_ms: closed.media.duration_ms,
            streams: closed.media.streams.clone(),
            first_pts: closed.media.first_pts,
            timebase: Some((1, 90000)),
            source_start_ms: None,
            source_time_basis: None,
        },
        dispatch: vec![
            RouteLane {
                lane: "product".into(),
                rule_version_id: None,
                parameters: json!({}),
            }
            .dispatch(&closed.media.media_id),
        ],
    }))
}

fn event_page(read: EventRead) -> EventPage {
    match read {
        EventRead::Page(page) => page,
        EventRead::Rebuild(hint) => panic!("unexpected rebuild: {hint:?}"),
    }
}

#[test]
fn concurrent_same_request_executes_once() {
    let fixture = Fixture::new();
    let services = (0..6).map(|_| fixture.service()).collect::<Vec<_>>();
    let start = Arc::new(Barrier::new(services.len()));
    let count = Arc::new(AtomicUsize::new(0));
    let threads = services
        .into_iter()
        .enumerate()
        .map(|(idx, service)| {
            let start = start.clone();
            let count = count.clone();
            thread::spawn(move || {
                start.wait();
                let result = service.submit(&request(TaskKind::Rules, "same")).unwrap();
                if let Some(claim) = service.claim(&format!("owner-{idx}"), LEASE).unwrap() {
                    count.fetch_add(1, Ordering::SeqCst);
                    service
                        .finish(&claim.lease.identity, &TaskFinish::Succeeded)
                        .unwrap();
                }
                result
            })
        })
        .collect::<Vec<_>>();
    let receipts = threads
        .into_iter()
        .map(|worker| worker.join().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(receipts.iter().filter(|receipt| receipt.created).count(), 1);
    assert!(
        receipts
            .iter()
            .all(|receipt| receipt.task_id == receipts[0].task_id)
    );
    assert_eq!(
        fixture.service().task(&receipts[0].task_id).unwrap().state,
        TaskState::Succeeded
    );
    let mut conflict = request(TaskKind::Rules, "same");
    conflict.input = Value::Null;
    assert_eq!(
        fixture.service().submit(&conflict).unwrap_err().code,
        ErrorCode::RequestConflict
    );
}

#[test]
fn broadcast_claim_is_atomic_with_task_and_retry_keeps_its_identity() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let room = monitor(&service);
    let claim = broadcast(&room, "session-a", "claim");
    let before = service.snapshot().unwrap().cursor;
    let first = service.claim_broadcast(&claim).unwrap();
    let replay = fixture
        .service()
        .claim_broadcast(&broadcast(&room, "session-a", "different-discovery"))
        .unwrap();
    assert_eq!(first.task_id, replay.task_id);
    assert!(!replay.created);
    assert_eq!(
        service.task(&first.task_id).unwrap().state,
        TaskState::Queued
    );
    assert_eq!(
        service
            .claim_broadcast(&broadcast(&room, "session-b", "claim"))
            .unwrap_err()
            .code,
        ErrorCode::RequestConflict
    );
    let page = event_page(service.events(&before, 10).unwrap());
    assert_eq!(page.events.len(), 1);
    assert_eq!(page.events[0].job_id, first.task_id);
    let snapshot = service.snapshot().unwrap();
    assert_eq!(snapshot.recordings.len(), 1);
    assert_eq!(snapshot.recordings[0].broadcast_id, "session-a");
}

#[test]
fn sealed_registration_dispatch_and_events_are_atomic() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let (_, claim, recording) = recording(&service);
    let lease = &claim.lease.identity;
    let store = fixture.store();
    let work = store.recording_work(lease, fixture.clock.now_ms()).unwrap();
    let segment = closed_segment(&store, &work);
    service
        .stop_recording(&recording.recording_id, StopMode::SaveAndDispatch)
        .unwrap();
    let before = service.snapshot().unwrap().cursor;
    let receipt = service.publish_segment(lease, &segment).unwrap();
    assert_eq!(receipt.downstream.len(), 1);
    assert_eq!(
        service.task(&receipt.downstream[0].task_id).unwrap().kind,
        TaskKind::Transcribe
    );
    assert_eq!(
        service.media(10, None).unwrap()[0].media_id,
        receipt.media_id
    );
    assert!(service.media(10, None).unwrap()[0].sealed);
    let page = event_page(service.events(&before, 10).unwrap());
    assert_eq!(page.events.len(), 2);
    assert_eq!(page.events[1].kind, "file_publication");
    assert_eq!(page.events[0].job_id, receipt.downstream[0].task_id);
    assert_eq!(
        fs::read(
            store
                .storage_directory()
                .join(segment.destination_relative_path)
        )
        .unwrap(),
        BYTES
    );
}

#[test]
fn dispatch_failure_rolls_back_sealed_row_and_event() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let (_, claim, _) = recording(&service);
    let store = fixture.store();
    let work = store
        .recording_work(&claim.lease.identity, fixture.clock.now_ms())
        .unwrap();
    let closed = closed_segment(&store, &work);
    let Publication::Segment(mut publication) = prepared_fixture(&closed, &work) else {
        unreachable!()
    };
    publication.dispatch[0].rule_version_id = Some("missing-rule".into());
    let intent = store
        .prepare_intent(
            &claim.lease.identity,
            &Publication::Segment(publication),
            fixture.clock.now_ms(),
        )
        .unwrap();
    let initial = service.snapshot().unwrap().cursor;
    assert!(
        store
            .finalize_intent(
                &claim.lease.identity,
                &intent.intent_id,
                IntentState::Published,
                fixture.clock.now_ms()
            )
            .is_err()
    );
    assert!(service.media(10, None).unwrap().is_empty());
    assert_eq!(service.snapshot().unwrap().cursor, initial);
    assert_eq!(
        store.pending_intents(&claim.lease.identity).unwrap().len(),
        1
    );
}

#[test]
fn event_pages_cover_contiguous_sequences_and_rebuild_invalid_cursors() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let initial = service.snapshot().unwrap().cursor;
    for n in 0..7 {
        service
            .submit(&request(TaskKind::Rules, &format!("request-{n}")))
            .unwrap();
    }
    let mut cursor = initial.clone();
    let mut sequences = Vec::new();
    for _ in 0..4 {
        let page = event_page(service.events(&cursor, 2).unwrap());
        assert_eq!(page.high_watermark, 7);
        sequences.extend(page.events.iter().map(|event| event.sequence));
        cursor = page.next_cursor;
    }
    assert_eq!(sequences, (1..=7).collect::<Vec<_>>());
    assert_eq!(
        event_page(service.events(&cursor, 2).unwrap()).next_cursor,
        cursor
    );
    fixture.store().prune_events(3).unwrap();
    let mut expired = initial.clone();
    let future = EventCursor {
        sequence: 99,
        ..initial.clone()
    };
    let wrong = EventCursor {
        database_generation: "other".into(),
        sequence: 4,
    };
    for (cursor, reason) in [
        (initial, RebuildReason::Expired),
        (future, RebuildReason::Future),
        (wrong, RebuildReason::DatabaseGenerationMismatch),
    ] {
        let EventRead::Rebuild(hint) = service.events(&cursor, 2).unwrap() else {
            panic!("expected rebuild")
        };
        assert_eq!(hint.reason, reason);
        assert_eq!((hint.floor, hint.high_watermark), (3, 7));
    }
    expired.sequence = 3;
    assert_eq!(
        event_page(service.events(&expired, 2).unwrap()).events[0].sequence,
        4
    );
}

#[test]
fn polling_catches_up_when_every_wake_is_dropped() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let initial = service.snapshot().unwrap().cursor;
    let mut follower = EventFollower::new(Duration::from_millis(50)).unwrap();
    let page = event_page(
        follower
            .read_if_due(&service, &initial, 1, 1000, false)
            .unwrap()
            .unwrap(),
    );
    assert!(page.events.is_empty());
    service
        .submit(&request(TaskKind::Monitor, "poll-missed"))
        .unwrap();
    assert_eq!(fixture.wake.0.load(Ordering::SeqCst), 1);
    assert!(
        follower
            .read_if_due(&service, &initial, 1, 1049, false)
            .unwrap()
            .is_none()
    );
    let page = event_page(
        follower
            .read_if_due(&service, &initial, 1, 1050, false)
            .unwrap()
            .unwrap(),
    );
    assert_eq!(page.next_cursor.sequence, 1);
    assert_eq!(page.events[0].kind, "queued");
}

#[test]
fn expired_writer_requires_owner_confirmation_and_old_fence_cannot_finish_or_publish() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let (_, old, _) = recording(&service);
    let identity = &old.lease.identity;
    let store = fixture.store();
    let work = store
        .recording_work(identity, fixture.clock.now_ms())
        .unwrap();
    let segment = closed_segment(&store, &work);
    fixture.expire();
    assert_eq!(
        service
            .finish(identity, &TaskFinish::Succeeded)
            .unwrap_err()
            .code,
        ErrorCode::LeaseExpired
    );
    assert_eq!(
        service
            .publish_segment(identity, &segment)
            .unwrap_err()
            .code,
        ErrorCode::LeaseExpired
    );
    for state in [1, 0] {
        fixture.ownership.status.store(state, Ordering::SeqCst);
        assert!(service.recover_expired().unwrap().is_empty());
        assert!(service.claim("worker-new", LEASE).unwrap().is_none());
    }
    fixture.ownership.status.store(2, Ordering::SeqCst);
    assert_eq!(service.recover_expired().unwrap().len(), 1);
    let new = service.claim("worker-new", LEASE).unwrap().unwrap();
    assert_ne!(new.lease.identity.fence, identity.fence);
    assert_eq!(new.lease.identity.generation, identity.generation + 1);
    assert_eq!(
        service
            .finish(identity, &TaskFinish::Succeeded)
            .unwrap_err()
            .code,
        ErrorCode::StaleFence
    );
    assert_eq!(
        service
            .publish_segment(identity, &segment)
            .unwrap_err()
            .code,
        ErrorCode::StaleFence
    );
    assert_eq!(fixture.ownership.checked.load(Ordering::SeqCst), 3);
    assert!(
        !store
            .storage_directory()
            .join(segment.destination_relative_path)
            .exists()
    );
}

#[derive(Clone, Copy)]
enum CrashPoint {
    AfterIntent,
    BeforePromotion,
    AfterPromotion,
}

fn crash_recovery(point: CrashPoint) {
    let fixture = Fixture::new();
    let service = fixture.service();
    let (_, claimed, _) = recording(&service);
    let identity = &claimed.lease.identity;
    let store = fixture.store();
    let work = store
        .recording_work(identity, fixture.clock.now_ms())
        .unwrap();
    let closed = closed_segment(&store, &work);
    let staging = store.storage_directory().join(&closed.staged_relative_path);
    let destination = store
        .storage_directory()
        .join(&closed.destination_relative_path);
    store
        .prepare_intent(
            identity,
            &prepared_fixture(&closed, &work),
            fixture.clock.now_ms(),
        )
        .unwrap();
    if !matches!(point, CrashPoint::AfterIntent) {
        fs::File::options()
            .write(true)
            .open(&staging)
            .unwrap()
            .sync_all()
            .unwrap();
    }
    if matches!(point, CrashPoint::AfterPromotion) {
        fs::hard_link(&staging, &destination).unwrap();
    }
    drop(service);
    drop(store);
    fixture.expire();
    let restarted = fixture.service();
    assert_eq!(restarted.recover_expired().unwrap().len(), 1);
    assert!(restarted.recover_expired().unwrap().is_empty());
    let rows = restarted.media(10, None).unwrap();
    assert_eq!(rows.len(), 1);
    let published = matches!(point, CrashPoint::AfterPromotion);
    assert_eq!(rows[0].sealed, published);
    assert_eq!(destination.exists(), published);
    assert!(staging.exists());
    let snapshot = restarted.snapshot().unwrap();
    assert_eq!(
        snapshot
            .active_tasks
            .iter()
            .filter(|task| task.kind == TaskKind::Transcribe)
            .count(),
        usize::from(published)
    );
}

#[test]
fn crash_after_intent_preserves_partial() {
    crash_recovery(CrashPoint::AfterIntent);
}
#[test]
fn crash_before_promotion_preserves_partial() {
    crash_recovery(CrashPoint::BeforePromotion);
}
#[test]
fn crash_after_promotion_finishes_ledger_and_dispatch() {
    crash_recovery(CrashPoint::AfterPromotion);
}

#[test]
fn recording_takes_priority_and_low_priority_yields_at_checkpoint() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let room = monitor(&service);
    let export = service
        .submit(&request(TaskKind::Export, "export"))
        .unwrap();
    let low = service.claim("exporter", LEASE).unwrap().unwrap();
    assert_eq!(low.lease.identity.task_id, export.task_id);
    service
        .submit(&request(TaskKind::Transcribe, "asr"))
        .unwrap();
    let recording = service
        .claim_broadcast(&broadcast(&room, "live", "record-now"))
        .unwrap();
    let checkpoint = Checkpoint {
        version: 1,
        position: json!({"completed":1}),
    };
    assert_eq!(
        service
            .checkpoint(&low.lease.identity, &checkpoint)
            .unwrap(),
        CheckpointDecision::Yield
    );
    let running = service.claim("capture", LEASE).unwrap().unwrap();
    assert_eq!(running.lease.identity.task_id, recording.task_id);
    service
        .finish(&low.lease.identity, &TaskFinish::Yielded)
        .unwrap();
    assert!(service.claim("other", LEASE).unwrap().is_none());
    service
        .finish(&running.lease.identity, &TaskFinish::Succeeded)
        .unwrap();
    let next = service.claim("asr", LEASE).unwrap().unwrap();
    assert_eq!(next.request.kind, TaskKind::Transcribe);
    assert_eq!(
        service.task(&export.task_id).unwrap().checkpoint,
        Some(checkpoint)
    );
}

#[test]
fn drain_freezes_ingress_and_preserves_checkpoint() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let receipt = service
        .submit(&request(TaskKind::Transcribe, "asr"))
        .unwrap();
    let work = service.claim("asr", LEASE).unwrap().unwrap();
    assert!(!service.begin_drain().unwrap().complete);
    assert_eq!(
        service
            .submit(&request(TaskKind::Rules, "late"))
            .unwrap_err()
            .code,
        ErrorCode::ShuttingDown
    );
    assert!(service.claim("other", LEASE).unwrap().is_none());
    let point = Checkpoint {
        version: 1,
        position: json!({"window":3}),
    };
    assert_eq!(
        service.checkpoint(&work.lease.identity, &point).unwrap(),
        CheckpointDecision::Drain
    );
    service
        .finish(&work.lease.identity, &TaskFinish::Yielded)
        .unwrap();
    assert!(service.drain_progress().unwrap().complete);
    assert_eq!(
        service.task(&receipt.task_id).unwrap().checkpoint,
        Some(point)
    );
}

fn sealed_recording(service: &LiveclipService, fixture: &Fixture) -> (String, VerifiedMedia) {
    let (receipt, claim, _) = recording(service);
    let store = fixture.store();
    let work = store
        .recording_work(&claim.lease.identity, fixture.clock.now_ms())
        .unwrap();
    let closed = closed_segment(&store, &work);
    service
        .publish_segment(&claim.lease.identity, &closed)
        .unwrap();
    service
        .finish(&claim.lease.identity, &TaskFinish::Succeeded)
        .unwrap();
    (receipt.task_id, closed.media)
}

struct LocalReference(std::path::PathBuf);
impl MediaReferencePort for LocalReference {
    fn resolve_readonly(&self, reference: &str) -> TaskResult<std::path::PathBuf> {
        assert_eq!(reference, "approved-file");
        Ok(self.0.clone())
    }
}

#[test]
fn management_cas_and_historical_inputs_survive_edits() {
    let fixture = Fixture::new();
    let replacement = fixture.root.path().join("replacement.ts");
    fs::write(&replacement, b"wrong").unwrap();
    let service = fixture
        .service()
        .with_media_references(Arc::new(LocalReference(replacement.clone())));
    let (task_id, media) = sealed_recording(&service, &fixture);
    let project = service
        .create_project(
            &rev("create-project", 0),
            "review",
            std::slice::from_ref(&media.media_id),
        )
        .unwrap();
    let binding = ProjectRebind {
        project_id: project.project_id.clone(),
        media_id: media.media_id.clone(),
        readonly_ref: "approved-file".into(),
        sha256: media.sha256.clone(),
    };
    assert_eq!(
        service
            .rebind_project_media(&rev("rebind", 1), &binding)
            .unwrap_err()
            .code,
        ErrorCode::VerificationFailed
    );
    fs::write(replacement, BYTES).unwrap();
    let rebound = service
        .rebind_project_media(&rev("rebind", 1), &binding)
        .unwrap();
    assert_eq!(rebound.revision, 2);
    assert_eq!(service.open_project(&project.project_id).unwrap(), rebound);
    let raw = service
        .import_srt(
            &rev("import-srt", 0),
            &media.media_id,
            "1\r\n00:00:00,100 --> 00:00:02,000\r\n商品字幕\r\n",
        )
        .unwrap();
    let edited = service
        .edit_transcript(
            &rev("edit-cue", 0),
            &raw.transcript_id,
            &[TranscriptSegment {
                segment_id: "edit-1".into(),
                time: TimeSpan {
                    start_ms: 100,
                    end_ms: 2000,
                },
                text: "人工校订".into(),
                raw_segment_ids: vec!["srt:1".into()],
            }],
        )
        .unwrap();
    assert_eq!(edited.revision, 1);
    assert_eq!(
        edited.parent_transcript_id.as_deref(),
        Some(raw.transcript_id.as_str())
    );
    let tracks = service.transcripts(&media.media_id).unwrap();
    assert_eq!(tracks[0], raw);
    let rule = service
        .write_rule_version(
            &rev("new-rule", 0),
            &RulePackChange::Import {
                display_name: "fixture rules".into(),
                rules: json!({"terms":["old"]}),
                source: "fixture".into(),
            },
        )
        .unwrap();
    let second = service
        .write_rule_version(
            &rev("edit-rule", 1),
            &RulePackChange::NewVersion {
                pack_id: rule.pack_id.clone(),
                rules: json!({"terms":["changed"]}),
            },
        )
        .unwrap();
    let restore = RulePackChange::Restore {
        pack_id: rule.pack_id.clone(),
        rule_version_id: rule.rule_version_id.clone(),
    };
    let third = service
        .write_rule_version(&rev("restore", second.version), &restore)
        .unwrap();
    assert_eq!(third.version, 3);
    assert_eq!(third.sha256, rule.sha256);
    assert_eq!(
        service
            .write_rule_version(&rev("restore", second.version), &restore)
            .unwrap(),
        third
    );
    let draft = service
        .create_review_draft(
            &rev("create-review", 0),
            &ReviewDraft {
                task_id: task_id.clone(),
                project_id: project.project_id,
                media_id: media.media_id.clone(),
                transcript_id: edited.transcript_id,
                rule_version_id: third.rule_version_id,
                plan: ReviewPlan {
                    version: 1,
                    segments: vec![PlanSegment {
                        media_id: media.media_id,
                        media_sha256: media.sha256,
                        source: TimeSpan {
                            start_ms: 100,
                            end_ms: 1800,
                        },
                    }],
                    settings: json!({}),
                },
                operator_id: "reviewer".into(),
                evidence_segment_ids: vec!["edit-1".into()],
            },
        )
        .unwrap();
    let update = ReviewUpdate {
        task_id,
        review_id: draft.review_id.clone(),
        expected_revision: 1,
        operator_id: "reviewer".into(),
        change: ReviewChange::Approve,
        evidence_segment_ids: vec!["edit-1".into()],
        reason: "verified".into(),
    };
    let timer = Arc::new(Barrier::new(2));
    let workers = ["approve-a", "approve-b"]
        .into_iter()
        .map(|name| {
            let service = fixture.service();
            let update = update.clone();
            let timer = timer.clone();
            thread::spawn(move || {
                timer.wait();
                (name, service.revise_review(&rev(name, 1), &update))
            })
        })
        .collect::<Vec<_>>();
    let approvals = workers
        .into_iter()
        .map(|worker| worker.join().unwrap())
        .collect::<Vec<_>>();
    let (winner, result) = approvals.iter().find(|(_, result)| result.is_ok()).unwrap();
    let approval = result.as_ref().unwrap();
    assert_eq!(approval.revision, 2);
    assert_eq!(approval.state, ReviewState::Approved);
    let (_, loser) = approvals
        .iter()
        .find(|(_, result)| result.is_err())
        .unwrap();
    assert_eq!(
        loser.as_ref().unwrap_err().code,
        ErrorCode::RevisionConflict
    );
    assert_eq!(
        &service.revise_review(&rev(winner, 1), &update).unwrap(),
        approval
    );
    let approved_plan = service.approved_plan(&draft.review_id, 2).unwrap();
    let mut diagnostic_input = rules_report_input();
    diagnostic_input.media.media_id = approved_plan.plan.segments[0].media_id.clone();
    diagnostic_input.media.sha256 = approved_plan.plan.segments[0].media_sha256.clone();
    diagnostic_input.transcript_id = approved_plan.transcript_id.clone();
    diagnostic_input.transcript_revision = edited.revision;
    diagnostic_input.segments = serde_json::from_value(edited.segments.unwrap()).unwrap();
    diagnostic_input.rules = RuleVersion {
        rule_version_id: approved_plan.rule_version_id.clone(),
        pack_id: third.pack_id,
        version: third.version,
        sha256: third.sha256,
        canonical_rules: third.canonical_rules,
    };
    service
        .submit(&request(TaskKind::Rules, "approved-review-diagnostic"))
        .unwrap();
    let work = service.claim("rules", LEASE).unwrap().unwrap();
    service
        .run_rules_report(
            &work.lease.identity,
            &diagnostic_input,
            &WithDiagnostics { mismatch: false },
        )
        .unwrap();
    assert_eq!(&service.review_state(&draft.review_id).unwrap(), approval);
    assert_eq!(
        service.approved_plan(&draft.review_id, 2).unwrap(),
        approved_plan
    );

    let submission = ExportSubmission {
        review_id: draft.review_id.clone(),
        review_revision: 2,
        destination_key: "approved-destination".into(),
    };
    let export = service
        .submit_export(&rev("export-approved", 2), &submission)
        .unwrap();
    assert_eq!(
        service.export_receipt(&export.task_id).unwrap().state,
        "reserved"
    );
    let replay = service
        .submit_export(&rev("export-approved", 2), &submission)
        .unwrap();
    assert_eq!(replay.task_id, export.task_id);
    assert!(!replay.created);
    assert_eq!(
        service
            .approved_plan(&draft.review_id, 2)
            .unwrap()
            .plan_sha256,
        service.export_receipt(&export.task_id).unwrap().plan_sha256
    );
    let runner = fixture
        .service()
        .with_export_directories(Arc::new(TestDirectories {
            root: fixture.root.path().to_path_buf(),
        }));
    let job = runner.claim("export-worker", LEASE).unwrap().unwrap();
    assert_eq!(job.lease.identity.task_id, export.task_id);
    let settled = runner
        .run_export(&job.lease.identity, &TestExporter, LEASE)
        .unwrap();
    assert_eq!(settled.state, "published");
    assert_eq!(settled.items.len(), 3);
    assert!(
        settled
            .items
            .iter()
            .all(|item| item.state == "published" && item.sha256.is_some())
    );
    assert_eq!(runner.export_receipt(&export.task_id).unwrap(), settled);
    assert_eq!(
        runner.task(&export.task_id).unwrap().state,
        TaskState::Succeeded
    );
}

#[test]
fn monitor_removal_and_legacy_confirmation_are_idempotent() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let room = monitor(&service);
    let removed = service
        .mutate_room(
            &rev("remove", room.revision),
            &MonitorChange::Remove {
                room_id: room.room_id.clone(),
            },
        )
        .unwrap();
    assert!(removed.removed);
    assert!(service.rooms(false).unwrap().is_empty());
    assert_eq!(service.rooms(true).unwrap(), vec![removed]);
    assert_eq!(
        service
            .claim_broadcast(&broadcast(&room, "old", "never"))
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    let preview = LegacyPreview {
        workspace_id: "legacy-stable-identity".into(),
        snapshot_sha256: "c".repeat(64),
        records: vec![LegacyRecord {
            source_kind: "rule".into(),
            source_key: "one".into(),
            source_version: "1".into(),
            content_sha256: "d".repeat(64),
            compatibility: LegacyCompatibility::Unsupported,
            sanitized_payload: json!({}),
            isolation_reason: Some("fixture".into()),
            missing_refs: Vec::new(),
        }],
    };
    assert_eq!(
        service
            .submit_import("confirm", &preview, &[1])
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    let receipt = service.submit_import("confirm", &preview, &[0, 0]).unwrap();
    let replay = service.submit_import("confirm", &preview, &[0]).unwrap();
    assert_eq!(receipt.task_id, replay.task_id);
    assert_eq!(
        service.import_batch(&receipt.task_id).unwrap().state,
        "confirmed"
    );
}

struct SpeechFixture(AtomicUsize);
impl SpeechPort for SpeechFixture {
    fn transcribe_window(
        &self,
        _: &AsrInput,
        path: &std::path::Path,
        window: &AsrWindow,
        _: &dyn JobControl,
    ) -> TaskResult<WindowOutput> {
        assert_eq!(fs::read(path).unwrap(), BYTES);
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(WindowOutput::Segments {
            segments: vec![TranscriptSegment {
                segment_id: "cue".into(),
                time: TimeSpan {
                    start_ms: window.core.start_ms,
                    end_ms: window.core.end_ms,
                },
                text: "夹具".into(),
                raw_segment_ids: Vec::new(),
            }],
            engine_result: json!({"window":window.number}),
        })
    }
}

#[test]
fn speech_windows_are_durable_and_completed_cache_is_reused() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let (_, media) = sealed_recording(&service, &fixture);
    let input = AsrInput {
        media,
        cache_key: "a".repeat(64),
        engine_build: "fixture".into(),
        model_sha256: "b".repeat(64),
        language: Some("zh".into()),
        decode_parameters: json!({}),
        window_strategy_version: 1,
        decode_spec_version: 1,
        transcript_schema_version: 1,
    };
    let windows = [
        AsrWindow {
            number: 0,
            decode: TimeSpan {
                start_ms: 0,
                end_ms: 1700,
            },
            core: TimeSpan {
                start_ms: 0,
                end_ms: 1500,
            },
        },
        AsrWindow {
            number: 1,
            decode: TimeSpan {
                start_ms: 1300,
                end_ms: 3000,
            },
            core: TimeSpan {
                start_ms: 1500,
                end_ms: 3000,
            },
        },
    ];
    let fake = SpeechFixture(AtomicUsize::new(0));
    service
        .submit(&request(TaskKind::Transcribe, "asr-1"))
        .unwrap();
    let first = service.claim("speaker", LEASE).unwrap().unwrap();
    let first = service
        .run_transcription(&first.lease.identity, &input, &windows, &fake, LEASE)
        .unwrap();
    let restarted = fixture.service();
    restarted
        .submit(&request(TaskKind::Transcribe, "asr-replay"))
        .unwrap();
    let another = restarted.claim("speaker", LEASE).unwrap().unwrap();
    let replay = restarted
        .run_transcription(&another.lease.identity, &input, &windows, &fake, LEASE)
        .unwrap();
    assert_eq!(first, replay);
    assert_eq!(fake.0.load(Ordering::SeqCst), 2);
    let track = restarted
        .transcripts(&input.media.media_id)
        .unwrap()
        .remove(0);
    assert_eq!(track.state, "complete");
    assert_eq!(track.segments.unwrap().as_array().unwrap().len(), 2);
}

struct TestDirectories {
    root: std::path::PathBuf,
}

impl TestDirectories {
    fn fingerprint(dir: &std::path::Path, items: &[CheckedExportItem]) -> FileFingerprint {
        let mut combined = Sha256::new();
        let mut file_bytes = 0;
        for item in items {
            let bytes = fs::read(dir.join(&item.relative_path)).unwrap();
            assert_eq!(item.sha256, format!("{:x}", Sha256::digest(&bytes)));
            assert_eq!(item.file_bytes, bytes.len() as u64);
            combined.update(item.sha256.as_bytes());
            file_bytes += item.file_bytes;
        }
        FileFingerprint {
            sha256: format!("{:x}", combined.finalize()),
            file_bytes,
        }
    }
}

impl ExportDirectoryPort for TestDirectories {
    fn allocate_staging(
        &self,
        export_id: &str,
        destination_key: &str,
    ) -> TaskResult<(String, std::path::PathBuf)> {
        assert_eq!(destination_key, "approved-destination");
        let key = format!("{export_id}.stage");
        let dir = self.root.join(&key);
        fs::create_dir(&dir).unwrap();
        Ok((key, dir))
    }

    fn verify_staging(
        &self,
        staging_key: &str,
        items: &[CheckedExportItem],
    ) -> TaskResult<FileFingerprint> {
        Ok(Self::fingerprint(&self.root.join(staging_key), items))
    }

    fn final_fingerprint(
        &self,
        publication: &ExportPublication,
    ) -> TaskResult<Option<FileFingerprint>> {
        let dir = self.root.join(&publication.destination_key);
        Ok(dir
            .exists()
            .then(|| Self::fingerprint(&dir, &publication.items)))
    }

    fn publish_no_replace(&self, publication: &ExportPublication) -> TaskResult<()> {
        let final_dir = self.root.join(&publication.destination_key);
        assert!(!final_dir.exists());
        fs::rename(self.root.join(&publication.staging_key), final_dir).unwrap();
        Ok(())
    }
}

struct TestExporter;
impl ExportPort for TestExporter {
    fn stage(
        &self,
        plan: &ApprovedPlan,
        staging: &ExportStaging,
        control: &dyn JobControl,
    ) -> TaskResult<Vec<VerifiedExportItem>> {
        control.heartbeat()?;
        assert_eq!(plan.review_revision, 2);
        let items = [
            (
                "clip.mp4",
                ExportItemKind::Video,
                b"fixture-video".as_slice(),
            ),
            (
                "clip.srt",
                ExportItemKind::Subtitles,
                b"fixture-words".as_slice(),
            ),
            ("manifest.json", ExportItemKind::Manifest, b"{}".as_slice()),
        ]
        .into_iter()
        .map(|(path, kind, bytes)| {
            fs::write(staging.staging_dir.join(path), bytes).unwrap();
            VerifiedExportItem {
                relative_path: path.into(),
                kind,
                sha256: format!("{:x}", Sha256::digest(bytes)),
                file_bytes: bytes.len() as u64,
                verification: json!({"source":"fixture"}),
            }
        })
        .collect();
        Ok(items)
    }
}

#[test]
fn existing_segment_destination_is_never_replaced_or_adopted() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let (_, claim, _) = recording(&service);
    let store = fixture.store();
    let work = store
        .recording_work(&claim.lease.identity, fixture.clock.now_ms())
        .unwrap();
    let segment = closed_segment(&store, &work);
    let final_path = store
        .storage_directory()
        .join(&segment.destination_relative_path);
    fs::write(&final_path, BYTES).unwrap();
    let error = service
        .publish_segment(&claim.lease.identity, &segment)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::PublicationConflict);
    assert_eq!(fs::read(&final_path).unwrap(), BYTES);
    assert!(service.media(10, None).unwrap().is_empty());
    assert!(
        store
            .pending_intents(&claim.lease.identity)
            .unwrap()
            .is_empty()
    );
}

fn rules_report_input() -> RulesInput {
    RulesInput {
        media: VerifiedMedia {
            media_id: "sealed-1".into(),
            sha256: "a".repeat(64),
            file_bytes: 1,
            duration_ms: 3000,
            streams: json!({"audio": true}),
            first_pts: None,
            timebase: None,
            source_start_ms: None,
            source_time_basis: None,
        },
        transcript_id: "immutable-transcript-2".into(),
        transcript_revision: 2,
        segments: vec![TranscriptSegment {
            segment_id: "source-cue-1".into(),
            time: TimeSpan {
                start_ms: 100,
                end_ms: 600,
            },
            text: "样品".into(),
            raw_segment_ids: Vec::new(),
        }],
        rules: RuleVersion {
            rule_version_id: "rules-version-3".into(),
            pack_id: "rules-pack".into(),
            version: 3,
            sha256: "b".repeat(64),
            canonical_rules: json!({}),
        },
    }
}

struct CandidatesOnly;

impl RulesPort for CandidatesOnly {
    fn evaluate(&self, input: &RulesInput) -> TaskResult<Vec<RuleCandidate>> {
        Ok(vec![RuleCandidate {
            product_key: "sku-1".into(),
            time: input.segments[0].time.clone(),
            evidence_segment_ids: vec![input.segments[0].segment_id.clone()],
            reasons: vec!["fixture".into()],
            conflicts: Vec::new(),
        }])
    }
}

struct WithDiagnostics {
    mismatch: bool,
}

impl RulesPort for WithDiagnostics {
    fn evaluate(&self, input: &RulesInput) -> TaskResult<Vec<RuleCandidate>> {
        CandidatesOnly.evaluate(input)
    }

    fn report(&self, input: &RulesInput) -> TaskResult<RulesReport> {
        let mut report = CandidatesOnly.report(input)?;
        let cue = &input.segments[0];
        report.diagnostics_available = true;
        report.diagnostics = vec![SegmentDiagnostic {
            segment_id: cue.segment_id.clone(),
            time: cue.time.clone(),
            reason: SegmentDiagnosticReason::HardExclude,
            matched_terms: vec!["样品".into()],
        }];
        if self.mismatch {
            report.transcript_revision_id = "different-transcript".into();
        }
        Ok(report)
    }
}

#[test]
fn rules_report_default_uses_evaluate_and_legacy_checkpoint_stays_compatible() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let input = rules_report_input();
    let legacy_result = CandidatesOnly.evaluate(&input).unwrap();
    let fallback = CandidatesOnly.report(&input).unwrap();
    assert_eq!(fallback.candidates, legacy_result);
    assert_eq!(fallback.transcript_revision_id, input.transcript_id);
    assert_eq!(fallback.rule_sha256, input.rules.sha256);
    assert!(!fallback.diagnostics_available);
    assert!(fallback.diagnostics.is_empty());

    let submit = service
        .submit(&request(TaskKind::Rules, "legacy-rule-run"))
        .unwrap();
    let claim = service.claim("rules", LEASE).unwrap().unwrap();
    assert_eq!(
        service
            .run_rules(&claim.lease.identity, &input, &CandidatesOnly)
            .unwrap(),
        legacy_result
    );
    assert_eq!(
        service
            .task(&submit.task_id)
            .unwrap()
            .checkpoint
            .unwrap()
            .position,
        json!(legacy_result)
    );
    assert!(service.rules_report(&submit.task_id).unwrap().is_none());

    let submit = service
        .submit(&request(TaskKind::Rules, "report-fallback"))
        .unwrap();
    let claim = service.claim("rules", LEASE).unwrap().unwrap();
    assert_eq!(
        service
            .run_rules_report(&claim.lease.identity, &input, &CandidatesOnly)
            .unwrap(),
        fallback
    );
    assert_eq!(
        service.rules_report(&submit.task_id).unwrap(),
        Some(fallback)
    );
}

#[test]
fn rules_diagnostics_persist_as_evidence_with_unchanged_candidates() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let input = rules_report_input();
    let submit = service
        .submit(&request(TaskKind::Rules, "diagnostic-run"))
        .unwrap();
    let claim = service.claim("rules", LEASE).unwrap().unwrap();
    let report = service
        .run_rules_report(
            &claim.lease.identity,
            &input,
            &WithDiagnostics { mismatch: false },
        )
        .unwrap();
    assert_eq!(report.candidates, CandidatesOnly.evaluate(&input).unwrap());
    assert!(report.diagnostics_available);
    assert_eq!(report.diagnostics[0].time, input.segments[0].time);
    assert_eq!(json!(report.diagnostics[0].reason), "hard_exclude");
    assert_eq!(report.diagnostics[0].matched_terms, vec!["样品"]);
    let restarted = fixture.service();
    assert_eq!(
        restarted.rules_report(&submit.task_id).unwrap(),
        Some(report)
    );
    assert_eq!(
        restarted.task(&submit.task_id).unwrap().state,
        TaskState::Succeeded
    );
}

#[test]
fn mismatched_and_cancelled_rules_reports_are_never_committed() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let input = rules_report_input();
    let submit = service
        .submit(&request(TaskKind::Rules, "diagnostic-mismatch"))
        .unwrap();
    let claim = service.claim("rules", LEASE).unwrap().unwrap();
    let error = service
        .run_rules_report(
            &claim.lease.identity,
            &input,
            &WithDiagnostics { mismatch: true },
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::VerificationFailed);
    assert_eq!(service.rules_report(&submit.task_id).unwrap(), None);
    assert!(service.task(&submit.task_id).unwrap().checkpoint.is_none());

    service.cancel(&submit.task_id).unwrap();
    let error = service
        .run_rules_report(
            &claim.lease.identity,
            &input,
            &WithDiagnostics { mismatch: false },
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Cancelled);
    let task = service.task(&submit.task_id).unwrap();
    assert_eq!(task.state, TaskState::Cancelled);
    assert!(task.checkpoint.is_none());
}

struct RecoveryAdapter {
    calls: AtomicUsize,
    verify: bool,
    same_file: bool,
}

impl CaptureRecoveryPort for RecoveryAdapter {
    fn verify_staging(
        &self,
        request: &CaptureRecoveryRequest,
    ) -> TaskResult<Vec<VerifiedCaptureStaging>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(request.pending.len(), 1);
        let pending = &request.pending[0];
        assert!(
            pending
                .staging_relative_path
                .starts_with(&request.relative_dir)
        );
        Ok(if self.verify {
            vec![VerifiedCaptureStaging {
                intent_id: pending.intent_id.clone(),
                fingerprint: pending.expected.clone(),
            }]
        } else {
            vec![]
        })
    }

    fn same_file(&self, _: &std::path::Path, _: &std::path::Path) -> TaskResult<bool> {
        Ok(self.same_file)
    }
}

fn recovery_adapter(verify: bool, same_file: bool) -> RecoveryAdapter {
    RecoveryAdapter {
        calls: AtomicUsize::new(0),
        verify,
        same_file,
    }
}

struct PreparedCapture {
    store: LiveclipStore,
    task_id: String,
    fence: TaskFence,
    recording: RecordingView,
    segment: ClosedSegment,
    intent_id: String,
    unknown_tail: std::path::PathBuf,
}

fn recovery_capture(
    fixture: &Fixture,
    service: &LiveclipService,
    attempts: u32,
) -> PreparedCapture {
    let room = monitor(service);
    let mut request = broadcast(&room, "recover", "record-recover");
    request.recording_task.max_attempts = attempts;
    let receipt = service.claim_broadcast(&request).unwrap();
    let work = service.claim("owner-old", LEASE).unwrap().unwrap();
    let store = fixture.store();
    let fence = work.lease.identity;
    let work = store
        .recording_work(&fence, fixture.clock.now_ms())
        .unwrap();
    let closed = closed_segment(&store, &work);
    let Publication::Segment(mut publication) = prepared_fixture(&closed, &work) else {
        unreachable!()
    };
    publication.dispatch.clear();
    let intent = store
        .prepare_intent(
            &fence,
            &Publication::Segment(publication),
            fixture.clock.now_ms(),
        )
        .unwrap();
    let unknown_tail = store
        .storage_directory()
        .join(&work.relative_dir)
        .join("unknown.partial.ts");
    fs::write(&unknown_tail, b"unverified tail").unwrap();
    PreparedCapture {
        store,
        task_id: receipt.task_id,
        fence,
        recording: work.view,
        segment: closed,
        intent_id: intent.intent_id,
        unknown_tail,
    }
}

fn recovery_destination(capture: &PreparedCapture) -> std::path::PathBuf {
    capture
        .store
        .storage_directory()
        .join(&capture.segment.destination_relative_path)
}

#[test]
fn phase3_recovery_promotes_same_intent_only_after_writer_reclaim() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let capture = recovery_capture(&fixture, &service, 3);
    let before = capture.store.pending_intents(&capture.fence).unwrap();
    assert_eq!(before[0].intent_id, capture.intent_id);
    assert!(!recovery_destination(&capture).exists());
    let adapter = recovery_adapter(true, false);
    fixture.expire();
    fixture.ownership.status.store(1, Ordering::SeqCst);
    assert!(service.recover_capture_with(&adapter).unwrap().is_empty());
    assert_eq!(adapter.calls.load(Ordering::SeqCst), 0);
    fixture.ownership.status.store(2, Ordering::SeqCst);
    let restarted = fixture.service();
    assert_eq!(
        restarted.recover_capture_with(&adapter).unwrap()[0].state,
        TaskState::Queued
    );
    assert_eq!(adapter.calls.load(Ordering::SeqCst), 1);
    assert_eq!(fs::read(recovery_destination(&capture)).unwrap(), BYTES);
    assert_eq!(fs::read(capture.unknown_tail).unwrap(), b"unverified tail");
    assert_eq!(
        restarted.media(10, None).unwrap()[0].media_id,
        capture.segment.media.media_id
    );
    assert!(restarted.media(10, None).unwrap()[0].sealed);
    assert!(restarted.recover_capture_with(&adapter).unwrap().is_empty());
}

#[test]
fn phase3_recovery_settles_media_before_persisted_stop_modes() {
    for (mode, downstream) in [(StopMode::SaveOnly, 0), (StopMode::SaveAndDispatch, 1)] {
        let fixture = Fixture::new();
        let service = fixture.service();
        let capture = recovery_capture(&fixture, &service, 3);
        service
            .stop_recording(&capture.recording.recording_id, mode)
            .unwrap();
        let cursor = service.snapshot().unwrap().cursor;
        fixture.expire();
        let restarted = fixture.service();
        let view = restarted
            .recover_capture_with(&recovery_adapter(true, false))
            .unwrap()
            .remove(0);
        assert_eq!(view.state, TaskState::Cancelled);
        assert_eq!(
            restarted.snapshot().unwrap().recordings[0].state,
            RecordingState::Stopped
        );
        assert!(restarted.media(10, None).unwrap()[0].sealed);
        let page = event_page(restarted.events(&cursor, 10).unwrap());
        assert_eq!(page.events.last().unwrap().job_id, capture.task_id);
        assert_eq!(page.events.last().unwrap().kind, "task_state");
        assert_eq!(
            page.events
                .iter()
                .filter(|event| event.kind == "queued")
                .count(),
            downstream
        );
        assert!(
            restarted
                .recover_capture_with(&recovery_adapter(true, false))
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn phase3_recovery_seals_media_even_when_attempts_have_been_exhausted() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let capture = recovery_capture(&fixture, &service, 1);
    fixture.expire();
    let restarted = fixture.service();
    let view = restarted
        .recover_capture_with(&recovery_adapter(true, false))
        .unwrap()
        .remove(0);
    assert_eq!(view.state, TaskState::Failed);
    assert!(restarted.media(10, None).unwrap()[0].sealed);
    assert_eq!(fs::read(recovery_destination(&capture)).unwrap(), BYTES);
    assert!(restarted.claim("another", LEASE).unwrap().is_none());
}

#[test]
fn phase3_recovery_rejects_foreign_destination_even_with_identical_bytes() {
    for bytes in [BYTES, b"foreign data".as_slice()] {
        let fixture = Fixture::new();
        let service = fixture.service();
        let capture = recovery_capture(&fixture, &service, 3);
        let final_path = recovery_destination(&capture);
        fs::write(&final_path, bytes).unwrap();
        fixture.expire();
        fixture
            .service()
            .recover_capture_with(&recovery_adapter(true, false))
            .unwrap();
        assert_eq!(fs::read(final_path).unwrap(), bytes);
        assert!(service.media(10, None).unwrap().is_empty());
        assert_eq!(
            fs::read(
                capture
                    .store
                    .storage_directory()
                    .join(capture.segment.staged_relative_path)
            )
            .unwrap(),
            BYTES
        );
    }
}

#[test]
fn phase3_recovery_uses_file_identity_to_settle_already_linked_destination() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let capture = recovery_capture(&fixture, &service, 3);
    let stage = capture
        .store
        .storage_directory()
        .join(&capture.segment.staged_relative_path);
    let final_path = recovery_destination(&capture);
    fs::hard_link(stage, &final_path).unwrap();
    fixture.expire();
    let restarted = fixture.service();
    restarted
        .recover_capture_with(&recovery_adapter(true, true))
        .unwrap();
    assert!(restarted.media(10, None).unwrap()[0].sealed);
    assert_eq!(fs::read(final_path).unwrap(), BYTES);
}

#[test]
fn phase3_recovery_leaves_unverified_or_mismatched_staging_partial() {
    for verify in [false, true] {
        let fixture = Fixture::new();
        let service = fixture.service();
        let capture = recovery_capture(&fixture, &service, 3);
        if verify {
            let stage = capture
                .store
                .storage_directory()
                .join(&capture.segment.staged_relative_path);
            fs::write(stage, b"wrong bytes").unwrap();
        }
        fixture.expire();
        service
            .recover_capture_with(&recovery_adapter(verify, false))
            .unwrap();
        assert!(!recovery_destination(&capture).exists());
        assert!(!service.media(10, None).unwrap()[0].sealed);
        assert!(capture.unknown_tail.exists());
    }
}

struct GapCapture;
impl StructuredCapturePort for GapCapture {
    fn run_structured(
        &self,
        _: &CaptureRequest,
        _: ResolvedSource,
        sink: &dyn CaptureSink,
    ) -> TaskResult<CaptureTermination> {
        let gap = GapObservation {
            observed_at_ms: 1000,
            end_ms: None,
            time_basis: GapTimeBasis::UtcUnix,
            reason: "source_interrupted".into(),
        };
        let id = sink.begin_gap("restart-1", &gap)?;
        assert_eq!(id, sink.begin_gap("restart-1", &gap)?);
        assert_eq!(
            sink.end_gap(&id, 999).unwrap_err().code,
            ErrorCode::InvalidInput
        );
        sink.end_gap(&id, 1100)?;
        sink.end_gap(&id, 1100)?;
        assert_eq!(
            sink.end_gap(&id, 1101).unwrap_err().code,
            ErrorCode::RequestConflict
        );
        assert_eq!(id, sink.begin_gap("restart-1", &gap)?);
        sink.begin_gap("restart-2", &gap)?;
        Ok(CaptureTermination::DiskLow)
    }
}

#[test]
fn phase3_structured_sink_preserves_stable_gaps_and_durable_disk_status() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let (_, claim, recording) = recording(&service);
    let source = ResolvedSource {
        opaque_handle: "fixture".into(),
        stable_broadcast_id: None,
        actual_quality: None,
    };
    assert_eq!(
        service
            .run_capture_structured(&claim.lease.identity, source, &GapCapture, LEASE)
            .unwrap(),
        CaptureTermination::DiskLow
    );
    let restarted = fixture.service();
    let view = restarted.capture_status(&recording.recording_id).unwrap();
    assert_eq!(view.terminal, Some(CaptureTerminalReason::DiskLow));
    assert_eq!(view.disk_state, CaptureDiskState::DiskLow);
    assert_eq!(view.recording.state, RecordingState::DiskFull);
    assert_eq!(view.gaps.len(), 2);
    let closed = view.gaps.iter().find(|gap| gap.end_ms.is_some()).unwrap();
    assert_eq!(closed.end_ms, Some(1100));
    assert_ne!(
        closed.gap_id,
        view.gaps
            .iter()
            .find(|gap| gap.end_ms.is_none())
            .unwrap()
            .gap_id
    );
    assert_eq!(
        restarted.recording_gaps(&recording.recording_id).unwrap(),
        view.gaps
    );
}

#[test]
fn phase3_structured_terminal_distinguishes_database_source_end_and_interruption() {
    let items = [
        (
            CaptureTermination::DbNoSpace,
            CaptureTerminalReason::DbNoSpace,
            CaptureDiskState::DbNoSpace,
            TaskState::Failed,
            Some(ErrorCode::DbNoSpace),
        ),
        (
            CaptureTermination::SourceEnded,
            CaptureTerminalReason::SourceEnded,
            CaptureDiskState::Unknown,
            TaskState::Succeeded,
            None,
        ),
        (
            CaptureTermination::Interrupted {
                retry_at_ms: Some(1200),
            },
            CaptureTerminalReason::Interrupted,
            CaptureDiskState::Unknown,
            TaskState::Queued,
            Some(ErrorCode::Interrupted),
        ),
    ];
    for (terminal, reason, disk, state, code) in items {
        let fixture = Fixture::new();
        let service = fixture.service();
        let (receipt, claim, recording) = recording(&service);
        service
            .finish_capture_with(&claim.lease.identity, terminal)
            .unwrap();
        let restarted = fixture.service();
        let status = restarted.capture_status(&recording.recording_id).unwrap();
        assert_eq!(status.terminal, Some(reason));
        assert_eq!(
            restarted
                .recording_disk_state(&recording.recording_id)
                .unwrap(),
            disk
        );
        let task = restarted.task(&receipt.task_id).unwrap();
        assert_eq!(task.state, state);
        assert_eq!(task.error.map(|error| error.code), code);
    }
}

#[test]
fn mixed_recovery_sweeps_disjoint_tasks_before_claim_and_never_touches_orphaned_capture() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let mut non_capture = Vec::new();
    for (kind, name) in [
        (TaskKind::Monitor, "monitor-job"),
        (TaskKind::Import, "import-job"),
        (TaskKind::Transcribe, "speech-job"),
        (TaskKind::Rules, "rules-job"),
        (TaskKind::Export, "export-job"),
    ] {
        let receipt = service.submit(&request(kind, name)).unwrap();
        let claim = service.claim(name, LEASE).unwrap().unwrap();
        assert_eq!(claim.lease.identity.task_id, receipt.task_id);
        non_capture.push(receipt.task_id);
    }
    let capture = recovery_capture(&fixture, &service, 3);
    let orphan = service
        .submit(&request(TaskKind::Recording, "orphan"))
        .unwrap();
    service.claim("orphan", LEASE).unwrap().unwrap();
    fixture.expire();

    let adapter = recovery_adapter(true, false);
    let after = service.snapshot().unwrap().cursor;
    let captures = service.recover_capture_with(&adapter).unwrap();
    assert_eq!(captures.len(), 1);
    assert_eq!(captures[0].task_id, capture.task_id);
    assert!(recovery_destination(&capture).is_file());
    assert_eq!(adapter.calls.load(Ordering::SeqCst), 1);
    for task_id in &non_capture {
        assert_eq!(service.task(task_id).unwrap().state, TaskState::Running);
    }
    let midpoint = service.snapshot().unwrap().cursor;
    let recovered = service.recover_non_capture_expired().unwrap();
    non_capture.sort();
    assert_eq!(
        recovered
            .iter()
            .map(|task| task.task_id.clone())
            .collect::<Vec<_>>(),
        non_capture
    );
    assert_eq!(fixture.ownership.checked.load(Ordering::SeqCst), 1);
    assert!(service.recover_capture_with(&adapter).unwrap().is_empty());
    assert!(service.recover_non_capture_expired().unwrap().is_empty());
    assert!(
        event_page(service.events(&after, 50).unwrap())
            .events
            .iter()
            .filter(|event| non_capture.contains(&event.job_id))
            .all(|event| event.sequence > midpoint.sequence)
    );

    let blocked = service
        .tasks(
            &TaskFilter {
                state: Some(TaskState::Running),
                kind: Some(TaskKind::Recording),
                limit: 10,
            },
            None,
        )
        .unwrap();
    assert_eq!(blocked.items.len(), 1);
    assert_eq!(blocked.items[0].task_id, orphan.task_id);
    assert_eq!(
        blocked.items[0].recovery_blocked,
        Some(ErrorCode::InsufficientEvidence)
    );
    assert_eq!(
        service
            .claim("new-owner", LEASE)
            .unwrap()
            .unwrap()
            .lease
            .identity
            .task_id,
        capture.task_id
    );
}

#[test]
fn task_pages_filter_and_use_exclusive_ids_without_worker_data() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let filter = TaskFilter {
        state: Some(TaskState::Queued),
        kind: Some(TaskKind::Import),
        limit: 2,
    };
    let empty = service.tasks(&filter, None).unwrap();
    assert!(empty.items.is_empty() && empty.next_after.is_none());
    let mut expected: Vec<_> = ["import-a", "import-b", "import-c"]
        .into_iter()
        .map(|name| {
            service
                .submit(&request(TaskKind::Import, name))
                .unwrap()
                .task_id
        })
        .collect();
    expected.sort();
    service
        .submit(&request(TaskKind::Monitor, "monitor-other"))
        .unwrap();
    let first = service.tasks(&filter, None).unwrap();
    assert_eq!(
        first
            .items
            .iter()
            .map(|item| &item.task_id)
            .collect::<Vec<_>>(),
        [&expected[0], &expected[1]]
    );
    assert_eq!(first.next_after.as_ref(), Some(&expected[1]));
    let last = service.tasks(&filter, first.next_after.as_deref()).unwrap();
    assert_eq!(last.items[0].task_id, expected[2]);
    assert!(last.next_after.is_none());
    assert!(
        service
            .tasks(&filter, Some("zz-nonexistent"))
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(
        service
            .tasks(
                &TaskFilter {
                    limit: 0,
                    ..filter.clone()
                },
                None
            )
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );

    let mut claim = service.claim("private-owner", LEASE).unwrap().unwrap();
    service
        .finish(&claim.lease.identity, &TaskFinish::Succeeded)
        .unwrap();
    claim = service.claim("private-owner", LEASE).unwrap().unwrap();
    fixture.store().checkpoint(&claim.lease.identity, &Checkpoint {
        version: 1, position: json!({"fence":claim.lease.identity.fence,"staging_path":"C:/private/staging"}),
    }, false, fixture.clock.now_ms()).unwrap();
    let running = service
        .tasks(
            &TaskFilter {
                state: Some(TaskState::Running),
                ..filter.clone()
            },
            None,
        )
        .unwrap();
    let wire = serde_json::to_string(&running).unwrap();
    assert_eq!(running.items[0].task_id, claim.lease.identity.task_id);
    for private in ["checkpoint", "fence", "private-owner", "C:/private/staging"] {
        assert!(!wire.contains(private));
    }
    assert_eq!(service.tasks(&filter, None).unwrap().items.len(), 2);
}

#[test]
fn metadata_mutations_have_revision_cas_idempotent_receipts_and_one_event_each() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let (_, claim, _) = recording(&service);
    let store = fixture.store();
    let work = store
        .recording_work(&claim.lease.identity, fixture.clock.now_ms())
        .unwrap();
    let segment = closed_segment(&store, &work);
    service
        .publish_segment(&claim.lease.identity, &segment)
        .unwrap();
    let media = &segment.media.media_id;
    let project = service
        .create_project(
            &rev("meta-project", 0),
            "Original",
            std::slice::from_ref(media),
        )
        .unwrap();
    let after = service.snapshot().unwrap().cursor;

    let project_cmd = rev("rename-project", project.revision);
    let renamed = service
        .rename_project(&project_cmd, &project.project_id, "New title")
        .unwrap();
    assert_eq!(
        service
            .rename_project(&project_cmd, &project.project_id, "New title")
            .unwrap(),
        renamed
    );
    assert_eq!(
        service
            .rename_project(&project_cmd, &project.project_id, "Different")
            .unwrap_err()
            .code,
        ErrorCode::RequestConflict
    );
    assert_eq!(renamed.media, project.media);
    assert_eq!(
        service
            .open_project(&project.project_id)
            .unwrap()
            .display_name,
        "New title"
    );

    let rename = rev("rename-media", 1);
    let name_receipt = service
        .rename_media(&rename, media, "Clip display title")
        .unwrap();
    assert_eq!(
        service
            .rename_media(&rename, media, "Different")
            .unwrap_err()
            .code,
        ErrorCode::RequestConflict
    );
    assert_eq!(
        service
            .rename_media(&rev("rename-stale", 1), media, "Different")
            .unwrap_err()
            .code,
        ErrorCode::RevisionConflict
    );

    let add = rev("add-mark", 2);
    assert_eq!(
        service
            .add_product_mark(&rev("invalid-mark", 2), media, "x", 3000)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    let added = service
        .add_product_mark(&add, media, "SKU-123", 400)
        .unwrap();
    assert_eq!(
        service
            .add_product_mark(&add, media, "SKU-123", 401)
            .unwrap_err()
            .code,
        ErrorCode::RequestConflict
    );
    let mark_id = added.mark_id.as_deref().unwrap();
    assert_eq!(
        service.media_metadata(media).unwrap().product_marks,
        [ProductMark {
            mark_id: mark_id.into(),
            text: "SKU-123".into(),
            at_ms: 400,
        }]
    );
    let delete = rev("delete-mark", 3);
    let deleted = service
        .delete_product_mark(&delete, media, mark_id)
        .unwrap();
    assert_eq!(
        service
            .delete_product_mark(&delete, media, mark_id)
            .unwrap(),
        deleted
    );
    assert_eq!(
        service
            .delete_product_mark(&delete, media, "other-id")
            .unwrap_err()
            .code,
        ErrorCode::RequestConflict
    );
    assert_eq!(
        service
            .add_product_mark(&add, media, "SKU-123", 400)
            .unwrap(),
        added
    );
    assert_eq!(
        service
            .rename_media(&rename, media, "Clip display title")
            .unwrap(),
        name_receipt
    );

    let persisted = fixture.service().media_metadata(media).unwrap();
    assert_eq!(persisted.display_name, "Clip display title");
    assert_eq!(persisted.revision, 4);
    assert!(persisted.product_marks.is_empty());
    assert_eq!(
        fs::read(
            store
                .storage_directory()
                .join(&segment.destination_relative_path)
        )
        .unwrap(),
        BYTES
    );
    let mut mutations = Vec::new();
    for event in event_page(service.events(&after, 50).unwrap()).events {
        if event.kind != "queued" {
            assert_eq!(
                service.task(&event.job_id).unwrap().state,
                TaskState::Succeeded
            );
            mutations.push(event.kind);
        }
    }
    assert_eq!(
        mutations,
        [
            "project_rename",
            "media_rename",
            "product_mark_added",
            "product_mark_deleted"
        ]
    );
}

#[test]
fn project_and_review_pages_reopen_durable_work_and_exclude_private_fields() {
    let fixture = Fixture::new();
    let service = fixture.service();
    let (_, media) = sealed_recording(&service, &fixture);
    let project = service
        .create_project(
            &rev("read-project", 0),
            "Project",
            std::slice::from_ref(&media.media_id),
        )
        .unwrap();
    let empty = service
        .create_project(&rev("empty-project", 0), "Empty", &[])
        .unwrap();
    assert!(
        service
            .project_work(&empty.project_id)
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(
        service.project_work("unknown").unwrap_err().code,
        ErrorCode::NotFound
    );
    assert_eq!(
        service.review_details("unknown").unwrap_err().code,
        ErrorCode::NotFound
    );
    let work = service.project_work(&project.project_id).unwrap();
    assert_eq!(work.items[0].media_id, media.media_id);
    assert!(work.items[0].review_id.is_none() && work.items[0].transcript_id.is_none());

    let transcript = service
        .import_srt(
            &rev("read-srt", 0),
            &media.media_id,
            "1\n00:00:00,100 --> 00:00:02,000\nCue\n",
        )
        .unwrap();
    let rules = service
        .write_rule_version(
            &rev("read-rules", 0),
            &RulePackChange::Import {
                display_name: "Rules".into(),
                rules: json!({}),
                source: "fixture".into(),
            },
        )
        .unwrap();
    let rules_task = service
        .submit(&TaskSubmission {
            input: json!({"media_id":media.media_id,"transcript_id":transcript.transcript_id,
            "rule_version_id":rules.rule_version_id,"staging_path":"C:/private/staging"}),
            ..request(TaskKind::Rules, "rules-for-work")
        })
        .unwrap();
    let transcribe_task = service
        .submit(&TaskSubmission {
            input: json!({"media_id":media.media_id,"staging_path":"C:/private/staging"}),
            ..request(TaskKind::Transcribe, "speech-for-work")
        })
        .unwrap();
    let draft = service
        .create_review_draft(
            &rev("read-draft", 0),
            &ReviewDraft {
                task_id: rules_task.task_id.clone(),
                project_id: project.project_id.clone(),
                media_id: media.media_id.clone(),
                transcript_id: transcript.transcript_id.clone(),
                rule_version_id: rules.rule_version_id.clone(),
                operator_id: "reviewer".into(),
                evidence_segment_ids: vec!["srt:1".into()],
                plan: ReviewPlan {
                    version: 1,
                    settings: json!({"aspect":"9:16","subtitles":"srt","fence":"private-fence",
                "staging_path":"C:/private/staging"}),
                    segments: vec![PlanSegment {
                        media_id: media.media_id.clone(),
                        media_sha256: media.sha256,
                        source: TimeSpan {
                            start_ms: 100,
                            end_ms: 2000,
                        },
                    }],
                },
            },
        )
        .unwrap();
    let first = service.review_details(&draft.review_id).unwrap();
    assert!(first.undo_revisions.is_empty());
    assert_eq!(first.history.len(), 1);
    let mut update = ReviewUpdate {
        task_id: rules_task.task_id.clone(),
        review_id: draft.review_id.clone(),
        expected_revision: 1,
        operator_id: "reviewer".into(),
        change: ReviewChange::Approve,
        evidence_segment_ids: vec!["srt:1".into()],
        reason: "verified".into(),
    };
    service
        .revise_review(&rev("read-approve", 1), &update)
        .unwrap();
    let export = service
        .submit_export(
            &rev("read-export", 2),
            &ExportSubmission {
                review_id: draft.review_id.clone(),
                review_revision: 2,
                destination_key: "C:/private/output".into(),
            },
        )
        .unwrap();
    update.expected_revision = 2;
    update.change = ReviewChange::Undo { revision: 1 };
    service
        .revise_review(&rev("read-undo", 2), &update)
        .unwrap();

    let restarted = fixture.service();
    let details = restarted.review_details(&draft.review_id).unwrap();
    assert_eq!(details.task_id, Some(rules_task.task_id.clone()));
    assert_eq!((details.revision, details.plan_version), (3, 2));
    assert_eq!(details.state, "draft");
    assert_eq!(
        details.plan["settings"],
        json!({"aspect":"9:16","subtitles":"srt"})
    );
    assert_eq!(details.evidence_segment_ids, ["srt:1"]);
    assert_eq!(details.undo_revisions, [1, 2]);
    assert_eq!(details.history[2].undo_revision, Some(1));
    assert_eq!(details.history[1].action, "approved");

    let work = restarted.project_work(&project.project_id).unwrap();
    let row = &work.items[0];
    assert_eq!(
        row.transcript_id.as_deref(),
        Some(transcript.transcript_id.as_str())
    );
    assert_eq!(row.transcript_revision, Some(0));
    assert_eq!(row.transcript_state.as_deref(), Some("complete"));
    assert_eq!(
        row.transcribe_task_id.as_ref(),
        Some(&transcribe_task.task_id)
    );
    assert_eq!(row.transcribe_task_state, Some(TaskState::Queued));
    assert_eq!(row.rules_task_id.as_ref(), Some(&rules_task.task_id));
    assert_eq!(row.rules_task_state, Some(TaskState::Queued));
    assert_eq!(row.review_id.as_ref(), Some(&draft.review_id));
    assert_eq!(row.review_state.as_deref(), Some("draft"));
    assert_eq!(row.exports[0].task_id, export.task_id);
    assert_eq!(row.exports[0].review_revision, 2);
    assert_eq!(row.exports[0].state, "reserved");
    let wire = serde_json::to_string(&(work, details)).unwrap();
    for private in ["fence", "staging_path", "C:/private", "destination_key"] {
        assert!(!wire.contains(private));
    }
}

struct SealFixture<'a> {
    segment: &'a ClosedSegment,
    classified: bool,
    failure: Option<ErrorCode>,
}

impl StructuredCapturePort for SealFixture<'_> {
    fn run_structured(
        &self,
        _: &CaptureRequest,
        _: ResolvedSource,
        sink: &dyn CaptureSink,
    ) -> TaskResult<CaptureTermination> {
        if let Some(code) = self.failure {
            return Err(TaskError {
                code,
                message: "injected operation failure".into(),
                retryable: false,
                retry_at_ms: None,
            });
        }
        let receipt = if self.classified {
            sink.seal_segment_classified(self.segment)?
        } else {
            sink.seal_segment(self.segment)?
        };
        assert_eq!(receipt.media_id, self.segment.media.media_id);
        Ok(CaptureTermination::SourceEnded)
    }
}

#[test]
fn classified_sink_keeps_legacy_receipt_and_uses_typed_terminal_events() {
    struct Probe(std::path::PathBuf);
    impl SegmentVolumeProbe for Probe {
        fn available_bytes(&self, directory: &std::path::Path) -> Option<u64> {
            Some(if directory == self.0 { 100 } else { 0 })
        }
    }

    for (classified, error) in [
        (false, None),
        (true, None),
        (
            true,
            Some((
                ErrorCode::DiskLow,
                CaptureTermination::DiskLow,
                CaptureDiskState::DiskLow,
            )),
        ),
        (
            true,
            Some((
                ErrorCode::DbNoSpace,
                CaptureTermination::DbNoSpace,
                CaptureDiskState::DbNoSpace,
            )),
        ),
    ] {
        let fixture = Fixture::new();
        let service = fixture.service();
        let (receipt, claim, recording) = recording(&service);
        let store = fixture.store();
        let work = store
            .recording_work(&claim.lease.identity, fixture.clock.now_ms())
            .unwrap();
        let segment = closed_segment(&store, &work);
        let sample = service
            .segment_disk_space(
                &claim.lease.identity,
                &segment.staged_relative_path,
                &Probe(store.storage_directory().into()),
            )
            .unwrap();
        assert_eq!(sample.database_available_bytes, Some(100));
        assert_eq!(sample.media_available_bytes, Some(0));

        let source = ResolvedSource {
            opaque_handle: "fixture".into(),
            stable_broadcast_id: None,
            actual_quality: None,
        };
        let before = service.snapshot().unwrap().cursor;
        let terminal = service
            .run_capture_structured(
                &claim.lease.identity,
                source,
                &SealFixture {
                    segment: &segment,
                    classified,
                    failure: error.as_ref().map(|e| e.0),
                },
                LEASE,
            )
            .unwrap();
        if let Some((code, expected, state)) = error {
            assert_eq!(terminal, expected);
            assert_eq!(
                service
                    .recording_disk_state(&recording.recording_id)
                    .unwrap(),
                state
            );
            assert_eq!(
                service.task(&receipt.task_id).unwrap().error.unwrap().code,
                code
            );
            assert!(
                store
                    .storage_directory()
                    .join(segment.staged_relative_path)
                    .is_file()
            );
        } else {
            assert_eq!(terminal, CaptureTermination::SourceEnded);
            assert!(service.media(10, None).unwrap()[0].sealed);
        }
        assert!(
            event_page(service.events(&before, 50).unwrap())
                .events
                .iter()
                .any(|event| event.job_id == receipt.task_id && event.kind == "task_state")
        );
    }
}

#[path = "l1xa/evidence.rs"]
mod l1xa;

mod l10b_p1;
