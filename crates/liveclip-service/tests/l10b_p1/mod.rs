use super::*;
use std::fs::{File, OpenOptions};
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

fn isolated() -> Fixture {
    Fixture {
        root: tempfile::Builder::new()
            .prefix("\u{76f4}\u{64ad} \u{6062}\u{590d} ")
            .tempdir()
            .unwrap(),
        ..Fixture::new()
    }
}

#[test]
fn claim_kinds_respects_slots_priority_creation_order_and_fences() {
    let fixture = isolated();
    let service = fixture.service();
    let queued = |kind, id| service.submit(&request(kind, id)).unwrap();
    let oldest = queued(TaskKind::Rules, "oldest");
    fixture.clock.0.fetch_add(1, Ordering::SeqCst);
    let _newer = queued(TaskKind::Rules, "newer");
    let import = queued(TaskKind::Import, "import");
    let _monitor = queued(TaskKind::Monitor, "monitor");
    let start = service.snapshot().unwrap().summary;
    assert!(service.claim_kinds("idle", LEASE, &[]).unwrap().is_none());
    assert!(
        service
            .claim_kinds("idle", LEASE, &[TaskKind::Recording])
            .unwrap()
            .is_none()
    );
    assert_eq!(service.snapshot().unwrap().summary, start);
    let claimed = service
        .claim_kinds(
            "available",
            LEASE,
            &[TaskKind::Rules, TaskKind::Import, TaskKind::Rules],
        )
        .unwrap()
        .unwrap();
    assert_eq!(claimed.lease.identity.task_id, import.task_id);
    let claimed = service
        .claim_kinds("available", LEASE, &[TaskKind::Rules])
        .unwrap()
        .unwrap();
    assert_eq!(claimed.lease.identity.task_id, oldest.task_id);
    let mut forged = claimed.lease.identity.clone();
    forged.fence.push('x');
    assert!(matches!(
        service.heartbeat(&forged, LEASE),
        Err(TaskError {
            code: ErrorCode::StaleFence,
            ..
        })
    ));
    service
        .finish(&claimed.lease.identity, &TaskFinish::Succeeded)
        .unwrap();
    assert_eq!(
        service.task(&oldest.task_id).unwrap().state,
        TaskState::Succeeded
    );
    assert_eq!(
        service
            .claim("legacy", LEASE)
            .unwrap()
            .unwrap()
            .request
            .kind,
        TaskKind::Monitor
    );
}

#[test]
fn scoped_claim_keeps_transcribe_export_and_recording_admission() {
    let fixture = isolated();
    let service = fixture.service();
    for (kind, id) in [
        (TaskKind::Transcribe, "asr-1"),
        (TaskKind::Transcribe, "asr-2"),
        (TaskKind::Export, "export-1"),
        (TaskKind::Export, "export-2"),
        (TaskKind::Recording, "recording"),
    ] {
        service.submit(&request(kind, id)).unwrap();
    }
    let claim = |kinds: &[TaskKind]| service.claim_kinds("available", LEASE, kinds).unwrap();
    let asr = claim(&[TaskKind::Transcribe, TaskKind::Export]).unwrap();
    assert_eq!(asr.request.kind, TaskKind::Transcribe);
    let export = claim(&[TaskKind::Transcribe, TaskKind::Export]).unwrap();
    assert_eq!(export.request.kind, TaskKind::Export);
    assert!(claim(&[TaskKind::Transcribe, TaskKind::Export]).is_none());
    let recording = claim(&[TaskKind::Recording]).unwrap();
    service
        .finish(&asr.lease.identity, &TaskFinish::Succeeded)
        .unwrap();
    service
        .finish(&export.lease.identity, &TaskFinish::Succeeded)
        .unwrap();
    assert!(claim(&[TaskKind::Transcribe, TaskKind::Export]).is_none());
    service
        .finish(&recording.lease.identity, &TaskFinish::Succeeded)
        .unwrap();
    assert_eq!(
        claim(&[TaskKind::Transcribe, TaskKind::Export])
            .unwrap()
            .request
            .kind,
        TaskKind::Transcribe
    );
}

struct HeldProof {
    _staging: File,
    _destination: File,
    held: Arc<AtomicBool>,
    store: LiveclipStore,
}

impl SameFileProof for HeldProof {}

impl Drop for HeldProof {
    fn drop(&mut self) {
        assert!(self.held.load(Ordering::SeqCst));
        assert!(self.store.media(10, None).unwrap()[0].sealed);
    }
}

struct FixtureIdentity {
    link_created: bool,
    calls: AtomicUsize,
    held: Arc<AtomicBool>,
    store: LiveclipStore,
}

