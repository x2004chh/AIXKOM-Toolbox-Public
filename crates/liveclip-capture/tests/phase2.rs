mod support;

use liveclip_capture::{
    Capture, CaptureRecovery, Disk, Limits, Wait, recover_recording_jobs,
    recover_recording_jobs_batch_with_origins, recover_recording_jobs_with_origins,
};
use liveclip_service::*;
use media_process::Managed;
use serde_json::json;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tempfile::{TempDir, tempdir};

const LEASE: Duration = Duration::from_secs(30);
use support::media_tools as tools;

fn ts(signed_origin: bool) -> &'static [u8] {
    static TS: OnceLock<Vec<u8>> = OnceLock::new();
    static SIGNED_TS: OnceLock<Vec<u8>> = OnceLock::new();
    let fixture = if signed_origin { &SIGNED_TS } else { &TS };
    fixture.get_or_init(|| {
        let dir = tempdir().unwrap();
        let file = dir.path().join("test.ts");
        let mut ffmpeg = Command::new(tools().ffmpeg);
        ffmpeg.args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=96x64:rate=10",
        ]);
        if signed_origin {
            ffmpeg.args([
                "-f",
                "lavfi",
                "-i",
                "sine=sample_rate=48000",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-c:a",
                "mp2",
                "-bf",
                "0",
                "-output_ts_offset",
                "-0.5",
                "-mpegts_copyts",
                "1",
                "-muxdelay",
                "0",
                "-avoid_negative_ts",
                "disabled",
            ]);
        }
        ffmpeg
            .args(["-t", "1", "-c:v", "mpeg2video", "-f", "mpegts"])
            .arg(&file);
        let result = Managed::spawn(&mut ffmpeg)
            .unwrap()
            .finish(Duration::from_secs(15))
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let mut bytes = fs::read(file).unwrap();
        let mut padding = [0xff; 188];
        padding[..4].copy_from_slice(&[0x47, 0x1f, 0xff, 0x10]);
        bytes.extend_from_slice(&padding);
        bytes
    })
}

struct Loopback {
    url: String,
    available: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Loopback {
    fn new(available: bool) -> Self {
        Self::with_segment(available, false)
    }

    fn with_segment(available: bool, signed_origin: bool) -> Self {
        Self::with_playlist(available, signed_origin, false)
    }

    fn with_playlist(available: bool, signed_origin: bool, discontinuity: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/live.m3u8", listener.local_addr().unwrap());
        let available = Arc::new(AtomicBool::new(available));
        let shutdown = Arc::new(AtomicBool::new(false));
        let signal = shutdown.clone();
        let online = available.clone();
        let worker = thread::spawn(move || {
            while !signal.load(Ordering::Relaxed) {
                let (mut stream, _) = match listener.accept() {
                    Ok(conn) => conn,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(error) => panic!("{error}"),
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let (status, body) = match line.split_whitespace().nth(1) {
                    Some("/live.m3u8") if !online.load(Ordering::Relaxed) => {
                        ("503 Service Unavailable", &b""[..])
                    }
                    Some("/live.m3u8") if discontinuity => (
                        "200 OK",
                        &b"#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1,\n/0.ts\n#EXT-X-DISCONTINUITY\n#EXTINF:1,\n/1.ts\n#EXT-X-ENDLIST\n"[..],
                    ),
                    Some("/live.m3u8") => (
                        "200 OK",
                        &b"#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1,\n/0.ts\n#EXT-X-ENDLIST\n"[..],
                    ),
                    Some("/0.ts" | "/1.ts") => ("200 OK", ts(signed_origin)),
                    _ => panic!("unexpected loopback path"),
                };
                let mut header = String::new();
                while reader.read_line(&mut header).unwrap() > 0 && header != "\r\n" {
                    header.clear();
                }
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(body).unwrap();
            }
        });
        Self {
            url,
            available,
            shutdown,
            worker: Some(worker),
        }
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        self.worker.take().unwrap().join().unwrap();
    }
}

struct FakeClock(AtomicI64);

impl Clock for FakeClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::Relaxed)
    }
}

