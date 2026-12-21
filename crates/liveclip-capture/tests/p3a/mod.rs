use super::*;
use liveclip_capture::{
    CaptureWriterSession, ManagedCaptureWriter, recover_recording_jobs_batch_with_held_evidence,
};
use media_process::{WriterIdentity, WriterScope, WriterScopeGuard, WriterSessionStatus};
use std::{env, path::PathBuf, process::Child, time::Instant};

const NONCE: [u8; 16] = [44; 16];

fn writer_identity(fence: &TaskFence) -> WriterIdentity {
    WriterIdentity {
        task_id: fence.task_id.clone(),
        owner_id: fence.owner_id.clone(),
        fence: fence.fence.clone(),
        generation: fence.generation,
    }
}

fn scope(store: &LiveclipStore, fence: &TaskFence) -> WriteScope {
    let (room_id, broadcast_id) = store.recording_scope(&fence.task_id).unwrap().unwrap();
    WriteScope::Broadcast {
        room_id,
        broadcast_id,
    }
}

struct NativeGuard(WriterScopeGuard);
impl WriterGuard for NativeGuard {
    fn previous_owner_status(&self, prior: &TaskFence) -> TaskResult<PreviousOwnerStatus> {
        Ok(
            match self.0.previous_session_status(&writer_identity(prior)) {
                WriterSessionStatus::Reclaimed(_) => PreviousOwnerStatus::Reclaimed,
                WriterSessionStatus::Unverified => PreviousOwnerStatus::Unverified,
            },
        )
    }
}

struct Ownership {
    scope: WriteScope,
    native: WriterScope,
}
impl WriterOwnershipPort for Ownership {
    fn acquire(&self, scope: &WriteScope) -> TaskResult<Box<dyn WriterGuard>> {
        assert_eq!(scope, &self.scope);
        Ok(Box::new(NativeGuard(
            self.native.try_acquire().unwrap().unwrap(),
        )))
    }
}

struct NoShortGuard;
impl WriterOwnershipPort for NoShortGuard {
    fn acquire(&self, _: &WriteScope) -> TaskResult<Box<dyn WriterGuard>> {
        panic!("guarded entry attempted to reacquire ownership");
    }
}
impl SegmentIdentityPort for NoShortGuard {
    fn prove_same_file(
        &self,
        _: &dyn WriterGuard,
        _: &Path,
        _: &Path,
    ) -> TaskResult<Option<Box<dyn SameFileProof>>> {
        panic!("the fixture's first publication has no alias yet");
    }
}

struct ManualGuard {
    scope: WriteScope,
    owner: TaskFence,
}
impl WriterGuard for ManualGuard {
    fn previous_owner_status(&self, _: &TaskFence) -> TaskResult<PreviousOwnerStatus> {
        Ok(PreviousOwnerStatus::Unverified)
    }
}
impl ScopedWriterGuard for ManualGuard {
    fn scope(&self) -> TaskResult<&WriteScope> {
        Ok(&self.scope)
    }
    fn owner(&self) -> TaskResult<&TaskFence> {
        Ok(&self.owner)
    }
}

fn task_error(code: ErrorCode) -> TaskError {
    TaskError {
        code,
        message: "test boundary".into(),
        retryable: false,
        retry_at_ms: None,
    }
}