impl SegmentIdentityPort for FixtureIdentity {
    fn prove_same_file(
        &self,
        _: &dyn WriterGuard,
        staging: &Path,
        destination: &Path,
    ) -> TaskResult<Option<Box<dyn SameFileProof>>> {
        assert!(self.held.load(Ordering::SeqCst));
        self.calls.fetch_add(1, Ordering::SeqCst);
        if !self.link_created {
            return Ok(None);
        }
        // The fixture created the hard link itself. Read-sharing keeps it stable
        // during this settlement and Drop verifies that the DB commit happened first.
        let open = |path: &Path| {
            let mut options = OpenOptions::new();
            options.read(true);
            #[cfg(windows)]
            options.share_mode(1);
            options.open(path).unwrap()
        };
        Ok(Some(Box::new(HeldProof {
            _staging: open(staging),
            _destination: open(destination),
            held: self.held.clone(),
            store: self.store.clone(),
        })))
    }
}

#[test]
fn existing_destination_requires_held_same_file_proof() {
    for (linked, evidence) in [(true, true), (true, false), (false, false)] {
        let fixture = isolated();
        let service = fixture.service();
        let capture = recovery_capture(&fixture, &service, 3);
        let stage = capture
            .store
            .storage_directory()
            .join(&capture.segment.staged_relative_path);
        let destination = recovery_destination(&capture);
        if linked {
            fs::hard_link(&stage, &destination).unwrap();
        } else {
            fs::write(&destination, BYTES).unwrap();
        }
        let port = FixtureIdentity {
            link_created: evidence,
            calls: AtomicUsize::new(0),
            held: fixture.ownership.held.clone(),
            store: capture.store.clone(),
        };
        let receipt = service.seal_segment_strict(&capture.fence, &capture.segment, None, &port);
        let pending = capture.store.pending_intents(&capture.fence).unwrap();
        if evidence {
            assert_eq!(receipt.unwrap().media_id, "media-1");
            assert!(pending.is_empty());
        } else {
            assert_eq!(receipt.unwrap_err().code, ErrorCode::InsufficientEvidence);
            assert_eq!(pending[0].intent_id, capture.intent_id);
            assert_eq!(pending[0].state, IntentState::Prepared);
        }
        assert_eq!(port.calls.load(Ordering::SeqCst), 1);
        assert!(stage.exists());
        assert_eq!(fs::read(destination).unwrap(), BYTES);
    }
}

const ORIGINAL: ContainerOrigin = ContainerOrigin {
    stream_index: 0,
    pts: -90,
    numerator: 1,
    denominator: 90_000,
};

struct OriginProbe {
    observed: Option<ContainerOrigin>,
    calls: AtomicUsize,
}

impl CaptureRecoveryPort for OriginProbe {
    fn verify_staging(
        &self,
        request: &CaptureRecoveryRequest,
    ) -> TaskResult<Vec<VerifiedCaptureStaging>> {
        recovery_adapter(true, false).verify_staging(request)
    }

    fn verify_container_origin(
        &self,
        _: &CaptureRecoveryRequest,
        _: &CaptureRecoveryIntent,
        expected: ContainerOrigin,
    ) -> TaskResult<Option<ContainerOrigin>> {
        assert_eq!(expected, ORIGINAL);
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.observed)
    }
}

#[test]
fn recovery_preserves_original_pts_and_keeps_absent_origin_unknown() {
    let mismatched = ContainerOrigin {
        pts: 90,
        ..ORIGINAL
    };
    for (original, observed, sealed) in [
        (Some(ORIGINAL), Some(ORIGINAL), true),
        (Some(ORIGINAL), Some(mismatched), false),
        (Some(ORIGINAL), None, false),
        (None, Some(mismatched), true),
    ] {
        let fixture = isolated();
        let service = fixture.service();
        let (_, claim, _) = recording(&service);
        let fence = claim.lease.identity;
        let store = fixture.store();
        let work = store
            .recording_work(&fence, fixture.clock.now_ms())
            .unwrap();
        let mut segment = closed_segment(&store, &work);
        segment.media.streams = json!([{"index":0}]);
        let Publication::Segment(mut publication) = prepared_fixture(&segment, &work) else {
            unreachable!()
        };
        publication.dispatch.clear();
        store
            .prepare_intent_with_origin(
                &fence,
                &Publication::Segment(publication),
                original,
                fixture.clock.now_ms(),
            )
            .unwrap();
        fixture.expire();
        let probe = OriginProbe {
            observed,
            calls: AtomicUsize::new(0),
        };
        let batch = fixture
            .service()
            .recover_capture_batch_with_origins(&probe, None, 1)
            .unwrap();
        assert_eq!(batch.recovered.len(), 1);
        assert!(batch.deferred.is_empty());
        assert_eq!(
            probe.calls.load(Ordering::SeqCst),
            usize::from(original.is_some())
        );
        assert_eq!(fixture.service().media(10, None).unwrap()[0].sealed, sealed);
        assert_eq!(
            store.media_container_origin("media-1").unwrap(),
            original.filter(|_| sealed)
        );
        assert_eq!(
            store
                .storage_directory()
                .join(segment.destination_relative_path)
                .exists(),
            sealed
        );
        assert!(store.pending_intents(&fence).is_err());
    }
}