impl Wait for FakeClock {
    fn sleep(&self, duration: Duration) {
        self.0
            .fetch_add(duration.as_millis() as i64, Ordering::Relaxed);
    }
}

struct FreeSpace(u64);
impl Disk for FreeSpace {
    fn available(&self, _: &Path) -> io::Result<u64> {
        Ok(self.0)
    }
}

struct Wake;
impl EventWake for Wake {
    fn wake(&self) {}
}

struct Reclaimed;
impl WriterGuard for Reclaimed {
    fn previous_owner_status(&self, _: &TaskFence) -> TaskResult<PreviousOwnerStatus> {
        Ok(PreviousOwnerStatus::Reclaimed)
    }
}
impl WriterOwnershipPort for Reclaimed {
    fn acquire(&self, _: &WriteScope) -> TaskResult<Box<dyn WriterGuard>> {
        Ok(Box::new(Self))
    }
}

struct Source(String);
impl Source {
    fn resolved(&self) -> ResolvedSource {
        ResolvedSource {
            opaque_handle: self.0.clone(),
            stable_broadcast_id: Some("broadcast".into()),
            actual_quality: None,
        }
    }
}
impl SourcePort for Source {
    fn capabilities(&self) -> SourceCapabilities {
        SourceCapabilities {
            provider: "loopback-hls".into(),
            requires_authorization: false,
            supports_stable_broadcast_id: true,
        }
    }
    fn observe(&self, _: &SourceQuery) -> TaskResult<SourceObservation> {
        Ok(SourceObservation::Live(self.resolved()))
    }
    fn refresh(&self, _: &SourceQuery, _: &BroadcastIdentity) -> TaskResult<ResolvedSource> {
        Ok(self.resolved())
    }
}

struct Fixture {
    _root: TempDir,
    store: LiveclipStore,
    service: Arc<LiveclipService>,
    clock: Arc<FakeClock>,
    capture: Capture,
    recovery: CaptureRecovery,
    source: Arc<Source>,
    id: String,
}

impl Fixture {
    fn new(entry: &str, max_attempts: u32) -> Self {
        let root = tempdir().unwrap();
        let store = LiveclipStore::open(root.path()).unwrap();
        let clock = Arc::new(FakeClock(AtomicI64::new(1000)));
        let service = Arc::new(LiveclipService::new(
            LiveclipStore::open(root.path()).unwrap(),
            clock.clone(),
            Arc::new(Wake),
            Arc::new(Reclaimed),
        ));
        let source = Arc::new(Source(entry.into()));
        let provider = source.capabilities().provider;
        let room = service
            .mutate_room(
                &RevisionRequest {
                    request_id: "room".into(),
                    expected_revision: 0,
                },
                &MonitorChange::Create(RoomSettings {
                    provider: provider.clone(),
                    room_key: "room".into(),
                    display_name: "HLS fixture".into(),
                    source_ref: "fixture".into(),
                    media_settings: json!({}),
                    route_settings: json!([{"lane":"product","parameters":{}}]),
                }),
            )
            .unwrap();
        let room = service
            .mutate_room(
                &RevisionRequest {
                    request_id: "arm".into(),
                    expected_revision: room.revision,
                },
                &MonitorChange::SetArmed {
                    room_id: room.room_id,
                    armed: true,
                },
            )
            .unwrap();
        let broadcast = BroadcastIdentity::ProviderStable("broadcast".into());
        service
            .claim_broadcast(&BroadcastClaim {
                room_id: room.room_id,
                identity: broadcast.clone(),
                recording_task: TaskSubmission {
                    request_id: "recording".into(),
                    kind: TaskKind::Recording,
                    input_version: 1,
                    input: json!({}),
                    max_attempts,
                },
            })
            .unwrap();
        let id = service
            .snapshot()
            .unwrap()
            .recordings
            .remove(0)
            .recording_id;
        let storage_root = store.storage_directory().to_path_buf();
        let capture = Capture {
            storage_root: storage_root.clone(),
            tools: tools(),
            source: source.clone(),
            broadcast,
            query: SourceQuery {
                room: RoomIdentity {
                    provider,
                    room_key: "room".into(),
                },
                source_ref: entry.into(),
                preferred_quality: None,
            },
            history: service.clone(),
            disk: Arc::new(FreeSpace(u64::MAX)),
            clock: clock.clone(),
            wait: clock.clone(),
            limits: Limits::default(),
        };
        Self {
            _root: root,
            store,
            service,
            clock,
            capture,
            recovery: CaptureRecovery {
                storage_root,
                tools: tools(),
            },
            source,
            id,
        }
    }

