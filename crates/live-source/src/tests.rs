use super::*;
use liveclip_service::{
    BroadcastClaim, BroadcastQueue, RoomIdentity, SubmissionReceipt, TaskKind, TaskState,
    TaskSubmission,
};
use std::{
    io::{BufRead, BufReader, Write},
    net::{Ipv4Addr, TcpListener},
    sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering::SeqCst},
    thread::{self, JoinHandle},
    time::Duration,
};

const ID: &str = "X-Live-Broadcast-Id: studio-123\r\n";
const MEDIA: &str = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:3.0,\nseg.ts\n";
const EMPTY: &str = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n";
const ENDED: &str = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:3.0,\nseg.ts\n#EXT-X-ENDLIST\n";
const MASTER: &str = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=900000,RESOLUTION=854x480,CODECS=\"a,b\"\nvideo/low.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2400000,RESOLUTION=1920x1080\nvideo/high.m3u8?signature=fixture\n";
const LOW: &str =
    "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=900000,RESOLUTION=854x480\nvideo/low.m3u8\n";

#[derive(Default)]
struct FakeClock(AtomicI64);

impl Clock for FakeClock {
    fn now_ms(&self) -> i64 {
        self.0.load(SeqCst)
    }
}

impl FakeClock {
    fn advance(&self, milliseconds: i64) {
        self.0.fetch_add(milliseconds, SeqCst);
    }
}

struct Reply {
    path: &'static str,
    bytes: Vec<u8>,
}

fn reply(path: &'static str, status: &str, headers: &str, body: &str) -> Reply {
    Reply {
        path,
        bytes: format!(
            "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes(),
    }
}

struct Fixture {
    base: String,
    clock: Arc<FakeClock>,
    source: Arc<HlsSource>,
    stop: Arc<AtomicBool>,
    seen: Arc<AtomicUsize>,
    expected: usize,
    server: Option<JoinHandle<()>>,
}

impl Fixture {
    fn new(replies: Vec<Reply>) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        guard_listener(&listener);
        let base = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(AtomicUsize::new(0));
        let clock = Arc::new(FakeClock::default());
        let source = Arc::new(HlsSource::with_access(clock.clone(), net::Access::Fixture).unwrap());
        let expected = replies.len();
        let stop_server = stop.clone();
        let count = seen.clone();
        let server = thread::spawn(move || {
            for reply in replies {
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, remote)) => {
                            assert_eq!(remote.ip(), std::net::IpAddr::V4(Ipv4Addr::LOCALHOST));
                            break stream;
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            if stop_server.load(SeqCst) {
                                return;
                            }
                            thread::sleep(Duration::from_millis(1));
                        }
                        Err(error) => panic!("fixture accept failed: {error}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = BufReader::new(&stream);
                let mut line = String::new();
                request.read_line(&mut line).unwrap();
                assert_eq!(line.split_whitespace().nth(1), Some(reply.path));
                loop {
                    line.clear();
                    let bytes = request.read_line(&mut line).unwrap();
                    if bytes == 0 || line == "\r\n" {
                        break;
                    }
                    assert!(!line.to_ascii_lowercase().starts_with("cookie:"));
                    assert!(!line.to_ascii_lowercase().starts_with("referer:"));
                }
                count.fetch_add(1, SeqCst);
                // An empty reply simulates EOF before HTTP headers arrive.
                let _ = stream.write_all(&reply.bytes);
                // Keep the TCP connection orderly even when the body is intentionally rejected.
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });
        Self {
            base,
            clock,
            source,
            stop,
            seen,
            expected,
            server: Some(server),
        }
    }

    fn query(&self, room: &str, path: &str, quality: Option<&str>) -> SourceQuery {
        SourceQuery {
            room: RoomIdentity {
                provider: "loopback-hls".into(),
                room_key: room.into(),
            },
            source_ref: format!("{}{path}", self.base),
            preferred_quality: quality.map(str::to_owned),
        }
    }

    fn probe(&self) -> TaskResult<SourceObservation> {
        self.source.observe(&self.query("room", "/live", None))
    }
}

fn guard_listener(listener: &TcpListener) {
    assert_eq!(
        listener.local_addr().unwrap().ip(),
        std::net::IpAddr::V4(Ipv4Addr::LOCALHOST)
    );
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, SeqCst);
        let result = self.server.take().unwrap().join();
        if !thread::panicking() {
            result.unwrap();
            assert_eq!(self.seen.load(SeqCst), self.expected);
        }
    }
}