#[test]
fn recovery_batches_skip_blocked_records_and_partition_export_work() {
    let fixture = isolated();
    let service = fixture.service();
    for (kind, id) in [
        (TaskKind::Export, "export"),
        (TaskKind::Recording, "orphan"),
        (TaskKind::Recording, "another-orphan"),
        (TaskKind::Rules, "rules-1"),
        (TaskKind::Rules, "rules-2"),
    ] {
        service.submit(&request(kind, id)).unwrap();
        service
            .claim_kinds("worker", LEASE, &[kind])
            .unwrap()
            .unwrap();
        fixture.clock.0.fetch_add(1, Ordering::SeqCst);
    }
    fixture.expire();
    let capture = service
        .recover_capture_batch_with_origins(&recovery_adapter(true, false), None, 1)
        .unwrap();
    assert_eq!(capture.deferred[0].code, ErrorCode::NotFound);
    assert!(capture.recovered.is_empty());
    let later = service
        .recover_capture_batch_with_origins(
            &recovery_adapter(true, false),
            capture.next.as_ref(),
            1,
        )
        .unwrap();
    assert_eq!(later.deferred[0].code, ErrorCode::NotFound);
    assert_ne!(later.deferred[0].task_id, capture.deferred[0].task_id);
    assert!(later.next.is_none());
    let first = service
        .recover_non_capture_expired_batch(NonCaptureRecoveryScope::Other, None, 1)
        .unwrap();
    assert_eq!(first.recovered.len(), 1);
    assert!(first.next.is_some());
    let next = service
        .recover_non_capture_expired_batch(NonCaptureRecoveryScope::Other, first.next.as_ref(), 1)
        .unwrap();
    assert_eq!(next.recovered.len(), 1);
    assert!(next.next.is_none());
    let exports = service
        .recover_non_capture_expired_batch(NonCaptureRecoveryScope::Export, None, 1)
        .unwrap();
    assert_eq!(exports.recovered[0].kind, TaskKind::Export);
    assert_eq!(
        service.task(&capture.deferred[0].task_id).unwrap().state,
        TaskState::Running
    );
}

fn legacy_record(kind: &str, key: &str, payload: Value) -> LegacyRecord {
    let mut canonical = payload.clone();
    canonical.sort_all_objects();
    LegacyRecord {
        source_kind: kind.into(),
        source_key: key.into(),
        source_version: "1".into(),
        content_sha256: format!("{:x}", Sha256::digest(canonical.to_string().as_bytes())),
        compatibility: LegacyCompatibility::Imported,
        sanitized_payload: payload,
        isolation_reason: None,
        missing_refs: Vec::new(),
    }
}

fn legacy_preview(records: Vec<LegacyRecord>) -> LegacyPreview {
    let workspace_id = "fixture-workspace".to_owned();
    let mut canonical = json!([workspace_id, records]);
    canonical.sort_all_objects();
    LegacyPreview {
        workspace_id,
        snapshot_sha256: format!("{:x}", Sha256::digest(canonical.to_string().as_bytes())),
        records,
    }
}

fn confirm_legacy(
    service: &LiveclipService,
    request_id: &str,
    preview: &LegacyPreview,
) -> SubmissionReceipt {
    let selection: Vec<u32> = (0..preview.records.len() as u32).collect();
    service
        .confirm_import(&rev(request_id, 0), preview, &selection)
        .unwrap()
}

fn mapping(
    service: &LiveclipService,
    preview: &LegacyPreview,
    index: usize,
) -> Option<LegacyImportMapping> {
    let row = &preview.records[index];
    service
        .legacy_import_mapping(
            &LegacyImportSource {
                workspace_id: &preview.workspace_id,
                source_kind: &row.source_kind,
                source_key: &row.source_key,
                source_version: &row.source_version,
            },
            &row.content_sha256,
        )
        .unwrap()
}