    fn claim(&self) -> TaskFence {
        self.service
            .claim("worker", LEASE)
            .unwrap()
            .unwrap()
            .lease
            .identity
    }

    fn run(&self, fence: &TaskFence) -> TaskResult<CaptureTermination> {
        self.service
            .run_capture_structured(fence, self.source.resolved(), &self.capture, LEASE)
    }

    fn expire(&self) {
        self.clock.0.fetch_add(30_001, Ordering::Relaxed);
    }

    fn sql(&self) -> rusqlite::Connection {
        rusqlite::Connection::open_with_flags(
            self.store.database_path(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap()
    }

    fn current_work(&self, fence: &TaskFence) -> RecordingWork {
        self.store
            .recording_work(fence, self.clock.now_ms())
            .unwrap()
    }
}

#[derive(Clone, Copy)]
enum IntentOrigin {
    Observed,
    Different,
    Unknown,
}

enum Injection {
    PrepareAndDisappear(IntentOrigin),
    DatabaseFull,
    None,
}

/// For the crash fixtures, interrupt exactly after the L1 intent transaction.
struct Sink<'a> {
    fixture: &'a Fixture,
    fence: &'a TaskFence,
    attempt: u64,
    injection: Injection,
}

impl JobControl for Sink<'_> {
    fn heartbeat(&self) -> TaskResult<()> {
        if matches!(self.injection, Injection::DatabaseFull) {
            return Err(TaskError {
                code: ErrorCode::DiskFull,
                message: "fixture SQLite full".into(),
                retryable: false,
                retry_at_ms: None,
            });
        }
        self.fixture
            .service
            .heartbeat(self.fence, LEASE)
            .map(|_| ())
    }

    fn checkpoint(&self, checkpoint: &Checkpoint) -> TaskResult<CheckpointDecision> {
        self.fixture.service.checkpoint(self.fence, checkpoint)
    }
}

impl CaptureSink for Sink<'_> {
    fn stop_mode(&self) -> TaskResult<Option<StopMode>> {
        Ok(None)
    }
    fn mark_write(&self) -> TaskResult<()> {
        self.fixture
            .store
            .mark_recording_write(self.fence, self.fixture.clock.now_ms())
    }
    fn report_gap(&self, _: &GapObservation) -> TaskResult<()> {
        panic!("this sink supports durable gap IDs")
    }
    fn begin_gap(&self, key: &str, observation: &GapObservation) -> TaskResult<String> {
        self.fixture.service.begin_gap(self.fence, key, observation)
    }
    fn end_gap(&self, gap: &str, end: u64) -> TaskResult<()> {
        self.fixture.service.end_gap(self.fence, gap, end)
    }
    fn seal_segment(&self, segment: &ClosedSegment) -> TaskResult<SegmentReceipt> {
        self.seal(segment, None)
    }

    fn seal_segment_classified(&self, segment: &ClosedSegment) -> TaskResult<SegmentReceipt> {
        self.seal(segment, None)
    }

    fn seal_segment_with_origin(
        &self,
        segment: &ClosedSegment,
        origin: ContainerOrigin,
    ) -> TaskResult<SegmentReceipt> {
        self.seal(segment, Some(origin))
    }
}