#[test]
fn guarded_capture_seals_and_rejects_wrong_bindings() {
    let server = Loopback::with_segment(true, true);
    let fixture = Fixture::new(&server.url, 3);
    let fence = fixture.claim();
    let store = &fixture.store;
    let managed_dir = store.storage_directory().join("ownership");
    fs::create_dir(&managed_dir).unwrap();
    let native = WriterScope::initialize(&managed_dir, NONCE).unwrap();
    let mut native_guard = native.try_acquire().unwrap().unwrap();
    let write_scope = scope(store, &fence);
    let mut wrong_owner = fence.clone();
    wrong_owner.owner_id.push_str("-wrong");
    let wrong = ManualGuard {
        owner: wrong_owner,
        scope: write_scope.clone(),
    };
    let mut old = fence.clone();
    old.fence.push_str("-old");
    let current = ManualGuard {
        owner: fence.clone(),
        scope: write_scope.clone(),
    };
    let service = LiveclipService::new(
        store.clone(),
        fixture.clock.clone(),
        Arc::new(Wake),
        Arc::new(NoShortGuard),
    );
    let segment = ClosedSegment {
        segment: 0,
        staged_relative_path: format!("recordings/{}/wrong.ready.ts", fixture.id),
        destination_relative_path: format!("recordings/{}/wrong.ts", fixture.id),
        media: VerifiedMedia {
            media_id: "wrong".into(),
            sha256: "ab".repeat(32),
            file_bytes: 188,
            duration_ms: 1000,
            streams: json!([]),
            first_pts: None,
            timebase: None,
            source_start_ms: None,
            source_time_basis: None,
        },
    };
    let events_before = fixture
        .sql()
        .query_row("SELECT count(*) FROM live_event", [], |row| {
            row.get::<_, u64>(0)
        })
        .unwrap();
    for (identity, guard, expected) in [
        (&fence, &wrong, ErrorCode::WriterUnverified),
        (&old, &current, ErrorCode::StaleFence),
    ] {
        assert_eq!(
            service
                .seal_segment_strict_guarded(identity, &segment, None, &NoShortGuard, guard)
                .unwrap_err()
                .code,
            expected
        );
        assert_eq!(
            service
                .finish_capture_with_guard(identity, CaptureTermination::SourceEnded, guard)
                .unwrap_err()
                .code,
            expected
        );
    }
    assert!(store.pending_intents(&fence).unwrap().is_empty());
    assert_eq!(
        fixture
            .sql()
            .query_row("SELECT count(*) FROM live_event", [], |row| row
                .get::<_, u64>(0))
            .unwrap(),
        events_before
    );
    assert_eq!(
        service.task(&fence.task_id).unwrap().state,
        TaskState::Running
    );
    let session = native_guard
        .begin_writer_session(writer_identity(&fence), None)
        .unwrap();
    let mut writer = ManagedCaptureWriter::new(session, write_scope, fence.clone()).unwrap();
    let terminal = service
        .with_guarded_capture_sink(&fence, LEASE, &NoShortGuard, |request, sink| {
            fixture.capture.run_structured_with_writer(
                request,
                fixture.source.resolved(),
                sink,
                &mut writer,
            )
        })
        .unwrap();
    assert_eq!(terminal, CaptureTermination::SourceEnded);
    assert_eq!(writer.receipt().unwrap().commands_started, 2);
    service
        .finish_capture_with_guard(&fence, terminal, writer.guard().unwrap())
        .unwrap();
    assert_eq!(
        service.task(&fence.task_id).unwrap().state,
        TaskState::Succeeded
    );
    assert!(service.media(10, None).unwrap()[0].sealed);
}

struct ProofAdapter<'a> {
    recovery: &'a CaptureRecovery,
    store: &'a LiveclipStore,
}

struct ObservedProof {
    inner: Box<dyn HeldCaptureRecoveryEvidence>,
    store: LiveclipStore,
    stage: PathBuf,
    destination: PathBuf,
    published: bool,
}

impl HeldCaptureRecoveryEvidence for ObservedProof {
    fn fingerprint(&self) -> TaskResult<&FileFingerprint> {
        self.inner.fingerprint()
    }
    fn origin(&self) -> TaskResult<Option<ContainerOrigin>> {
        self.inner.origin()
    }
    fn flush_and_publish(&mut self) -> TaskResult<bool> {
        assert!(fs::rename(&self.stage, self.stage.with_extension("other")).is_err());
        assert!(fs::write(&self.stage, b"foreign").is_err());
        self.published = self.inner.flush_and_publish()?;
        if self.published {
            assert!(
                fs::rename(&self.destination, self.destination.with_extension("other")).is_err()
            );
        }
        Ok(self.published)
    }
}
impl Drop for ObservedProof {
    fn drop(&mut self) {
        if self.published && !thread::panicking() {
            let connection = rusqlite::Connection::open(self.store.database_path()).unwrap();
            assert_eq!(
                connection
                    .query_row("SELECT state FROM live_file_intent", [], |row| row
                        .get::<_, String>(0))
                    .unwrap(),
                "published"
            );
            assert!(fs::rename(&self.stage, self.stage.with_extension("other")).is_err());
        }
    }
}