#[derive(Default)]
struct TestQueue(Mutex<HashMap<(String, String), String>>);

impl BroadcastQueue for TestQueue {
    fn claim_broadcast(&self, claim: &BroadcastClaim) -> TaskResult<SubmissionReceipt> {
        let BroadcastIdentity::ProviderStable(id) = &claim.identity else {
            panic!("fixture accepts provider evidence only");
        };
        assert_eq!(claim.recording_task.kind, TaskKind::Recording);
        let mut records = self.0.lock().unwrap();
        let key = (claim.room_id.clone(), id.clone());
        let created = !records.contains_key(&key);
        let task_id = records
            .entry(key)
            .or_insert_with(|| claim.recording_task.request_id.clone());
        Ok(SubmissionReceipt {
            task_id: task_id.clone(),
            state: TaskState::Queued,
            created,
        })
    }
}

fn poll_into_queue(
    source: &dyn SourcePort,
    query: &SourceQuery,
    queue: &dyn BroadcastQueue,
) -> TaskResult<Option<SubmissionReceipt>> {
    let SourceObservation::Live(resolved) = source.observe(query)? else {
        return Ok(None);
    };
    let id = resolved
        .stable_broadcast_id
        .expect("live fixture needs source evidence");
    queue
        .claim_broadcast(&BroadcastClaim {
            room_id: query.room.room_key.clone(),
            identity: BroadcastIdentity::ProviderStable(id),
            recording_task: TaskSubmission {
                request_id: "test-recording".into(),
                kind: TaskKind::Recording,
                input_version: 1,
                input: Default::default(),
                max_attempts: 1,
            },
        })
        .map(Some)
}

fn error<T>(result: TaskResult<T>, code: ErrorCode) -> TaskError {
    let Err(error) = result else {
        panic!("expected error code {code:?}");
    };
    assert_eq!(error.code, code);
    error
}

fn live(result: TaskResult<SourceObservation>) -> ResolvedSource {
    let SourceObservation::Live(source) = result.unwrap() else {
        panic!("expected live observation");
    };
    source
}

#[test]
fn offline_to_live_creates_exactly_one_queue_entry_even_after_end() {
    let fixture = Fixture::new(vec![
        reply("/live", "404 Not Found", "", ""),
        reply("/live", "200 OK", ID, MEDIA),
        reply("/live", "200 OK", ID, MEDIA),
        reply("/live", "200 OK", ID, ENDED),
        reply("/live", "200 OK", ID, MEDIA),
    ]);
    let query = fixture.query("room", "/live", None);
    let queue = TestQueue::default();
    let poll = || poll_into_queue(fixture.source.as_ref(), &query, &queue).unwrap();
    assert!(poll().is_none());
    assert_eq!(fixture.source.next_poll_at_ms(&query).unwrap(), Some(2_000));
    fixture.clock.advance(2_000);
    let first = poll().unwrap();
    assert!(first.created);
    fixture.clock.advance(2_000);
    let duplicate = poll().unwrap();
    assert!(!duplicate.created);
    assert_eq!(first.task_id, duplicate.task_id);
    fixture.clock.advance(2_000);
    assert!(poll().is_none());
    fixture.clock.advance(2_000);
    assert!(!poll().unwrap().created);
    assert_eq!(queue.0.lock().unwrap().len(), 1);
}

#[test]
fn disconnect_backoff_grows_to_sixty_seconds_and_resets_after_live() {
    let mut responses: Vec<_> = (0..7)
        .map(|_| Reply {
            path: "/live",
            bytes: Vec::new(),
        })
        .collect();
    responses.push(reply("/live", "200 OK", ID, MEDIA));
    responses.push(Reply {
        path: "/live",
        bytes: Vec::new(),
    });
    let fixture = Fixture::new(responses);
    let query = fixture.query("room", "/live", None);
    for delay in [2_000, 4_000, 8_000, 16_000, 32_000, 60_000, 60_000] {
        let next = fixture.clock.now_ms() + delay;
        let failure = error(fixture.probe(), ErrorCode::SourceUnavailable);
        assert_eq!(failure.retry_at_ms, Some(next));
        assert_eq!(fixture.source.next_poll_at_ms(&query).unwrap(), Some(next));
        fixture.clock.advance(delay - 1);
        assert_eq!(
            error(fixture.probe(), ErrorCode::SourceRateLimited).retry_at_ms,
            Some(next)
        );
        fixture.clock.advance(1);
    }
    assert_eq!(live(fixture.probe()).actual_quality, None);
    fixture.clock.advance(2_000);
    assert_eq!(
        error(fixture.probe(), ErrorCode::SourceUnavailable).retry_at_ms,
        Some(fixture.clock.now_ms() + 2_000)
    );
}