impl Sink<'_> {
    fn seal(
        &self,
        segment: &ClosedSegment,
        origin: Option<ContainerOrigin>,
    ) -> TaskResult<SegmentReceipt> {
        if let Injection::PrepareAndDisappear(intent_origin) = self.injection {
            let origin = match intent_origin {
                IntentOrigin::Observed => origin,
                IntentOrigin::Different => {
                    let mut origin = origin.expect("signed fixture must have a container origin");
                    origin.pts += 1;
                    Some(origin)
                }
                IntentOrigin::Unknown => None,
            };
            let media = &segment.media;
            self.fixture
                .store
                .prepare_intent_with_origin(
                    self.fence,
                    &Publication::Segment(Box::new(SegmentPublication {
                        recording_id: self.fixture.id.clone(),
                        attempt: self.attempt,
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
                        dispatch: Vec::new(),
                    })),
                    origin,
                    self.fixture.clock.now_ms(),
                )
                .unwrap();
            return Err(TaskError {
                code: ErrorCode::StaleFence,
                message: "simulated crash after intent commit".into(),
                retryable: false,
                retry_at_ms: None,
            });
        }
        match origin {
            Some(origin) => self
                .fixture
                .service
                .seal_segment_with_origin(self.fence, segment, origin),
            None => self
                .fixture
                .service
                .seal_segment_classified(self.fence, segment),
        }
    }
}

fn run_with_sink(
    fixture: &Fixture,
    fence: &TaskFence,
    injection: Injection,
) -> TaskResult<CaptureTermination> {
    let work = fixture.current_work(fence);
    fs::create_dir_all(fixture.store.storage_directory().join(&work.relative_dir)).unwrap();
    fixture.capture.run_structured(
        &CaptureRequest {
            recording_id: fixture.id.clone(),
            attempt: work.view.attempt,
            next_segment: work.view.next_segment,
            config_version: work.config_version,
            relative_dir: work.relative_dir,
            route: Vec::new(),
        },
        fixture.source.resolved(),
        &Sink {
            fixture,
            fence,
            attempt: work.view.attempt,
            injection,
        },
    )
}

enum CrashCase {
    Pending,
    Stopped(StopMode),
    Exhausted,
    Foreign,
    Fingerprint,
    ExtraTail,
    MissingJournal,
}