impl CaptureRecoveryPort for ProofAdapter<'_> {
    fn verify_staging(
        &self,
        _: &CaptureRecoveryRequest,
    ) -> TaskResult<Vec<VerifiedCaptureStaging>> {
        panic!("held recovery used the legacy verifier");
    }
    fn hold_intent_evidence(
        &self,
        request: &CaptureRecoveryRequest,
        intent: &CaptureRecoveryIntent,
        origin: Option<ContainerOrigin>,
        writer: &dyn WriterGuard,
    ) -> TaskResult<Option<Box<dyn HeldCaptureRecoveryEvidence>>> {
        Ok(self
            .recovery
            .hold_intent_evidence(request, intent, origin, writer)?
            .map(|inner| {
                Box::new(ObservedProof {
                    inner,
                    store: self.store.clone(),
                    stage: self
                        .store
                        .storage_directory()
                        .join(&intent.staging_relative_path),
                    destination: self
                        .store
                        .storage_directory()
                        .join(&intent.destination_relative_path),
                    published: false,
                }) as Box<dyn HeldCaptureRecoveryEvidence>
            }))
    }
}

struct CrashSink<'a> {
    sink: &'a dyn CaptureSink,
    store: &'a LiveclipStore,
    request: &'a CaptureRequest,
    clock: &'a FakeClock,
    keep_origin: bool,
}

impl JobControl for CrashSink<'_> {
    fn heartbeat(&self) -> TaskResult<()> {
        self.sink.heartbeat()
    }
    fn checkpoint(&self, point: &Checkpoint) -> TaskResult<CheckpointDecision> {
        self.sink.checkpoint(point)
    }
}

impl CaptureSink for CrashSink<'_> {
    fn stop_mode(&self) -> TaskResult<Option<StopMode>> {
        self.sink.stop_mode()
    }
    fn mark_write(&self) -> TaskResult<()> {
        self.sink.mark_write()
    }
    fn report_gap(&self, gap: &GapObservation) -> TaskResult<()> {
        self.sink.report_gap(gap)
    }
    fn validate_capture_writer(&self, writer: &dyn ScopedWriterGuard) -> TaskResult<()> {
        self.sink.validate_capture_writer(writer)
    }
    fn seal_segment(&self, _: &ClosedSegment) -> TaskResult<SegmentReceipt> {
        panic!("guarded run used a legacy seal");
    }
    fn seal_segment_guarded(
        &self,
        segment: &ClosedSegment,
        origin: Option<ContainerOrigin>,
        writer: &dyn ScopedWriterGuard,
    ) -> TaskResult<SegmentReceipt> {
        let WriteScope::Broadcast {
            room_id,
            broadcast_id,
        } = writer.scope()?
        else {
            unreachable!()
        };
        let owner = writer.owner()?;
        let media = &segment.media;
        let publication = SegmentPublication {
            recording_id: self.request.recording_id.clone(),
            attempt: self.request.attempt,
            segment: segment.segment,
            staging_relative_path: segment.staged_relative_path.clone(),
            destination_relative_path: segment.destination_relative_path.clone(),
            metadata: SegmentMetadata {
                media_id: media.media_id.clone(),
                sha256: media.sha256.clone(),
                file_bytes: media.file_bytes,
                duration_ms: media.duration_ms,
                streams: media.streams.clone(),
                first_pts: media.first_pts,
                timebase: media
                    .timebase
                    .as_ref()
                    .map(|base| (base.numerator, base.denominator)),
                source_start_ms: None,
                source_time_basis: None,
            },
            dispatch: vec![],
        };
        if self.keep_origin {
            assert!(origin.is_some());
        }
        self.store.prepare_capture_intent_guarded(
            owner,
            &publication,
            origin.filter(|_| self.keep_origin),
            CaptureWriterBinding {
                owner,
                room_id,
                broadcast_id,
            },
            self.clock.now_ms(),
        )?;
        Err(task_error(ErrorCode::VerificationFailed))
    }
}