#[test]
fn retry_after_clamp_applies_to_every_room_on_the_origin() {
    let fixture = Fixture::new(vec![
        reply(
            "/live",
            "429 Too Many Requests",
            "Retry-After: 50000\r\n",
            "",
        ),
        reply(
            "/other",
            "503 Service Unavailable",
            "Retry-After: 15\r\n",
            "",
        ),
        reply("/live", "200 OK", ID, MEDIA),
    ]);
    assert_eq!(
        error(fixture.probe(), ErrorCode::SourceRateLimited).retry_at_ms,
        Some(300_000)
    );
    let other = fixture.query("other", "/other", None);
    fixture.clock.advance(299_999);
    assert_eq!(
        error(fixture.source.observe(&other), ErrorCode::SourceRateLimited).retry_at_ms,
        Some(300_000)
    );
    fixture.clock.advance(1);
    assert_eq!(
        error(fixture.source.observe(&other), ErrorCode::SourceUnavailable).retry_at_ms,
        Some(315_000)
    );
    assert_eq!(
        error(fixture.probe(), ErrorCode::SourceRateLimited).retry_at_ms,
        Some(315_000)
    );
    fixture.clock.advance(15_000);
    live(fixture.probe());
}

#[test]
fn same_origin_minimum_spacing_applies_after_success() {
    let fixture = Fixture::new(vec![
        reply("/live", "200 OK", ID, MEDIA),
        reply("/other", "200 OK", ID, MEDIA),
    ]);
    live(fixture.probe());
    let other = fixture.query("other", "/other", None);
    assert_eq!(
        error(fixture.source.observe(&other), ErrorCode::SourceRateLimited).retry_at_ms,
        Some(2_000)
    );
    fixture.clock.advance(2_000);
    live(fixture.source.observe(&other));
}

#[test]
fn refresh_detects_downgrade_then_session_expiry() {
    let fixture = Fixture::new(vec![
        reply("/live", "200 OK", ID, MASTER),
        reply("/video/high.m3u8?signature=fixture", "200 OK", "", MEDIA),
        reply("/live", "200 OK", ID, LOW),
        reply("/video/low.m3u8", "200 OK", "", MEDIA),
        reply("/live", "401 Unauthorized", "Retry-After: 9999\r\n", ""),
        reply("/live", "403 Forbidden", "", ""),
    ]);
    let query = fixture.query("room", "/live", Some("1080p"));
    let source = live(fixture.source.observe(&query));
    assert_eq!(source.actual_quality.as_deref(), Some("1080p"));
    assert!(
        source
            .opaque_handle
            .ends_with("/video/high.m3u8?signature=fixture")
    );
    let id = BroadcastIdentity::ProviderStable(source.stable_broadcast_id.unwrap());
    fixture.clock.advance(2_000);
    let downgraded = fixture.source.refresh(&query, &id).unwrap();
    assert_eq!(downgraded.actual_quality.as_deref(), Some("480p"));
    assert!(downgraded.opaque_handle.ends_with("/video/low.m3u8"));
    fixture.clock.advance(2_000);
    let failure = error(
        fixture.source.refresh(&query, &id),
        ErrorCode::SourceAuthorizationRequired,
    );
    assert!(!failure.retryable);
    assert_eq!(failure.retry_at_ms, None);
    fixture.clock.advance(2_000);
    error(
        fixture.source.refresh(&query, &id),
        ErrorCode::SourceAuthorizationRequired,
    );
}