fn crash_case(case: CrashCase, expected_state: &str, expected_task: TaskState, dispatch: usize) {
    let server = Loopback::new(true);
    let fixture = Fixture::new(
        &server.url,
        if matches!(case, CrashCase::Exhausted) {
            1
        } else {
            3
        },
    );
    let fence = fixture.claim();
    assert_eq!(
        run_with_sink(
            &fixture,
            &fence,
            Injection::PrepareAndDisappear(IntentOrigin::Observed),
        )
        .unwrap_err()
        .code,
        ErrorCode::StaleFence
    );
    let mut intents = fixture.store.pending_intents(&fence).unwrap();
    assert_eq!(intents.len(), 1);
    let Publication::Segment(segment) = intents.remove(0).publication else {
        panic!("expected a segment")
    };
    let staged = fixture
        .store
        .storage_directory()
        .join(&segment.staging_relative_path);
    let final_file = fixture
        .store
        .storage_directory()
        .join(&segment.destination_relative_path);
    assert!(staged.is_file());
    assert!(!final_file.exists());
    let expected_bytes = fs::read(&staged).unwrap();
    match case {
        CrashCase::Stopped(mode) => {
            fixture.service.stop_recording(&fixture.id, mode).unwrap();
        }
        CrashCase::Foreign => fs::write(&final_file, &expected_bytes).unwrap(),
        CrashCase::Fingerprint => {
            // Keep the journal and length valid, change a byte covered by the SHA-256.
            let mut changed = expected_bytes.clone();
            *changed.last_mut().unwrap() ^= 1;
            fs::write(&staged, changed).unwrap();
        }
        CrashCase::ExtraTail => {
            let mut out = fs::File::options().append(true).open(&staged).unwrap();
            out.write_all(b"tail with no journal commit").unwrap();
        }
        CrashCase::MissingJournal => {
            let journal = format!("{:020}-{:020}.progress", segment.attempt, 0);
            fs::remove_file(staged.with_file_name(journal)).unwrap();
        }
        _ => {}
    }
    let staged_before = fs::read(&staged).unwrap();
    let unknown_tail =
        staged.with_file_name("00000000000000000001-00000000000000001000.partial.ts");
    fs::write(&unknown_tail, b"uncommitted bytes").unwrap();
    fixture.expire();
    let recovered = recover_recording_jobs(&fixture.service, Some(&fixture.recovery)).unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].state, expected_task);
    assert!(
        recover_recording_jobs(&fixture.service, Some(&fixture.recovery))
            .unwrap()
            .is_empty()
    );
    assert_eq!(fs::read(&staged).unwrap(), staged_before);
    assert_eq!(fs::read(&unknown_tail).unwrap(), b"uncommitted bytes");

    let sql = fixture.sql();
    let state: String = sql
        .query_one("SELECT state FROM live_file_intent", [], |row| row.get(0))
        .unwrap();
    let media: usize = sql
        .query_one(
            "SELECT count(*) FROM live_media WHERE seal_state='sealed'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let dispatched: usize = sql
        .query_one("SELECT count(*) FROM live_dispatch", [], |row| row.get(0))
        .unwrap();
    assert_eq!(state, expected_state);
    if expected_state == "published" {
        let origin = fixture
            .store
            .media_container_origin(&segment.metadata.media_id)
            .unwrap()
            .expect("recovery preserves the origin recorded in the intent");
        assert_eq!(Some(origin.pts), segment.metadata.first_pts);
        assert_eq!(
            Some((origin.numerator, origin.denominator)),
            segment.metadata.timebase
        );
    }
    assert_eq!(media, usize::from(state == "published"));
    assert_eq!(dispatched, dispatch);
    if state == "published" || matches!(case, CrashCase::Foreign) {
        assert_eq!(fs::read(&final_file).unwrap(), expected_bytes);
    } else {
        assert!(!final_file.exists());
    }
}

#[test]
fn prepared_intent_publishes_before_requeue() {
    crash_case(CrashCase::Pending, "published", TaskState::Queued, 0);
}

#[test]
fn durable_stop_is_applied_after_recovery() {
    crash_case(
        CrashCase::Stopped(StopMode::SaveOnly),
        "published",
        TaskState::Cancelled,
        0,
    );
    crash_case(
        CrashCase::Stopped(StopMode::SaveAndDispatch),
        "published",
        TaskState::Cancelled,
        1,
    );
}

#[test]
fn exhausted_lease_seals_before_failing() {
    crash_case(CrashCase::Exhausted, "published", TaskState::Failed, 0);
}

#[test]
fn same_bytes_at_foreign_destination_do_not_prove_identity() {
    crash_case(CrashCase::Foreign, "conflict", TaskState::Queued, 0);
}

#[test]
fn wrong_staging_fingerprint_stays_partial() {
    crash_case(CrashCase::Fingerprint, "partial", TaskState::Queued, 0);
}

#[test]
fn no_recovery_without_exact_journal_boundary() {
    crash_case(CrashCase::ExtraTail, "partial", TaskState::Queued, 0);
    crash_case(CrashCase::MissingJournal, "partial", TaskState::Queued, 0);
}

struct CheckedReprobe<'a> {
    recovery: &'a CaptureRecovery,
    journal_to_remove: Option<&'a Path>,
    observed: Option<ContainerOrigin>,
    calls: AtomicUsize,
}

