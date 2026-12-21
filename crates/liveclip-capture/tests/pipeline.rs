mod support;

use liveclip_capture::{Capture, Disk, Limits, ThreadWait, Wait, observe_and_claim};
use liveclip_service::*;
use media_process::Managed;
use serde_json::json;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tempfile::{TempDir, tempdir};

const LEASE: Duration = Duration::from_secs(30);
const RESERVE: u64 = 1_000_000;
const CRASH_ROOT: &str = "AIXKOM_L3_CRASH_FIXTURE_ROOT";
const CRASH_URL: &str = "AIXKOM_L3_CRASH_FIXTURE_URL";

struct TestClock(AtomicI64);
impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::Relaxed)
    }
}
impl Wait for TestClock {
    fn sleep(&self, duration: Duration) {
        self.0
            .fetch_add(duration.as_millis() as i64, Ordering::Relaxed);
    }
}

struct Wake;
impl EventWake for Wake {
    fn wake(&self) {}
}

#[derive(Default)]
struct Ownership {
    reclaimed: Arc<AtomicBool>,
    inspections: Arc<AtomicUsize>,
}
struct Guard(Arc<AtomicBool>, Arc<AtomicUsize>);
impl WriterGuard for Guard {
    fn previous_owner_status(&self, _: &TaskFence) -> TaskResult<PreviousOwnerStatus> {
        self.1.fetch_add(1, Ordering::Relaxed);
        Ok(if self.0.load(Ordering::Relaxed) {
            PreviousOwnerStatus::Reclaimed
        } else {
            PreviousOwnerStatus::Active
        })
    }
}
impl WriterOwnershipPort for Ownership {
    fn acquire(&self, _: &WriteScope) -> TaskResult<Box<dyn WriterGuard>> {
        Ok(Box::new(Guard(
            self.reclaimed.clone(),
            self.inspections.clone(),
        )))
    }
}

struct Space;
impl Disk for Space {
    fn available(&self, _: &Path) -> io::Result<u64> {
        Ok(u64::MAX)
    }
}
struct Pressure(Arc<AtomicBool>);
impl Disk for Pressure {
    fn available(&self, _: &Path) -> io::Result<u64> {
        Ok(if self.0.load(Ordering::Relaxed) {
            0
        } else {
            u64::MAX
        })
    }
}

struct Source {
    entry: String,
    clock: Arc<TestClock>,
    refreshes: Mutex<Vec<i64>>,
}
impl Source {
    fn resolved(&self) -> ResolvedSource {
        ResolvedSource {
            opaque_handle: self.entry.clone(),
            stable_broadcast_id: Some("fixture-live".into()),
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
    fn observe(&self, query: &SourceQuery) -> TaskResult<SourceObservation> {
        assert_eq!(query.source_ref, self.entry);
        Ok(SourceObservation::Live(self.resolved()))
    }
    fn refresh(
        &self,
        query: &SourceQuery,
        broadcast: &BroadcastIdentity,
    ) -> TaskResult<ResolvedSource> {
        assert_eq!(query.source_ref, self.entry);
        assert_eq!(
            broadcast,
            &BroadcastIdentity::ProviderStable("fixture-live".into())
        );
        self.refreshes.lock().unwrap().push(self.clock.now_ms());
        Ok(self.resolved())
    }
}

struct Reply {
    status: &'static str,
    extra: &'static str,
    body: Vec<u8>,
}
impl Reply {
    fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: "200 OK",
            extra: "",
            body: body.into(),
        }
    }
}

struct Server {
    entry: String,
    shutdown: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}