struct KillOnDrop(Child);
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn capture_child() {
    let store = LiveclipStore::open(Path::new(&env::var_os("P3A_DB").unwrap())).unwrap();
    let ownership_dir = PathBuf::from(env::var_os("P3A_SCOPE").unwrap());
    let fence = TaskFence {
        task_id: env::var("P3A_TASK").unwrap(),
        owner_id: env::var("P3A_OWNER").unwrap(),
        generation: env::var("P3A_GENERATION").unwrap().parse().unwrap(),
        fence: env::var("P3A_FENCE").unwrap(),
    };
    let url = env::var("P3A_URL").unwrap();
    let native = WriterScope::open(&ownership_dir, NONCE).unwrap();
    let mut native_guard = native.try_acquire().unwrap().unwrap();
    let session = native_guard
        .begin_writer_session(writer_identity(&fence), None)
        .unwrap();
    let mut writer =
        ManagedCaptureWriter::new(session, scope(&store, &fence), fence.clone()).unwrap();
    let clock = Arc::new(FakeClock(AtomicI64::new(1000)));
    let service = Arc::new(LiveclipService::new(
        store.clone(),
        clock.clone(),
        Arc::new(Wake),
        Arc::new(NoShortGuard),
    ));
    let source = Arc::new(Source(url.clone()));
    let capture = Capture {
        storage_root: store.storage_directory().into(),
        tools: tools(),
        source: source.clone(),
        broadcast: BroadcastIdentity::ProviderStable("broadcast".into()),
        query: SourceQuery {
            room: RoomIdentity {
                provider: "loopback-hls".into(),
                room_key: "room".into(),
            },
            source_ref: url,
            preferred_quality: None,
        },
        history: service.clone(),
        disk: Arc::new(FreeSpace(u64::MAX)),
        clock: clock.clone(),
        wait: clock.clone(),
        limits: Limits::default(),
    };
    let outcome =
        service.with_guarded_capture_sink(&fence, LEASE, &NoShortGuard, |request, sink| {
            let sink = CrashSink {
                sink,
                store: &store,
                clock: &clock,
                request,
                keep_origin: env::var("P3A_CASE").unwrap() == "known",
            };
            capture.run_structured_with_writer(request, source.resolved(), &sink, &mut writer)
        });
    assert_eq!(outcome.unwrap_err().code, ErrorCode::VerificationFailed);
    assert_eq!(writer.receipt().unwrap().commands_exited_with_eof, 2);
    fs::write(ownership_dir.join("ready-to-kill"), "").unwrap();
    thread::sleep(Duration::from_secs(25));
    assert!(native.try_acquire().unwrap().is_none());
}