impl CaptureRecoveryPort for CheckedReprobe<'_> {
    fn verify_staging(
        &self,
        request: &CaptureRecoveryRequest,
    ) -> TaskResult<Vec<VerifiedCaptureStaging>> {
        self.recovery.verify_staging(request)
    }

    fn verify_container_origin(
        &self,
        request: &CaptureRecoveryRequest,
        intent: &CaptureRecoveryIntent,
        expected: ContainerOrigin,
    ) -> TaskResult<Option<ContainerOrigin>> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        if let Some(journal) = self.journal_to_remove {
            // Lose the staging ownership evidence after successful fingerprint verification.
            fs::remove_file(journal).unwrap();
        }
        let observed = self
            .recovery
            .verify_container_origin(request, intent, expected)?;
        assert_eq!(observed, self.observed);
        Ok(observed)
    }
}

#[derive(Clone, Copy)]
enum OriginRecovery {
    Sweep,
    Batch,
    JournalLoss,
    Legacy,
}

fn crash_with_origin(
    intent_origin: IntentOrigin,
    recovery: OriginRecovery,
    tamper_fingerprint: bool,
    expected_state: IntentState,
) {
    let server = Loopback::with_segment(true, true);
    let fixture = Fixture::new(&server.url, 3);
    let fence = fixture.claim();
    let work = fixture.current_work(&fence);
    assert_eq!(
        run_with_sink(
            &fixture,
            &fence,
            Injection::PrepareAndDisappear(intent_origin),
        )
        .unwrap_err()
        .code,
        ErrorCode::StaleFence
    );
    let intents = fixture.store.pending_intents(&fence).unwrap();
    let [intent] = &intents[..] else {
        panic!("expected one prepared intent");
    };
    let Publication::Segment(segment) = &intent.publication else {
        panic!("expected a segment");
    };
    assert_eq!(intent.state, IntentState::Prepared);
    let staged = fixture
        .store
        .storage_directory()
        .join(&segment.staging_relative_path);
    let destination = fixture
        .store
        .storage_directory()
        .join(&segment.destination_relative_path);
    assert!(!destination.exists());
    if tamper_fingerprint {
        // Change only the payload of a TS null packet.
        let mut bytes = fs::read(&staged).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&staged, bytes).unwrap();
    }
    fixture.expire();
    let original = fixture
        .store
        .expired_capture_intent_origin(&fence, &intent.intent_id, fixture.clock.now_ms())
        .unwrap();
    let observed = ContainerOrigin {
        stream_index: 1,
        pts: -45_902,
        numerator: 1,
        denominator: 90_000,
    };
    assert_eq!(
        original,
        match intent_origin {
            IntentOrigin::Observed => Some(observed),
            IntentOrigin::Different => Some(ContainerOrigin {
                pts: observed.pts + 1,
                ..observed
            }),
            IntentOrigin::Unknown => None,
        }
    );
    let journal = staged.with_file_name(format!("{:020}-{:020}.progress", work.view.attempt, 0));
    let recovered = match recovery {
        OriginRecovery::Sweep | OriginRecovery::JournalLoss => {
            let journal_loss = matches!(recovery, OriginRecovery::JournalLoss);
            let adapter = CheckedReprobe {
                recovery: &fixture.recovery,
                journal_to_remove: journal_loss.then_some(journal.as_path()),
                observed: (!journal_loss).then_some(observed),
                calls: AtomicUsize::new(0),
            };
            let recovered =
                recover_recording_jobs_with_origins(&fixture.service, Some(&adapter)).unwrap();
            assert_eq!(
                adapter.calls.load(Ordering::Relaxed),
                usize::from(original.is_some())
            );
            recovered
        }
        OriginRecovery::Batch => {
            let batch = recover_recording_jobs_batch_with_origins(
                &fixture.service,
                &fixture.recovery,
                None,
                1,
            )
            .unwrap();
            assert!(batch.deferred.is_empty());
            assert!(batch.next.is_none());
            batch.recovered
        }
        OriginRecovery::Legacy => {
            recover_recording_jobs(&fixture.service, Some(&fixture.recovery)).unwrap()
        }
    };
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].task_id, fence.task_id);
    assert_eq!(recovered[0].state, TaskState::Queued);
    let sealed = expected_state == IntentState::Published;
    let state: String = fixture
        .sql()
        .query_one(
            "SELECT state FROM live_file_intent WHERE intent_id = ?1",
            [&intent.intent_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(state, if sealed { "published" } else { "partial" });
    assert_eq!(destination.is_file(), sealed);
    assert_eq!(fixture.service.media(10, None).unwrap()[0].sealed, sealed);
    let stored = fixture
        .store
        .media_container_origin(&segment.metadata.media_id)
        .unwrap();
    assert_eq!(stored, original.filter(|_| sealed));
    if let (Some(stored), Some(original)) = (stored, original) {
        assert_eq!(stored.stream_index, original.stream_index);
        assert_eq!(stored.pts, original.pts);
        assert_eq!(stored.numerator, original.numerator);
        assert_eq!(stored.denominator, original.denominator);
    }
}

#[test]
fn signed_origin_reprobe_recovers_the_original_evidence() {
    crash_with_origin(
        IntentOrigin::Observed,
        OriginRecovery::Batch,
        false,
        IntentState::Published,
    );
}

#[test]
fn different_reprobed_origin_stays_partial() {
    crash_with_origin(
        IntentOrigin::Different,
        OriginRecovery::Sweep,
        false,
        IntentState::Partial,
    );
}

#[test]
fn missing_origin_evidence_after_fingerprint_verification_stays_partial() {
    crash_with_origin(
        IntentOrigin::Observed,
        OriginRecovery::JournalLoss,
        false,
        IntentState::Partial,
    );
}

#[test]
fn intent_without_origin_still_requires_the_original_fingerprint() {
    for (tampered, state) in [
        (false, IntentState::Published),
        (true, IntentState::Partial),
    ] {
        crash_with_origin(
            IntentOrigin::Unknown,
            OriginRecovery::Sweep,
            tampered,
            state,
        );
    }
}

#[test]
fn legacy_recovery_still_publishes_on_fingerprint_despite_origin_mismatch() {
    crash_with_origin(
        IntentOrigin::Different,
        OriginRecovery::Legacy,
        false,
        IntentState::Published,
    );
}

#[test]
fn low_disk_is_a_structured_terminal() {
    let mut fixture = Fixture::new("http://127.0.0.1:1/live.m3u8", 1);
    fixture.capture.disk = Arc::new(FreeSpace(0));
    let fence = fixture.claim();
    assert_eq!(fixture.run(&fence).unwrap(), CaptureTermination::DiskLow);
    assert_eq!(
        fixture
            .service
            .capture_status(&fixture.id)
            .unwrap()
            .terminal,
        Some(CaptureTerminalReason::DiskLow)
    );
}

#[test]
fn sqlite_full_from_database_only_sink_is_a_structured_terminal() {
    let fixture = Fixture::new("http://127.0.0.1:1/live.m3u8", 1);
    let fence = fixture.claim();
    let terminal = run_with_sink(&fixture, &fence, Injection::DatabaseFull).unwrap();
    assert_eq!(terminal, CaptureTermination::DbNoSpace);
    fixture
        .service
        .finish_capture_with(&fence, terminal)
        .unwrap();
    assert_eq!(
        fixture.service.recording_disk_state(&fixture.id).unwrap(),
        CaptureDiskState::DbNoSpace
    );
}

#[test]
fn endlist_is_a_structured_source_end() {
    let server = Loopback::new(true);
    let fixture = Fixture::new(&server.url, 1);
    let fence = fixture.claim();
    assert_eq!(
        fixture.run(&fence).unwrap(),
        CaptureTermination::SourceEnded
    );
    assert_eq!(
        fixture
            .service
            .capture_status(&fixture.id)
            .unwrap()
            .terminal,
        Some(CaptureTerminalReason::SourceEnded)
    );
    assert_eq!(fixture.service.media(10, None).unwrap().len(), 1);
}

#[test]
fn transient_interruption_commits_the_retry_time() {
    let server = Loopback::new(false);
    let mut fixture = Fixture::new(&server.url, 3);
    fixture.capture.limits.max_reconnects = 0;
    let fence = fixture.claim();
    assert_eq!(
        fixture.run(&fence).unwrap(),
        CaptureTermination::Interrupted {
            retry_at_ms: Some(3000)
        }
    );
    let task = fixture.service.task(&fence.task_id).unwrap();
    assert_eq!(task.state, TaskState::Queued);
    assert_eq!(task.error.unwrap().retry_at_ms, Some(3000));
    let view = fixture.service.capture_status(&fixture.id).unwrap();
    assert_eq!(view.gaps.len(), 1);
    assert!(view.gaps[0].end_ms.is_none());
    assert_eq!(view.terminal, Some(CaptureTerminalReason::Interrupted));
}

#[test]
fn interrupted_capture_reuses_the_gap_id_after_reclaim() {
    let server = Loopback::new(false);
    let mut fixture = Fixture::new(&server.url, 3);
    fixture.capture.limits.max_reconnects = 0;
    let first = fixture.claim();
    let termination = run_with_sink(&fixture, &first, Injection::None).unwrap();
    assert_eq!(
        termination,
        CaptureTermination::Interrupted {
            retry_at_ms: Some(3000)
        }
    );
    let gaps = fixture.service.recording_gaps(&fixture.id).unwrap();
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].end_ms, None);
    fixture.expire();
    assert_eq!(
        recover_recording_jobs(&fixture.service, Some(&fixture.recovery)).unwrap()[0].state,
        TaskState::Queued
    );

    server.available.store(true, Ordering::Relaxed);
    let next = fixture.claim();
    assert_eq!(
        run_with_sink(&fixture, &next, Injection::None).unwrap(),
        CaptureTermination::SourceEnded
    );
    let reopened = fixture.service.recording_gaps(&fixture.id).unwrap();
    assert_eq!(reopened.len(), 1);
    assert_eq!(reopened[0].gap_id, gaps[0].gap_id);
    let end = reopened[0].end_ms.unwrap();
    fixture
        .service
        .end_gap(&next, &reopened[0].gap_id, end)
        .unwrap();
    fixture
        .service
        .end_gap(&next, &reopened[0].gap_id, end)
        .unwrap();
}
#[path = "p3a/mod.rs"]
mod p3a;