impl Server {
    fn start(reply: impl Fn(&str) -> Reply + Send + 'static) -> Self {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let entry = format!("http://{}/live.m3u8", socket.local_addr().unwrap());
        socket.set_nonblocking(true).unwrap();
        let shutdown = Arc::new(AtomicBool::new(false));
        let exit = shutdown.clone();
        let worker = thread::spawn(move || {
            while !exit.load(Ordering::Relaxed) {
                let (mut stream, _) = match socket.accept() {
                    Ok(pair) => pair,
                    Err(problem) if problem.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(problem) => panic!("{problem}"),
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(&stream);
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap() == 0 || header == "\r\n" {
                        break;
                    }
                }
                let Some(path) = first.split_whitespace().nth(1) else {
                    continue;
                };
                let reply = reply(path);
                if reply.status == "drop" {
                    continue;
                }
                let _ = write!(
                    stream,
                    "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n",
                    reply.status,
                    reply.body.len(),
                    reply.extra
                );
                let _ = stream.write_all(&reply.body);
            }
        });
        Self {
            entry,
            shutdown,
            worker: Some(worker),
        }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        self.worker.take().unwrap().join().unwrap();
    }
}

use support::media_tools;

fn clips() -> &'static [Vec<u8>] {
    static CLIPS: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    CLIPS.get_or_init(|| {
        let root = tempdir().unwrap();
        let mut command = Command::new(media_tools().ffmpeg);
        command
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=96x64:rate=10",
                "-t",
                "6",
                "-an",
                "-c:v",
                "mpeg2video",
                "-g",
                "10",
                "-bf",
                "0",
                "-f",
                "hls",
                "-hls_time",
                "1",
                "-hls_list_size",
                "0",
                "-hls_segment_filename",
            ])
            .arg(root.path().join("%02d.ts"))
            .arg(root.path().join("index.m3u8"));
        let output = Managed::spawn(&mut command)
            .unwrap()
            .finish(Duration::from_secs(20))
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        (0..6)
            .map(|n| fs::read(root.path().join(format!("{n:02}.ts"))).unwrap())
            .collect()
    })
}

fn playlist(first: usize, count: usize, ended: bool) -> Reply {
    let mut text = format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:{first}\n");
    for n in first..first + count {
        text.push_str(&format!("#EXTINF:1.0,\n/{n}.ts\n"));
    }
    if ended {
        text.push_str("#EXT-X-ENDLIST\n");
    }
    Reply::ok(text)
}

fn segment(path: &str) -> Reply {
    let index: usize = path
        .trim_start_matches('/')
        .trim_end_matches(".ts")
        .parse()
        .unwrap();
    Reply::ok(clips()[index].clone())
}

fn submission(id: &str, kind: TaskKind) -> TaskSubmission {
    TaskSubmission {
        request_id: id.into(),
        kind,
        input_version: 1,
        input: json!({}),
        max_attempts: 3,
    }
}