#[test]
fn missing_duplicate_and_changed_broadcast_evidence_never_claims() {
    let fixture = Fixture::new(vec![
        reply("/live", "200 OK", "", MEDIA),
        reply("/live", "200 OK", &format!("{ID}{ID}"), MEDIA),
        reply("/live", "200 OK", ID, MEDIA),
    ]);
    let query = fixture.query("room", "/live", None);
    let queue = TestQueue::default();
    for delay in [2_000, 4_000] {
        error(
            poll_into_queue(fixture.source.as_ref(), &query, &queue),
            ErrorCode::InsufficientEvidence,
        );
        fixture.clock.advance(delay);
    }
    let wrong = BroadcastIdentity::ProviderStable("previous-show".into());
    error(
        fixture.source.refresh(&query, &wrong),
        ErrorCode::InsufficientEvidence,
    );
    assert!(queue.0.lock().unwrap().is_empty());
}

#[test]
fn empty_media_window_is_insufficient_while_malformed_playlist_is_resolution_failure() {
    let fixture = Fixture::new(vec![
        reply("/live", "200 OK", ID, EMPTY),
        reply("/live", "200 OK", ID, "login wall"),
    ]);
    error(fixture.probe(), ErrorCode::InsufficientEvidence);
    fixture.clock.advance(2_000);
    let failure = error(fixture.probe(), ErrorCode::SourceUnavailable);
    assert_eq!(failure.message, "HLS playlist parse failed");
}

#[test]
fn follows_bounded_same_origin_redirects() {
    let fixture = Fixture::new(vec![
        reply("/live", "302 Found", "Location: version/entry\r\n", ""),
        reply(
            "/version/entry",
            "307 Temporary Redirect",
            "Location: /entry\r\n",
            "",
        ),
        reply("/entry", "200 OK", ID, MEDIA),
    ]);
    let source = live(fixture.probe());
    assert!(source.opaque_handle.ends_with("/entry"));
}

#[test]
fn rejects_redirect_beyond_budget() {
    let fixture = Fixture::new(vec![
        reply("/live", "302 Found", "Location: /a\r\n", ""),
        reply("/a", "302 Found", "Location: /b\r\n", ""),
        reply("/b", "302 Found", "Location: /c\r\n", ""),
    ]);
    assert_eq!(
        error(fixture.probe(), ErrorCode::SourceUnavailable).message,
        "HLS redirect limit reached"
    );
}

#[test]
fn rejects_cross_origin_redirects_and_children_without_disclosing_urls() {
    let fixture = Fixture::new(vec![
        reply(
            "/live",
            "302 Found",
            "Location: http://127.0.0.1:1/?private=hidden\r\n",
            "",
        ),
        reply(
            "/live",
            "200 OK",
            ID,
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=300\nhttp://127.0.0.1:1/?private=hidden\n",
        ),
        reply(
            "/live",
            "200 OK",
            ID,
            "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:3,\nfile:///test/hidden\n",
        ),
    ]);
    for advance in [2_000, 4_000, 0] {
        let failure = error(fixture.probe(), ErrorCode::InvalidInput);
        assert_eq!(failure.message, "HLS target violates source policy");
        fixture.clock.advance(advance);
    }
}

#[test]
fn rejects_large_fixed_and_chunked_responses() {
    let large = "x".repeat(net::MAX_BODY + 1);
    let chunked = format!(
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{large}\r\n0\r\n\r\n",
        large.len(),
    );
    let fixture = Fixture::new(vec![
        reply("/live", "200 OK", ID, &large),
        Reply {
            path: "/live",
            bytes: chunked.into_bytes(),
        },
    ]);
    assert_eq!(
        error(fixture.probe(), ErrorCode::SourceUnavailable).message,
        "HLS playlist size limit reached"
    );
    fixture.clock.advance(2_000);
    assert_eq!(
        error(fixture.probe(), ErrorCode::SourceUnavailable).message,
        "HLS playlist size limit reached"
    );
}

#[test]
fn rejects_playlist_recursion_beyond_depth_budget() {
    let fixture = Fixture::new(vec![
        reply(
            "/live",
            "200 OK",
            ID,
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=100\na\n",
        ),
        reply(
            "/a",
            "200 OK",
            "",
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=100\nb\n",
        ),
        reply(
            "/b",
            "200 OK",
            "",
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=100\nlive\n",
        ),
    ]);
    assert_eq!(
        error(fixture.probe(), ErrorCode::SourceUnavailable).message,
        "HLS playlist depth limit reached"
    );
}