#[test]
fn fresh_piece_persists_signed_pts_and_sequence_projection() {
    let server = Loopback::with_playlist(true, true, true);
    let fixture = Fixture::new(&server.url, 2);
    let fence = fixture.claim();
    fixture.run(&fence).unwrap();
    let db = fixture.sql();
    let mut stmt = db
        .prepare(
            "SELECT media_id,capture_projection_json FROM live_media WHERE seal_state='sealed'
         ORDER BY segment",
        )
        .unwrap();
    let pieces = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(pieces.len(), 2);
    for (sequence, (media, projection)) in pieces.into_iter().enumerate() {
        let evidence: serde_json::Value = serde_json::from_str(&projection).unwrap();
        assert_eq!(evidence["source"]["attempt"], 1);
        assert_eq!(evidence["source"]["first_sequence"], sequence);
        assert_eq!(evidence["source"]["last_sequence"], sequence);
        assert_eq!(evidence["origin"]["pts"], -45_902);
        assert_eq!(evidence["origin"]["denominator"], 90_000);
        assert!(evidence["source"]["last_pts"].as_i64().unwrap() > -45_902);
        assert!(
            fixture
                .service
                .capture_asr_projection_prefix_ms(&media)
                .unwrap()
                .is_some()
        );
    }
    let (boundary, end): (String, Option<u64>) = db
        .query_one(
            "SELECT capture_boundary_json,end_ms FROM live_gap",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let evidence: serde_json::Value = serde_json::from_str(&boundary).unwrap();
    assert_eq!(evidence[0], 1);
    assert_eq!(evidence[1]["first_segment_after"], 1);
    assert_eq!(evidence[1]["next_source_sequence"], 1);
    assert_eq!(evidence[1]["discontinuity"], true);
    assert!(end.is_some());
}