struct Fixture {
    root: TempDir,
    service: Arc<LiveclipService>,
    clock: Arc<TestClock>,
    ownership: Arc<Ownership>,
    capture: Capture,
    source: Arc<Source>,
    receipt: SubmissionReceipt,
    recording: RecordingView,
}
impl Fixture {
    fn new(entry: &str) -> Self {
        let root = tempdir().unwrap();
        let (service, clock, ownership, capture, source) = setup(root.path(), entry);
        let room = service
            .mutate_room(
                &RevisionRequest {
                    request_id: "room".into(),
                    expected_revision: 0,
                },
                &MonitorChange::Create(RoomSettings {
                    provider: capture.query.room.provider.clone(),
                    room_key: capture.query.room.room_key.clone(),
                    display_name: "offline fixture".into(),
                    source_ref: "test-room".into(),
                    media_settings: json!({}),
                    route_settings: json!([{"lane":"product","parameters":{"frozen":true}}]),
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
        let (receipt, _) = observe_and_claim(
            source.as_ref(),
            service.as_ref(),
            &capture.query,
            &room.room_id,
            submission("recording", TaskKind::Recording),
        )
        .unwrap()
        .unwrap();
        let (duplicate, _) = observe_and_claim(
            source.as_ref(),
            service.as_ref(),
            &capture.query,
            &room.room_id,
            submission("duplicate-recording", TaskKind::Recording),
        )
        .unwrap()
        .unwrap();
        assert_eq!(receipt.task_id, duplicate.task_id);
        assert!(!duplicate.created);
        let recording = service.snapshot().unwrap().recordings.remove(0);
        Self {
            root,
            service,
            clock,
            ownership,
            capture,
            source,
            receipt,
            recording,
        }
    }

    fn run(&self) -> TaskResult<CaptureExit> {
        let task = self.service.claim("test-capture-worker", LEASE)?.unwrap();
        assert_eq!(task.lease.identity.task_id, self.receipt.task_id);
        self.service.run_capture(
            &task.lease.identity,
            self.source.resolved(),
            &self.capture,
            LEASE,
        )
    }

    fn sealed(&self) -> Vec<MediaView> {
        self.service
            .media(100, None)
            .unwrap()
            .into_iter()
            .filter(|media| media.sealed)
            .collect()
    }

    fn sql(&self) -> rusqlite::Connection {
        let store = LiveclipStore::open(self.root.path()).unwrap();
        rusqlite::Connection::open_with_flags(
            store.database_path(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap()
    }
}
type Setup = (
    Arc<LiveclipService>,
    Arc<TestClock>,
    Arc<Ownership>,
    Capture,
    Arc<Source>,
);
fn setup(root: &Path, entry: &str) -> Setup {
    let store = LiveclipStore::open(root).unwrap();
    let storage_root = store.storage_directory().to_path_buf();
    let clock = Arc::new(TestClock(AtomicI64::new(1000)));
    let ownership = Arc::new(Ownership::default());
    let service = Arc::new(LiveclipService::new(
        store,
        clock.clone(),
        Arc::new(Wake),
        ownership.clone(),
    ));
    let source = Arc::new(Source {
        entry: entry.into(),
        clock: clock.clone(),
        refreshes: Mutex::default(),
    });
    let capture = Capture {
        storage_root,
        tools: media_tools(),
        source: source.clone(),
        query: SourceQuery {
            room: RoomIdentity {
                provider: "loopback-hls".into(),
                room_key: "fixture-room".into(),
            },
            source_ref: entry.into(),
            preferred_quality: None,
        },
        broadcast: BroadcastIdentity::ProviderStable("fixture-live".into()),
        history: service.clone(),
        disk: Arc::new(Space),
        clock: clock.clone(),
        wait: clock.clone(),
        limits: Limits {
            reserve_bytes: RESERVE,
            ..Limits::default()
        },
    };
    (service, clock, ownership, capture, source)
}

fn assert_published(fixture: &Fixture, count: usize, dispatch_count: usize) {
    assert_eq!(fixture.sealed().len(), count);
    let sql = fixture.sql();
    let file_intents: usize = sql
        .query_one(
            "SELECT count(*) FROM live_file_intent WHERE state='published'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let dispatches: usize = sql
        .query_one("SELECT count(*) FROM live_dispatch", [], |r| r.get(0))
        .unwrap();
    assert_eq!(file_intents, count);
    assert_eq!(dispatches, dispatch_count);
    let directory = fixture
        .capture
        .storage_root
        .join("recordings")
        .join(&fixture.recording.recording_id);
    let published = fs::read_dir(directory)
        .unwrap()
        .filter(|entry| {
            let name = entry.as_ref().unwrap().file_name();
            let name = name.to_string_lossy();
            name.ends_with(".ts") && !name.ends_with(".ready.ts") && !name.ends_with(".partial.ts")
        })
        .count();
    assert_eq!(published, count);
}

#[test]
fn long_recording_rotates_by_duration_and_dispatches_only_at_natural_end() {
    clips();
    let server = Server::start(|path| {
        if path == "/live.m3u8" {
            playlist(0, 6, true)
        } else {
            segment(path)
        }
    });
    let mut fixture = Fixture::new(&server.entry);
    fixture.capture.limits.rotation_duration = Duration::from_secs(2);
    let lower = fixture
        .service
        .submit(&submission("running-asr", TaskKind::Transcribe))
        .unwrap();
    // Recording wins admission even though a lower-priority task is pending.
    assert_eq!(fixture.run().unwrap(), CaptureExit::NaturalEnd);
    assert_eq!(
        fixture.service.task(&lower.task_id).unwrap().state,
        TaskState::Queued
    );
    assert_published(&fixture, 3, 3);
    assert!(
        fixture
            .sealed()
            .iter()
            .all(|media| media.duration_ms.unwrap() >= 1800)
    );
}

#[test]
fn rotates_by_bytes_and_honors_retry_after_and_records_missing_window() {
    clips();
    let request_count = AtomicUsize::new(0);
    let server = Server::start(move |path| match path {
        "/live.m3u8" => match request_count.fetch_add(1, Ordering::Relaxed) {
            0 => playlist(0, 2, false),
            1 => Reply {
                status: "503 Service Unavailable",
                extra: "Retry-After: 7\r\n",
                body: Vec::new(),
            },
            2 => playlist(2, 1, false),
            _ => playlist(3, 3, true),
        },
        "/2.ts" => Reply {
            status: "drop",
            extra: "",
            body: Vec::new(),
        },
        _ => segment(path),
    });
    let mut fixture = Fixture::new(&server.entry);
    fixture.capture.limits.rotation_bytes = clips().iter().map(Vec::len).max().unwrap() as u64;
    assert_eq!(fixture.run().unwrap(), CaptureExit::NaturalEnd);
    assert_published(&fixture, 5, 5);
    assert_eq!(*fixture.source.refreshes.lock().unwrap(), vec![9000, 13000]);
    let row: (u64, Option<u64>, String) = fixture
        .sql()
        .query_one(
            "SELECT observed_at_ms,end_ms,reason FROM live_gap",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(row, (2000, Some(13000), "source_interrupted".into()));
}

#[test]
fn disk_low_before_and_during_capture_preserves_committed_media() {
    clips();
    for before in [true, false] {
        let pressure = Arc::new(AtomicBool::new(before));
        let trigger = pressure.clone();
        let requests = AtomicUsize::new(0);
        let server = Server::start(move |path| match path {
            "/live.m3u8" => {
                requests.fetch_add(1, Ordering::Relaxed);
                playlist(0, 3, true)
            }
            "/1.ts" => {
                trigger.store(true, Ordering::Relaxed);
                segment(path)
            }
            _ => segment(path),
        });
        let mut fixture = Fixture::new(&server.entry);
        fixture.capture.disk = Arc::new(Pressure(pressure));
        assert_eq!(fixture.run().unwrap(), CaptureExit::Interrupted);
        assert_published(&fixture, usize::from(!before), 0);
        let reason: String = fixture
            .sql()
            .query_one("SELECT reason FROM live_gap", [], |r| r.get(0))
            .unwrap();
        assert_eq!(reason, "disk_low");
    }
}

#[test]
fn manual_stop_save_dispatch_and_pause_obey_durable_mode() {
    clips();
    for (mode, expected_exit, dispatch) in [
        (StopMode::SaveOnly, CaptureExit::Stopped, 0),
        (StopMode::SaveAndDispatch, CaptureExit::Stopped, 1),
        (StopMode::Pause, CaptureExit::Paused, 0),
    ] {
        let stop = Arc::new(Mutex::new(None::<(Arc<LiveclipService>, String)>));
        let callback = stop.clone();
        let server = Server::start(move |path| match path {
            "/live.m3u8" => playlist(0, 5, false),
            "/1.ts" => {
                let (service, id) = callback.lock().unwrap().take().unwrap();
                service.stop_recording(&id, mode).unwrap();
                segment(path)
            }
            _ => segment(path),
        });
        let fixture = Fixture::new(&server.entry);
        *stop.lock().unwrap() = Some((
            fixture.service.clone(),
            fixture.recording.recording_id.clone(),
        ));
        assert_eq!(fixture.run().unwrap(), expected_exit);
        assert_published(&fixture, 1, dispatch);
        if mode == StopMode::SaveOnly {
            assert!(
                fixture
                    .service
                    .claim("another-worker", LEASE)
                    .unwrap()
                    .is_none()
            );
        }
    }
}

#[test]
fn record_reserves_priority_and_running_low_priority_job_yields_on_checkpoint() {
    clips();
    let gate = Arc::new(Mutex::new(None::<(Arc<LiveclipService>, TaskFence)>));
    let callback = gate.clone();
    let server = Server::start(move |path| {
        if path == "/live.m3u8" {
            let (service, fence) = callback.lock().unwrap().take().unwrap();
            assert_eq!(
                service
                    .checkpoint(
                        &fence,
                        &Checkpoint {
                            version: 1,
                            position: json!({"window":1})
                        }
                    )
                    .unwrap(),
                CheckpointDecision::Yield
            );
            service.finish(&fence, &TaskFinish::Yielded).unwrap();
            assert!(service.claim("extra", LEASE).unwrap().is_none());
            playlist(0, 1, true)
        } else {
            segment(path)
        }
    });
    // The lower-priority lease starts before the broadcast is queued.
    let asr_root = tempdir().unwrap();
    let (service, _, _, capture, source) = setup(asr_root.path(), &server.entry);
    service
        .submit(&submission("asr", TaskKind::Transcribe))
        .unwrap();
    let asr = service.claim("speech", LEASE).unwrap().unwrap();
    let room = service
        .mutate_room(
            &RevisionRequest {
                request_id: "priority-room".into(),
                expected_revision: 0,
            },
            &MonitorChange::Create(RoomSettings {
                provider: "loopback-hls".into(),
                room_key: "fixture-room".into(),
                display_name: "fixture".into(),
                source_ref: "priority-fixture".into(),
                media_settings: json!({}),
                route_settings: json!([]),
            }),
        )
        .unwrap();
    let room = service
        .mutate_room(
            &RevisionRequest {
                request_id: "arm-priority".into(),
                expected_revision: room.revision,
            },
            &MonitorChange::SetArmed {
                room_id: room.room_id,
                armed: true,
            },
        )
        .unwrap();
    observe_and_claim(
        source.as_ref(),
        service.as_ref(),
        &capture.query,
        &room.room_id,
        submission("capture", TaskKind::Recording),
    )
    .unwrap();
    let record = service.claim("capture", LEASE).unwrap().unwrap();
    assert_eq!(record.request.kind, TaskKind::Recording);
    *gate.lock().unwrap() = Some((service.clone(), asr.lease.identity));
    assert_eq!(
        service
            .run_capture(&record.lease.identity, source.resolved(), &capture, LEASE)
            .unwrap(),
        CaptureExit::NaturalEnd
    );
    assert_eq!(
        service
            .claim("speech", LEASE)
            .unwrap()
            .unwrap()
            .request
            .kind,
        TaskKind::Transcribe
    );
}

#[test]
fn host_crash_recovers_journal_after_reclaim() {
    if let Some(root) = std::env::var_os(CRASH_ROOT) {
        let url = std::env::var(CRASH_URL).unwrap();
        let (service, _, _, mut capture, source) = setup(Path::new(&root), &url);
        capture.wait = Arc::new(ThreadWait);
        let task = service.claim("child-capture", LEASE).unwrap().unwrap();
        service
            .run_capture(&task.lease.identity, source.resolved(), &capture, LEASE)
            .unwrap();
        panic!("capture fixture unexpectedly returned before host kill");
    }
    clips();
    let done = Arc::new(AtomicBool::new(false));
    let ended = done.clone();
    let server = Server::start(move |path| {
        if path == "/live.m3u8" {
            if ended.load(Ordering::Relaxed) {
                playlist(0, 4, true)
            } else {
                playlist(0, 1, false)
            }
        } else {
            segment(path)
        }
    });
    let fixture = Fixture::new(&server.entry);
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "host_crash_recovers_journal_after_reclaim",
            "--nocapture",
        ])
        .env(CRASH_ROOT, fixture.root.path())
        .env(CRASH_URL, &server.entry)
        .spawn()
        .unwrap();
    let directory = fixture
        .capture
        .storage_root
        .join("recordings")
        .join(&fixture.recording.recording_id);
    let wait = Instant::now();
    while !fs::read_dir(&directory).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry
                .path()
                .extension()
                .is_some_and(|extension| extension == "progress")
                && entry.metadata().unwrap().len() == 16
        })
    }) {
        if wait.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("child did not durably write an HLS segment");
        }
        thread::sleep(Duration::from_millis(15));
    }
    fixture.clock.0.store(31_001, Ordering::Relaxed);
    assert!(fixture.service.recover_expired().unwrap().is_empty());
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    let partial = fs::read_dir(&directory)
        .unwrap()
        .flatten()
        .find(|entry| entry.file_name().to_string_lossy().ends_with(".partial.ts"))
        .unwrap()
        .path();
    let committed = fs::metadata(&partial).unwrap().len();
    let mut interrupted = fs::File::options().append(true).open(&partial).unwrap();
    interrupted
        .write_all(b"simulated torn trailing packet")
        .unwrap();
    interrupted.sync_all().unwrap();
    drop(interrupted);
    fixture.ownership.reclaimed.store(true, Ordering::Relaxed);
    assert_eq!(fixture.service.recover_expired().unwrap().len(), 1);
    assert_eq!(fixture.ownership.inspections.load(Ordering::Relaxed), 2);
    done.store(true, Ordering::Relaxed);
    assert_eq!(fixture.run().unwrap(), CaptureExit::NaturalEnd);
    assert_published(&fixture, 2, 2);
    assert_eq!(fixture.service.snapshot().unwrap().recordings[0].attempt, 2);
    assert!(fs::metadata(partial).unwrap().len() > committed);
    assert!(
        fixture
            .sealed()
            .iter()
            .any(|media| media.file_bytes == Some(committed))
    );
}

