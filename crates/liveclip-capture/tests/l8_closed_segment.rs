mod support;

use liveclip_capture::{Capture, Disk, Limits, Tools, Wait, observe_and_claim};
use liveclip_service::*;
use media_process::Managed;
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, BufRead, BufReader, Write},
    net::TcpListener,
    path::Path,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

const LEASE: Duration = Duration::from_secs(30);
const ID: &str = "fixture-live";

struct FixtureClock(Instant);

impl Clock for FixtureClock {
    fn now_ms(&self) -> i64 {
        1000 + self.0.elapsed().as_millis() as i64
    }
}

struct HoldNextPlaylist {
    first: AtomicBool,
    arrived: SyncSender<()>,
    release: Mutex<Receiver<()>>,
}

impl Wait for HoldNextPlaylist {
    fn sleep(&self, duration: Duration) {
        if !self.first.swap(true, Ordering::AcqRel) {
            self.arrived.send(()).unwrap();
            self.release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(15))
                .unwrap();
        }
        thread::sleep(duration);
    }
}

struct Wake;
impl EventWake for Wake {
    fn wake(&self) {}
}

struct Ownership;
impl WriterOwnershipPort for Ownership {
    fn acquire(&self, _: &WriteScope) -> TaskResult<Box<dyn WriterGuard>> {
        Ok(Box::new(Self))
    }
}
impl WriterGuard for Ownership {
    fn previous_owner_status(&self, _: &TaskFence) -> TaskResult<PreviousOwnerStatus> {
        Ok(PreviousOwnerStatus::Active)
    }
}

struct Space;
impl Disk for Space {
    fn available(&self, _: &Path) -> io::Result<u64> {
        Ok(u64::MAX)
    }
}

struct Source(String);
impl Source {
    fn resolved(&self) -> ResolvedSource {
        ResolvedSource {
            opaque_handle: self.0.clone(),
            stable_broadcast_id: Some(ID.into()),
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
        panic!("the fixture should not reconnect")
    }
}

fn generate_ts(tools: &Tools, path: &Path) -> Vec<u8> {
    let mut ffmpeg = Command::new(&tools.ffmpeg);
    ffmpeg
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=96x64:rate=10",
            "-t",
            "1",
            "-an",
            "-c:v",
            "mpeg2video",
            "-g",
            "10",
            "-bf",
            "0",
            "-f",
            "mpegts",
        ])
        .arg(path);
    let output = Managed::spawn(&mut ffmpeg)
        .unwrap()
        .finish(Duration::from_secs(20))
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    fs::read(path).unwrap()
}

fn serve(socket: TcpListener, data: &[u8], playlists: &AtomicUsize, done: &AtomicBool) {
    socket.set_nonblocking(true).unwrap();
    while !done.load(Ordering::Acquire) {
        let (mut stream, _) = match socket.accept() {
            Ok(connection) => connection,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5));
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
        let mut lines = BufReader::new(&stream).lines();
        let first = lines.next().unwrap().unwrap();
        while !lines.next().unwrap().unwrap().is_empty() {}
        let target = first.split_whitespace().nth(1).unwrap();
        let body = match target {
            "/live.m3u8" => match playlists.fetch_add(1, Ordering::SeqCst) {
                0 => b"#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1.0,\n/0.ts\n".as_slice(),
                1 => b"#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:1\n#EXTINF:1.0,\n/1.ts\n#EXT-X-ENDLIST\n".as_slice(),
                _ => panic!("unexpected playlist request"),
            },
            "/0.ts" | "/1.ts" => data,
            other => panic!("unexpected request {other}"),
        };
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nX-Live-Broadcast-Id: {ID}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
        stream.write_all(body).unwrap();
    }
}

fn count(db: &Connection, query: &str) -> u64 {
    db.query_row(query, [], |row| row.get(0)).unwrap()
}