#[test]
fn hard_killed_hls_host_recovers_with_held_origin_and_without_origin() {
    if env::var_os("P3A_CASE").is_some() {
        capture_child();
        return;
    }
    for original_case in ["known", "unknown"] {
        let server = Loopback::with_segment(true, true);
        // All data written by the child lives under this real TEMP directory.
        let fixture = Fixture::new(&server.url, 3);
        let fence = fixture.claim();
        let root = tempfile::Builder::new()
            .prefix("录像 恢复 ")
            .tempdir()
            .unwrap();
        let db_root = root.path().join("数据库");
        fs::create_dir(&db_root).unwrap();
        let db_dir = db_root.join(fixture.store.storage_directory().file_name().unwrap());
        fs::create_dir(&db_dir).unwrap();
        let database = db_dir.join(fixture.store.database_path().file_name().unwrap());
        fixture
            .sql()
            .execute("VACUUM INTO ?1", [database.to_str().unwrap()])
            .unwrap();
        let store = LiveclipStore::open(&db_root).unwrap();
        let ownership_dir = root.path().join("录制 所有权");
        fs::create_dir(&ownership_dir).unwrap();
        let native = WriterScope::initialize(&ownership_dir, NONCE).unwrap();
        let write_scope = scope(&store, &fence);
        let mut child = KillOnDrop(
            Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "p3a::hard_killed_hls_host_recovers_with_held_origin_and_without_origin",
                    "--nocapture",
                ])
                .env("P3A_CASE", original_case)
                .env("P3A_DB", &db_root)
                .env("P3A_SCOPE", &ownership_dir)
                .env("P3A_TASK", &fence.task_id)
                .env("P3A_OWNER", &fence.owner_id)
                .env("P3A_GENERATION", fence.generation.to_string())
                .env("P3A_FENCE", &fence.fence)
                .env("P3A_URL", &server.url)
                .spawn()
                .unwrap(),
        );
        let until = Instant::now() + Duration::from_secs(15);
        while !ownership_dir.join("ready-to-kill").is_file() {
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "capture host exited before the boundary"
            );
            assert!(
                Instant::now() < until,
                "capture host did not reach the boundary"
            );
            thread::sleep(Duration::from_millis(10));
        }
        child.0.kill().unwrap();
        assert!(!child.0.wait().unwrap().success());
        fixture.expire();
        let pending = store.pending_intents(&fence).unwrap();
        let [intent] = &pending[..] else {
            panic!("one intent should survive host kill")
        };
        let Publication::Segment(segment) = &intent.publication else {
            unreachable!()
        };
        let origin = store
            .expired_capture_intent_origin(&fence, &intent.intent_id, fixture.clock.now_ms())
            .unwrap();
        assert_eq!(origin.is_some(), original_case == "known");
        let service = LiveclipService::new(
            store.clone(),
            fixture.clock.clone(),
            Arc::new(Wake),
            Arc::new(Ownership {
                scope: write_scope,
                native,
            }),
        );
        let recovery = CaptureRecovery {
            storage_root: store.storage_directory().into(),
            tools: tools(),
        };
        let adapter = ProofAdapter {
            recovery: &recovery,
            store: &store,
        };
        let batch =
            recover_recording_jobs_batch_with_held_evidence(&service, &adapter, None, 1).unwrap();
        assert_eq!(batch.recovered.len(), 1);
        assert!(batch.deferred.is_empty());
        assert!(service.media(10, None).unwrap()[0].sealed);
        assert_eq!(
            store
                .media_container_origin(&segment.metadata.media_id)
                .unwrap(),
            origin
        );
    }
}

#[test]
fn held_recovery_falls_back_for_legacy_adapter() {
    let server = Loopback::with_segment(true, true);
    let fixture = Fixture::new(&server.url, 3);
    let fence = fixture.claim();
    run_with_sink(
        &fixture,
        &fence,
        Injection::PrepareAndDisappear(IntentOrigin::Observed),
    )
    .unwrap_err();
    fixture.expire();
    let adapter = CheckedReprobe {
        recovery: &fixture.recovery,
        journal_to_remove: None,
        observed: Some(ContainerOrigin {
            stream_index: 1,
            pts: -45_902,
            numerator: 1,
            denominator: 90_000,
        }),
        calls: AtomicUsize::new(0),
    };
    let batch =
        recover_recording_jobs_batch_with_held_evidence(&fixture.service, &adapter, None, 1)
            .unwrap();
    assert_eq!(batch.recovered.len(), 1);
    assert_eq!(adapter.calls.load(Ordering::Relaxed), 1);
    assert!(fixture.service.media(10, None).unwrap()[0].sealed);
}