#[test]
fn legacy_import_recovers_interrupted_cursor_and_replays_commit_receipts() {
    let fixture = isolated();
    let service = fixture.service();
    let first = legacy_record("jobs", "job-1", json!({"historical_only":true,"count":10}));
    let second = legacy_record("rule_packs", "pack-1", json!({"name":"\u{793a}\u{4f8b}"}));
    let preview = legacy_preview(vec![first.clone(), second, first]);
    let task = confirm_legacy(&service, "confirmed", &preview);
    let old = service
        .claim_kinds("old", LEASE, &[TaskKind::Import])
        .unwrap()
        .unwrap()
        .lease
        .identity;
    assert_eq!(
        service
            .commit_legacy_import_batch(&old, 1, 1)
            .unwrap_err()
            .code,
        ErrorCode::RevisionConflict
    );
    let first_page = service.commit_legacy_import_batch(&old, 0, 1).unwrap();
    assert_eq!(first_page.batch.state, "importing");
    assert_eq!(first_page.next_record, 1);
    let original = mapping(&service, &preview, 0).unwrap();
    assert_eq!(
        service.commit_legacy_import_batch(&old, 0, 1).unwrap(),
        first_page
    );
    assert!(mapping(&service, &preview, 1).is_none());

    fixture.expire();
    let reopened = fixture.service();
    assert_eq!(
        reopened.legacy_import_progress(&task.task_id).unwrap(),
        first_page
    );
    assert_eq!(
        reopened
            .recover_non_capture_expired_batch(NonCaptureRecoveryScope::Other, None, 2)
            .unwrap()
            .recovered
            .len(),
        1
    );
    let fresh = reopened
        .claim_kinds("new", LEASE, &[TaskKind::Import])
        .unwrap()
        .unwrap()
        .lease
        .identity;
    assert_eq!(fresh.task_id, old.task_id);
    assert!(fresh.generation > old.generation);
    assert_eq!(
        reopened
            .commit_legacy_import_batch(&old, 1, 2)
            .unwrap_err()
            .code,
        ErrorCode::StaleFence
    );

    let settled = reopened.commit_legacy_import_batch(&fresh, 1, 2).unwrap();
    assert_eq!(settled.next_record, 3);
    assert_eq!(settled.batch.state, "complete");
    assert_eq!(settled.unresolved, 0);
    assert_eq!(
        reopened.task(&task.task_id).unwrap().state,
        TaskState::Succeeded
    );
    assert_eq!(
        reopened.commit_legacy_import_batch(&fresh, 1, 2).unwrap(),
        settled
    );
    assert_eq!(
        reopened.commit_legacy_import_batch(&old, 0, 1).unwrap(),
        first_page
    );
    assert_eq!(mapping(&reopened, &preview, 2), Some(original.clone()));
    let replay = confirm_legacy(&reopened, "confirmed", &preview);
    assert!(!replay.created);
    assert_eq!(replay.task_id, task.task_id);

    let cross_batch = confirm_legacy(&reopened, "new-request", &preview);
    let claim = reopened
        .claim_kinds("next", LEASE, &[TaskKind::Import])
        .unwrap()
        .unwrap();
    assert_eq!(
        reopened
            .commit_legacy_import_batch(&claim.lease.identity, 0, 10)
            .unwrap()
            .batch
            .task_id,
        cross_batch.task_id
    );
    assert_eq!(mapping(&reopened, &preview, 0), Some(original));
}

#[test]
fn legacy_import_conflicting_hash_missing_and_unknown_settle_partial() {
    let fixture = isolated();
    let service = fixture.service();
    let known = legacy_record("jobs", "job", json!({"count":1}));
    let changed = legacy_record("jobs", "job", json!({"count":2}));
    let unknown = legacy_record("future_format", "unknown", json!({"unexpected":true}));
    let mut missing = legacy_record(
        "workbench_media",
        "file",
        json!({"name":"\u{65e7}\u{6587}\u{4ef6}"}),
    );
    missing.compatibility = LegacyCompatibility::MissingReference;
    missing.missing_refs = vec!["fixture reference".into()];
    let preview = legacy_preview(vec![known, changed, unknown, missing]);
    let task = confirm_legacy(&service, "partial", &preview);
    let claim = service
        .claim_kinds("worker", LEASE, &[TaskKind::Import])
        .unwrap()
        .unwrap();
    let receipt = service
        .commit_legacy_import_batch(&claim.lease.identity, 0, 10)
        .unwrap();
    assert_eq!(receipt.batch.state, "partial");
    assert_eq!(receipt.unresolved, 2);
    assert_eq!(receipt.conflicts, 1);
    assert_eq!(
        service.task(&task.task_id).unwrap().state,
        TaskState::Succeeded
    );
    assert_eq!(
        mapping(&service, &preview, 0).unwrap().sanitized_payload,
        Some(json!({"count":1}))
    );
    assert!(mapping(&service, &preview, 1).is_none());
    let unknown = mapping(&service, &preview, 2).unwrap();
    assert_eq!(unknown.compatibility, "unsupported");
    assert!(unknown.sanitized_payload.is_none() && unknown.record_id.is_none());
    let missing = mapping(&service, &preview, 3).unwrap();
    assert_eq!(missing.compatibility, "missing_reference");
    assert_eq!(
        missing.sanitized_payload,
        Some(json!({"name":"\u{65e7}\u{6587}\u{4ef6}"}))
    );
    assert!(service.media(10, None).unwrap().is_empty());
}