#[test]
fn closed_segment_is_committed_while_capture_is_still_running() {
    let root = tempfile::tempdir().unwrap();
    let tools = support::media_tools();
    let bytes = generate_ts(&tools, &root.path().join("fixture.ts"));
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let entry = format!("http://{}/live.m3u8", socket.local_addr().unwrap());
    let source = Arc::new(Source(entry.clone()));
    let store = LiveclipStore::open(root.path()).unwrap();
    let storage_root = store.storage_directory().to_owned();
    let database = store.database_path().to_owned();
    let clock = Arc::new(FixtureClock(Instant::now()));
    let service = Arc::new(LiveclipService::new(
        store,
        clock.clone(),
        Arc::new(Wake),
        Arc::new(Ownership),
    ));
    let room_id = service
        .mutate_room(
            &RevisionRequest {
                request_id: "room".into(),
                expected_revision: 0,
            },
            &MonitorChange::Create(RoomSettings {
                provider: "loopback-hls".into(),
                room_key: "l8-room".into(),
                display_name: "L8 closed segment fixture".into(),
                source_ref: entry.clone(),
                media_settings: json!({}),
                route_settings: json!([{"lane":"product","parameters":{"frozen":true}}]),
            }),
        )
        .unwrap();
    let room = service
        .mutate_room(
            &RevisionRequest {
                request_id: "arm".into(),
                expected_revision: room_id.revision,
            },
            &MonitorChange::SetArmed {
                room_id: room_id.room_id,
                armed: true,
            },
        )
        .unwrap();

    let (arrived, wait_for_close) = mpsc::sync_channel(1);
    let (release, hold) = mpsc::sync_channel::<()>(1);
    let capture = Capture {
        storage_root: storage_root.clone(),
        tools: tools.clone(),
        source: source.clone(),
        query: SourceQuery {
            room: RoomIdentity {
                provider: "loopback-hls".into(),
                room_key: "l8-room".into(),
            },
            source_ref: entry,
            preferred_quality: None,
        },
        broadcast: BroadcastIdentity::ProviderStable(ID.into()),
        history: service.clone(),
        disk: Arc::new(Space),
        clock,
        wait: Arc::new(HoldNextPlaylist {
            first: AtomicBool::new(false),
            arrived,
            release: Mutex::new(hold),
        }),
        limits: Limits {
            rotation_duration: Duration::from_secs(1),
            playlist_interval: Duration::from_millis(25),
            stall_after: Duration::from_secs(30),
            ..Limits::default()
        },
    };

    let (receipt, _) = observe_and_claim(
        source.as_ref(),
        service.as_ref(),
        &capture.query,
        &room.room_id,
        TaskSubmission {
            request_id: "l8-capture".into(),
            kind: TaskKind::Recording,
            input_version: 1,
            input: json!({}),
            max_attempts: 3,
        },
    )
    .unwrap()
    .unwrap();
    let before = service.snapshot().unwrap().cursor;
    let task = service.claim("l8-capture-worker", LEASE).unwrap().unwrap();
    let playlists = AtomicUsize::new(0);
    let done = AtomicBool::new(false);

    thread::scope(|scope| {
        let server = scope.spawn(|| serve(socket, &bytes, &playlists, &done));
        let recording = scope.spawn(|| {
            service.run_capture_structured(&task.lease.identity, source.resolved(), &capture, LEASE)
        });

        // Release the fixture threads even if a barrier assertion fails.
        let evidence = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            wait_for_close
                .recv_timeout(Duration::from_secs(15))
                .unwrap();
            assert_eq!(playlists.load(Ordering::SeqCst), 1);
            assert_eq!(
                service.task(&receipt.task_id).unwrap().state,
                TaskState::Running
            );
            assert!(!recording.is_finished());
            let media = service.media(10, None).unwrap();
            assert_eq!(media.len(), 1);
            let fingerprint = format!("{:x}", Sha256::digest(&bytes));
            assert_eq!(media[0].sha256.as_deref(), Some(fingerprint.as_str()));
            assert_eq!(media[0].file_bytes, Some(bytes.len() as u64));
            assert!(media[0].sealed);

            let db =
                Connection::open_with_flags(&database, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            assert_eq!(
                count(
                    &db,
                    "SELECT count(*) FROM live_file_intent WHERE state='published'"
                ),
                1
            );
            assert_eq!(count(&db, "SELECT count(*) FROM live_dispatch"), 0);
            let relative: String = db
                .query_row(
                    "SELECT managed_relative_path FROM live_media WHERE media_id=?1",
                    [&media[0].media_id],
                    |row| row.get(0),
                )
                .unwrap();
            let final_path = storage_root.join(relative);
            assert_eq!(fs::read(&final_path).unwrap(), bytes);
            assert_eq!(
                tools.validate(&final_path).unwrap().bytes,
                bytes.len() as u64
            );
            let filenames: Vec<_> = fs::read_dir(final_path.parent().unwrap())
                .unwrap()
                .map(|item| item.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            assert!(
                filenames
                    .iter()
                    .all(|name| !name.ends_with(".progress") && !name.ends_with(".ready.ts"))
            );
            let EventRead::Page(page) = service.events(&before, 100).unwrap() else {
                panic!("recording cursor was unexpectedly invalidated")
            };
            let published: Vec<_> = page
                .events
                .iter()
                .filter(|event| {
                    event.job_id == receipt.task_id
                        && event.kind == "file_publication"
                        && event.payload == json!({"state":"published"})
                })
                .collect();
            assert_eq!(published.len(), 1);
            println!(
                "before release: playlists=1 task=running sealed=1 published_intents=1 dispatch=0 event_sequence={} journal=removed bytes={} sha256={fingerprint}",
                published[0].sequence,
                bytes.len()
            );
        }));
        let _ = release.send(());
        let exit = recording.join();
        done.store(true, Ordering::Release);
        server.join().unwrap();
        if let Err(error) = evidence {
            std::panic::resume_unwind(error);
        }
        assert_eq!(exit.unwrap().unwrap(), CaptureTermination::SourceEnded);
    });

    let db = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(playlists.load(Ordering::SeqCst), 2);
    assert_eq!(
        service.task(&receipt.task_id).unwrap().state,
        TaskState::Succeeded
    );
    assert_eq!(service.media(10, None).unwrap().len(), 2);
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM live_file_intent WHERE state='published'"
        ),
        2
    );
    assert_eq!(count(&db, "SELECT count(*) FROM live_dispatch"), 2);
    assert_eq!(
        count(
            &db,
            "SELECT count(DISTINCT media_id) FROM live_dispatch WHERE lane='product'"
        ),
        2
    );
    println!(
        "after release: playlists=2 endlist=accepted task=succeeded sealed=2 dispatch=2 distinct_media=2"
    );
}