#[test]
fn directory_and_writer_guards_precede_any_http_request() {
    for occupied in [false, true] {
        let server =
            Server::start(|_| panic!("preflight failure must precede the first HTTP request"));
        let fixture = Fixture::new(&server.entry);
        let path = fixture
            .capture
            .storage_root
            .join("recordings")
            .join(&fixture.recording.recording_id);
        fs::create_dir_all(&path).unwrap();
        let lock_path = path.join(".capture-writer");
        let expected;
        let mut active_lock = None;
        if occupied {
            let lock = fs::File::create_new(lock_path).unwrap();
            lock.try_lock().unwrap();
            active_lock = Some(lock);
            expected = ErrorCode::StorageBusy;
        } else {
            fs::create_dir(lock_path).unwrap();
            expected = ErrorCode::InvalidInput;
        }
        assert_eq!(fixture.run().unwrap_err().code, expected);
        drop(active_lock);
        assert_published(&fixture, 0, 0);
    }
}

#[test]
fn an_occupied_publication_path_is_not_trusted_or_replaced() {
    clips();
    let server = Server::start(|path| {
        if path == "/live.m3u8" {
            playlist(0, 1, true)
        } else {
            segment(path)
        }
    });
    let fixture = Fixture::new(&server.entry);
    let directory = fixture
        .capture
        .storage_root
        .join("recordings")
        .join(&fixture.recording.recording_id);
    fs::create_dir_all(&directory).unwrap();
    let foreign = directory.join(format!("{:020}-{:020}-{:020}.ts", 1, 0, 0));
    fs::write(&foreign, b"existing object").unwrap();
    assert_eq!(
        fixture.run().unwrap_err().code,
        ErrorCode::PublicationConflict
    );
    assert_eq!(fs::read(foreign).unwrap(), b"existing object");
    assert!(fixture.sealed().is_empty());
    let state: String = fixture
        .sql()
        .query_one("SELECT state FROM live_file_intent", [], |r| r.get(0))
        .unwrap();
    assert_eq!(state, "conflict");
}

#[test]
fn cross_origin_media_reference_is_rejected_before_fetch() {
    let denied = Server::start(|_| panic!("request escaped the approved loopback origin"));
    let uri = denied.entry.clone();
    let server = Server::start(move |path| {
        assert_eq!(path, "/live.m3u8");
        Reply::ok(format!("#EXTM3U\n#EXTINF:1,\n{uri}\n#EXT-X-ENDLIST\n"))
    });
    let fixture = Fixture::new(&server.entry);
    assert_eq!(fixture.run().unwrap_err().code, ErrorCode::InvalidInput);
    assert_published(&fixture, 0, 0);
}