#[test]
fn production_rejects_fixture_source_and_platform_capabilities_stay_unverified() {
    let source = HlsSource::new(Arc::new(FakeClock::default())).unwrap();
    let mut query = SourceQuery {
        room: RoomIdentity {
            provider: PROVIDER.into(),
            room_key: "room".into(),
        },
        source_ref: "http://127.0.0.1:1/live".into(),
        preferred_quality: None,
    };
    error(source.observe(&query), ErrorCode::InvalidInput);
    assert_eq!(source.capabilities().provider, PROVIDER);
    query.room.provider = "douyin".into();
    error(source.observe(&query), ErrorCode::CapabilityUnavailable);
    assert!(source_kinds().any(|kind| kind.provider == "douyin"
        && kind.requires_authorization
        && kind.verification == Verification::NotImplemented));
    assert!(source_kinds().any(|kind| kind.provider == "direct-hls"
        && kind.verification == Verification::PendingVerification));
    assert!(source_kinds().any(|kind| kind.provider == "loopback-hls"
        && kind.verification == Verification::OfflineSimulation));
}

fn open_fixture_reader(fixture: &Fixture, query: &SourceQuery) -> HlsReader {
    let SourceObservation::Live(resolved) = fixture.source.observe(query).unwrap() else {
        panic!("fixture must start live");
    };
    fixture.source.open_reader(query, &resolved).unwrap()
}

#[test]
fn reader_bounds_bodies_and_only_reads_announced_chunks_at_effective_base() {
    let fixture = Fixture::new(vec![
        reply("/live", "200 OK", ID, MEDIA),
        reply("/live", "200 OK", ID, MEDIA),
        reply(
            "/live",
            "302 Found",
            "Location: /actual/media?secret=fixture\r\n",
            "",
        ),
        reply("/actual/media?secret=fixture", "200 OK", ID, MEDIA),
        reply("/actual/seg.ts", "200 OK", "", "abcd"),
        reply(
            "/actual/seg.ts",
            "302 Found",
            "Location: /actual/data.ts\r\n",
            "",
        ),
        reply("/actual/data.ts", "200 OK", "", "abcd"),
    ]);
    let query = fixture.query("room", "/live", None);
    let reader = open_fixture_reader(&fixture, &query);
    let error = reader.read_playlist(MEDIA.len() - 1).err().unwrap();
    assert_eq!(error.code, ErrorCode::SourceUnavailable);
    assert!(!error.retryable);
    let playlist = reader.read_playlist(MEDIA.len()).unwrap();
    assert!(
        playlist
            .effective_url()
            .ends_with("/actual/media?secret=fixture")
    );
    assert_eq!(playlist.text(), MEDIA);
    for url in ["/unlisted.ts", "https://8.8.8.8/unlisted.ts"] {
        assert_eq!(
            playlist.read_chunk(url, 4).unwrap_err().code,
            ErrorCode::InvalidInput
        );
    }
    assert_eq!(
        playlist.read_chunk("seg.ts", 3).unwrap_err().code,
        ErrorCode::SourceUnavailable
    );
    assert_eq!(playlist.read_chunk("seg.ts", 4).unwrap(), b"abcd");
}

#[test]
fn reader_rejects_cross_origin_redirect_and_playlist_references() {
    let fixture = Fixture::new(vec![
        reply("/live", "200 OK", ID, MEDIA),
        reply(
            "/live",
            "302 Found",
            "Location: https://8.8.8.8/live\r\n",
            "",
        ),
        reply(
            "/live",
            "200 OK",
            ID,
            &MEDIA.replace("seg.ts", "https://8.8.8.8/chunk.ts"),
        ),
        reply("/live", "200 OK", ID, MEDIA),
        reply(
            "/seg.ts",
            "302 Found",
            "Location: https://8.8.8.8/chunk.ts\r\n",
            "",
        ),
    ]);
    let reader = open_fixture_reader(&fixture, &fixture.query("room", "/live", None));
    for _ in 0..2 {
        assert_eq!(
            reader.read_playlist(1024).err().unwrap().code,
            ErrorCode::InvalidInput
        );
    }
    assert_eq!(
        reader
            .read_playlist(1024)
            .unwrap()
            .read_chunk("seg.ts", 4)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn reader_refresh_binds_room_and_broadcast_and_preserves_final_tail() {
    const EMPTY_END: &str = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-ENDLIST\n";
    let fixture = Fixture::new(vec![
        reply("/live", "200 OK", ID, MEDIA),
        reply("/live", "403 Forbidden", "", ""),
        reply(
            "/renewed",
            "200 OK",
            "X-Live-Broadcast-Id: other\r\n",
            EMPTY_END,
        ),
        reply("/renewed", "200 OK", ID, ENDED),
        reply("/renewed", "200 OK", ID, ENDED),
        reply("/seg.ts", "429 Too Many Requests", "Retry-After: 7\r\n", ""),
        reply("/seg.ts", "200 OK", "", "tail"),
        reply("/renewed", "200 OK", ID, EMPTY_END),
    ]);
    let reader = open_fixture_reader(&fixture, &fixture.query("room", "/live", None));
    assert_eq!(
        reader.read_playlist(1024).err().unwrap().code,
        ErrorCode::SourceAuthorizationRequired
    );
    let wrong_room = fixture.query("other", "/renewed", None);
    assert_eq!(
        reader.refresh(&wrong_room).err().unwrap().code,
        ErrorCode::InvalidInput
    );
    let renewed = fixture.query("room", "/renewed", None);
    assert_eq!(
        reader.refresh(&renewed).err().unwrap().code,
        ErrorCode::SourceRateLimited
    );
    fixture.clock.advance(2000);
    assert_eq!(
        reader.refresh(&renewed).err().unwrap().code,
        ErrorCode::InsufficientEvidence
    );
    fixture.clock.advance(2000);
    let (reader, _) = reader.refresh(&renewed).unwrap().unwrap();
    let playlist = reader.read_playlist(1024).unwrap();
    assert_eq!(playlist.text(), ENDED);
    let limited = playlist.read_chunk("seg.ts", 4).unwrap_err();
    assert_eq!(limited.code, ErrorCode::SourceRateLimited);
    assert_eq!(limited.retry_at_ms, Some(11000));
    fixture.clock.advance(7000);
    assert_eq!(playlist.read_chunk("seg.ts", 4).unwrap(), b"tail");
    assert!(reader.refresh(&renewed).unwrap().is_none());
}

const MANUAL: &str = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:9\n#EXTINF:3.0,\nclip.ts?sig=anchor-fixture\n";
const ROLLED: &str = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:9\n#EXTINF:3.0,\nclip.ts?sig=anchor-fixture\n#EXTINF:3.0,\nnext.ts\n";

fn test_digest(body: &[u8]) -> [u8; 32] {
    // Fixture inputs fit in the comparison buffer. Production supplies SHA-256.
    let mut result = [0; 32];
    result[..body.len()].copy_from_slice(body);
    result
}

#[test]
fn headerless_native_probe_confirmation_and_refresh_are_bounded_and_redacted() {
    let fixture = Fixture::new(vec![
        reply("/live?sig=leaf-fixture", "200 OK", "", MANUAL),
        reply("/live?sig=leaf-fixture", "200 OK", "", MANUAL),
        reply(
            "/clip.ts?sig=anchor-fixture",
            "200 OK",
            "",
            "original anchor",
        ),
        reply("/live?sig=leaf-fixture", "200 OK", "", ROLLED),
        reply(
            "/clip.ts?sig=anchor-fixture",
            "200 OK",
            "",
            "original anchor",
        ),
        reply("/live?sig=leaf-fixture", "200 OK", "", ROLLED),
        reply(
            "/clip.ts?sig=anchor-fixture",
            "200 OK",
            "",
            "replaced anchor",
        ),
    ]);
    let query = fixture.query("room", "/live?sig=leaf-fixture", None);
    let start = std::time::Instant::now();
    let authorization = fixture.source.probe_live_hls(&query).unwrap();
    let authorize_ms = start.elapsed().as_secs_f64() * 1_000.0;
    assert!(!format!("{authorization:?}").contains("leaf-fixture"));
    assert!(!format!("{authorization:?}").contains("anchor-fixture"));
    assert_eq!(
        fixture.source.probe_live_hls(&query).unwrap_err().issue,
        HlsProbeIssue::RateLimited
    );
    fixture.clock.advance(2_000);
    let HlsLiveProbe::WithoutStableId(evidence) = fixture.source.probe_live_hls(&query).unwrap()
    else {
        panic!("expected manual live evidence");
    };
    let mut reader = fixture
        .source
        .open_manual_reader(&query, &evidence)
        .unwrap();
    reader.prime(test_digest, || Ok(())).unwrap();
    fixture.clock.advance(2_000);
    let start = std::time::Instant::now();
    reader.revalidate(&query, test_digest, || Ok(())).unwrap();
    let confirmation_ms = start.elapsed().as_secs_f64() * 1_000.0;
    println!("J loopback authorization={authorize_ms:.3} ms confirmation={confirmation_ms:.3} ms");
    fixture.clock.advance(2_000);
    let mismatch = reader
        .revalidate(&query, test_digest, || Ok(()))
        .unwrap_err();
    assert_eq!(mismatch.code, ErrorCode::InsufficientEvidence);
    assert!(!mismatch.retryable);
    assert!(!format!("{mismatch:?}").contains("fixture"));
}

#[test]
fn native_probe_keeps_headerless_distinct_from_rejected_playlists() {
    let fixture = Fixture::new(vec![
        reply("/live", "200 OK", "", MEDIA),
        reply("/live", "200 OK", "", MEDIA),
        reply("/live", "200 OK", "", EMPTY),
        reply("/live", "200 OK", "", ENDED),
        reply("/live", "200 OK", "", "invalid"),
        reply(
            "/live",
            "200 OK",
            "X-Live-Broadcast-Id: bad value\r\n",
            MEDIA,
        ),
        reply("/live", "200 OK", ID, LOW),
        reply(
            "/video/low.m3u8",
            "200 OK",
            "X-Live-Broadcast-Id: foreign\r\n",
            MEDIA,
        ),
        reply(
            "/live",
            "302 Found",
            "Location: https://8.8.8.8/live\r\n",
            "",
        ),
    ]);
    assert_eq!(
        fixture.probe().err().unwrap().code,
        ErrorCode::InsufficientEvidence
    );
    fixture.clock.advance(60_000);
    let query = fixture.query("room", "/live", None);
    let HlsLiveProbe::WithoutStableId(evidence) = fixture.source.probe_live_hls(&query).unwrap()
    else {
        panic!("valid live playlist without explicit sequence");
    };
    assert!(
        fixture
            .source
            .open_manual_reader(&query, &evidence)
            .is_err()
    );
    for expected in [
        HlsProbeIssue::EmptyMedia,
        HlsProbeIssue::Ended,
        HlsProbeIssue::InvalidPlaylist,
        HlsProbeIssue::BroadcastHeaderInvalid,
        HlsProbeIssue::BroadcastIdentityConflict,
        HlsProbeIssue::RedirectRejected,
    ] {
        fixture.clock.advance(60_000);
        assert_eq!(
            fixture.source.probe_live_hls(&query).unwrap_err().issue,
            expected
        );
    }
}

#[test]
fn manual_window_rejects_leaf_query_rotation_window_shrink_and_loss_of_overlap() {
    let shrunk =
        "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:10\n#EXTINF:3.0,\nnext.ts\n";
    let rotated = ROLLED.replace("#EXT-X-MEDIA-SEQUENCE:9", "#EXT-X-MEDIA-SEQUENCE:19");
    let fixture = Fixture::new(vec![
        reply("/live?key=first", "200 OK", "", ROLLED),
        reply("/next.ts", "200 OK", "", "anchor"),
        reply("/live?key=next", "200 OK", "", ROLLED),
        reply("/live?key=first", "200 OK", "", &rotated),
        reply("/live?key=first", "200 OK", "", shrunk),
    ]);
    let query = fixture.query("room", "/live?key=first", None);
    let HlsLiveProbe::WithoutStableId(evidence) = fixture.source.probe_live_hls(&query).unwrap()
    else {
        panic!("expected manual evidence");
    };
    let mut reader = fixture
        .source
        .open_manual_reader(&query, &evidence)
        .unwrap();
    reader.prime(test_digest, || Ok(())).unwrap();
    for query in [
        fixture.query("room", "/live?key=next", None),
        query.clone(),
        query,
    ] {
        fixture.clock.advance(2_000);
        let error = reader
            .revalidate(&query, test_digest, || Ok(()))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InsufficientEvidence);
        assert!(!error.retryable);
    }
}
