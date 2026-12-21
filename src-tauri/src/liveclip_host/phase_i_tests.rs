use super::{
    LiveclipHost, LiveclipInstance,
    media_expiry::directory_key,
    media_registry::{NoExternalMedia, SOURCE_FILE},
    recording::{RecordingObservation, SessionMediaReader, SourceAuthorization, authorized_read},
    resources::ResourceManifest,
    source_authorization::{NativeSourceGrant, NativeSourceProvider, SourceAuthorizationState},
    tests::{ports, temp},
};
use liveclip_service::*;
use media_process::{DirectoryGuard, FileGuard, PublicationParent, rename_export_directory};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicI64, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const SECRET_MARKER: &str = "fixtureExpiredQuery9af70e";
const ROOM: &str = "fixture-room";

struct TestClock(AtomicI64);

impl TestClock {
    fn set(&self, value: i64) {
        self.0.store(value, Ordering::SeqCst);
    }
}

impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct FixtureProvider {
    url: String,
    verified: AtomicUsize,
    fetched: AtomicUsize,
    throttle_once_until: Option<i64>,
}

impl NativeSourceProvider for FixtureProvider {
    fn verify_room(
        &self,
        room: &RoomIdentity,
        pasted_url: Option<&str>,
    ) -> TaskResult<RoomIdentity> {
        assert!(pasted_url.is_none_or(|url| url == self.url));
        self.verified.fetch_add(1, Ordering::SeqCst);
        Ok(room.clone())
    }

    fn supports_stable_broadcast_id(&self) -> bool {
        true
    }

    fn can_reacquire(&self, _room: &RoomIdentity) -> bool {
        true
    }

    fn fetch_url(&self, _room: &RoomIdentity) -> TaskResult<String> {
        let count = self.fetched.fetch_add(1, Ordering::SeqCst);
        if count == 0
            && let Some(retry_at_ms) = self.throttle_once_until
        {
            return Err(TaskError {
                code: ErrorCode::SourceRateLimited,
                message: self.url.clone(),
                retryable: true,
                retry_at_ms: Some(retry_at_ms),
            });
        }
        Ok(self.url.clone())
    }
}

fn provider(url: String, throttle_once_until: Option<i64>) -> Arc<FixtureProvider> {
    Arc::new(FixtureProvider {
        url,
        throttle_once_until,
        verified: AtomicUsize::new(0),
        fetched: AtomicUsize::new(0),
    })
}

fn instance(root: &Path, clock: &Arc<TestClock>) -> Arc<LiveclipInstance> {
    let clock = clock.clone();
    LiveclipHost::new(
        root.into(),
        root.into(),
        ResourceManifest::default(),
        move |_, _, _| {
            let mut ports = ports(clock.clone());
            ports.media_references = Arc::new(NoExternalMedia);
            Ok(ports)
        },
    )
    .enter()
    .unwrap()
}

fn command(request_id: &str, revision: u64) -> RevisionRequest {
    RevisionRequest {
        request_id: request_id.to_owned(),
        expected_revision: revision,
    }
}

fn create_room(host: &LiveclipInstance, key: &str, armed: bool) -> MonitorRoom {
    let room = host
        .service()
        .mutate_room(
            &command(&format!("room-{key}"), 0),
            &MonitorChange::Create(RoomSettings {
                provider: "direct-hls".into(),
                room_key: key.into(),
                display_name: "合成房间".into(),
                source_ref: "not-yet-authorized".into(),
                media_settings: json!({}),
                route_settings: json!([]),
            }),
        )
        .unwrap();
    if !armed {
        return room;
    }
    host.service()
        .mutate_room(
            &command(&format!("arm-{key}"), room.revision),
            &MonitorChange::SetArmed {
                room_id: room.room_id,
                armed: true,
            },
        )
        .unwrap()
}

fn identity(key: &str) -> RoomIdentity {
    RoomIdentity {
        provider: "direct-hls".into(),
        room_key: key.into(),
    }
}

#[test]
fn native_source_cas_redaction_and_restart_authorization_modes() {
    let root = temp();
    let clock = Arc::new(TestClock(AtomicI64::new(20_000)));
    let host = instance(root.path(), &clock);
    let cursor = host.service().snapshot().unwrap().cursor;
    let selected = create_room(&host, ROOM, true);
    let idle = create_room(&host, "idle", false);
    let session = create_room(&host, "session-only", true);
    let removed = create_room(&host, "revoked", true);
    let fixture = provider(
        format!("http://127.0.0.1/index.m3u8?sig={SECRET_MARKER}"),
        Some(25_000),
    );
    let auth = host.source_authorization();
    auth.install_provider(fixture.clone()).unwrap();
    let first = auth
        .grant(
            &command("grant-live", 0),
            &selected.room_id,
            NativeSourceGrant::Provider,
        )
        .unwrap();
    let reference = first.authorization_ref.as_deref().unwrap();
    assert_eq!(
        auth.grant(
            &command("grant-live", 0),
            &selected.room_id,
            NativeSourceGrant::Provider
        )
        .unwrap(),
        first
    );
    assert_eq!(fixture.verified.load(Ordering::SeqCst), 1);
    let conflict = auth
        .reauthorize(
            &command("wrong-revision", 0),
            &selected.room_id,
            NativeSourceGrant::Provider,
        )
        .unwrap_err();
    assert_eq!(conflict.code, ErrorCode::RevisionConflict);
    assert_eq!(
        auth.authorized_url(&identity("idle"), reference)
            .unwrap_err()
            .code,
        ErrorCode::SourceAuthorizationRequired
    );
    let limit = auth.authorized_url(&identity(ROOM), reference).unwrap_err();
    assert_eq!(limit.retry_at_ms, Some(25_000));
    assert_eq!(
        auth.authorized_url(&identity(ROOM), reference).unwrap_err(),
        limit
    );
    assert_eq!(fixture.fetched.load(Ordering::SeqCst), 1);
    clock.set(25_000);
    assert_eq!(
        auth.authorized_url(&identity(ROOM), reference).unwrap(),
        fixture.url
    );

    let next = auth
        .reauthorize(
            &command("grant-new-live", 1),
            &selected.room_id,
            NativeSourceGrant::Provider,
        )
        .unwrap();
    assert_eq!(next.revision, 2);
    assert_ne!(next.authorization_ref, first.authorization_ref);
    assert_eq!(
        auth.validate_reference(&identity(ROOM), reference)
            .unwrap_err()
            .code,
        ErrorCode::SourceAuthorizationRequired
    );
    let stale_replay = auth
        .grant(
            &command("grant-live", 0),
            &selected.room_id,
            NativeSourceGrant::Provider,
        )
        .unwrap();
    assert_eq!(stale_replay.authorization_ref, None);
    assert_eq!(stale_replay.state, SourceAuthorizationState::Revoked);
    auth.grant(
        &command("grant-idle", 0),
        &idle.room_id,
        NativeSourceGrant::Provider,
    )
    .unwrap();
    let direct = auth
        .grant(
            &command("grant-session", 0),
            &session.room_id,
            NativeSourceGrant::SessionUrl(fixture.url.clone()),
        )
        .unwrap();
    assert_eq!(
        auth.authorized_url(
            &identity("session-only"),
            direct.authorization_ref.as_deref().unwrap()
        )
        .unwrap(),
        fixture.url
    );
    auth.grant(
        &command("grant-revoked", 0),
        &removed.room_id,
        NativeSourceGrant::Provider,
    )
    .unwrap();
    let revoked = auth
        .revoke(
            &command("revoke", 1),
            &removed.room_id,
            SourceRevocationReason::Operator,
        )
        .unwrap();
    assert_eq!(revoked.state, SourceAuthorizationState::Revoked);
    assert_eq!(revoked.revision, 2);
    let stored = host.store.source_authorizations().unwrap();
    let removed_record = stored
        .iter()
        .find(|item| item.room_id == removed.room_id)
        .unwrap();
    assert_eq!(removed_record.revoked_revision, Some(2));
    assert_eq!(
        removed_record.revoked_reason,
        Some(SourceRevocationReason::Operator)
    );
    assert_eq!(removed_record.revoked_at_ms, Some(25_000));

    let outputs = serde_json::to_vec(&json!({
        "list": auth.list().unwrap(), "capabilities": host.source_capabilities(),
        "events": host.service().events(&cursor, 128).unwrap(), "provider_error": limit,
    }))
    .unwrap();
    assert!(!contains_mark(&outputs));
    let mut wal_path = host.store.database_path().as_os_str().to_owned();
    wal_path.push("-wal");
    for file in [
        host.store.database_path().to_path_buf(),
        PathBuf::from(wal_path),
    ] {
        if file.exists() {
            assert!(!contains_mark(&fs::read(file).unwrap()));
        }
    }
    drop(host);

    let reopened = instance(root.path(), &clock);
    let auth = reopened.source_authorization();
    assert!(auth.resumable_rooms().unwrap().is_empty());
    auth.install_provider(fixture.clone()).unwrap();
    assert_eq!(auth.resumable_rooms().unwrap(), [selected.room_id]);
    assert_eq!(
        auth.list()
            .unwrap()
            .into_iter()
            .find(|view| view.room_id == session.room_id)
            .unwrap()
            .state,
        SourceAuthorizationState::ReauthorizationRequired
    );
    assert_eq!(
        auth.authorized_url(
            &identity("session-only"),
            direct.authorization_ref.as_deref().unwrap()
        )
        .unwrap_err()
        .code,
        ErrorCode::SourceAuthorizationRequired
    );
    assert_eq!(
        fixture.fetched.load(Ordering::SeqCst),
        2,
        "reopen must not fetch any provider URL"
    );
}

#[test]
fn revoke_drops_inflight_loopback_data_and_invalidates_reader_and_confirmation_tickets() {
    let root = temp();
    let clock = Arc::new(TestClock(AtomicI64::new(30_000)));
    let host = instance(root.path(), &clock);
    let room = create_room(&host, ROOM, true);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let path = format!("/segment.ts?sig={SECRET_MARKER}");
    let fixture = provider(format!("http://{address}{path}"), None);
    let auth = host.source_authorization();
    auth.install_provider(fixture).unwrap();
    let granted = auth
        .grant(
            &command("grant", 0),
            &room.room_id,
            NativeSourceGrant::Provider,
        )
        .unwrap();
    let reference = granted.authorization_ref.as_deref().unwrap();
    let current_room = host
        .service()
        .rooms(false)
        .unwrap()
        .into_iter()
        .find(|item| item.room_id == room.room_id)
        .unwrap();
    let ticket = host
        .remember_observation(RecordingObservation::fixture(
            &current_room,
            auth.authorized_url(&identity(ROOM), reference).unwrap(),
            clock.now_ms(),
        ))
        .unwrap();
    assert!(!contains_mark(&serde_json::to_vec(&ticket).unwrap()));

    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    thread::scope(|scope| {
        let server = scope.spawn(move || {
            let (mut wire, _) = listener.accept().unwrap();
            wire.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut request = String::new();
            BufReader::new(&wire).read_line(&mut request).unwrap();
            assert!(request.starts_with(&format!("GET {path} ")));
            started_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            wire.write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 6\r\n\r\nsecret")
                .unwrap();
        });
        let read = scope.spawn(move || {
            authorized_read(auth, &identity(ROOM), reference, || {
                let route = auth.authorized_url(&identity(ROOM), reference).unwrap();
                let target = route.splitn(4, '/').nth(3).unwrap();
                let mut wire =
                    TcpStream::connect_timeout(&address, Duration::from_secs(5)).unwrap();
                wire.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                write!(wire, "GET /{target} HTTP/1.0\r\n\r\n").unwrap();
                let mut response = Vec::new();
                wire.read_to_end(&mut response).unwrap();
                assert!(response.ends_with(b"secret"));
                Ok(response)
            })
        });
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        auth.revoke(
            &command("revoke-inflight", 1),
            &room.room_id,
            SourceRevocationReason::Operator,
        )
        .unwrap();
        release_tx.send(()).unwrap();
        assert_eq!(
            read.join().unwrap().unwrap_err().code,
            ErrorCode::SourceAuthorizationRequired
        );
        server.join().unwrap();
    });
    let closed = authorized_read(auth, &identity(ROOM), reference, || -> TaskResult<()> {
        panic!("revoked reader ticket unexpectedly scheduled another network read")
    })
    .unwrap_err();
    assert_eq!(closed.code, ErrorCode::SourceAuthorizationRequired);
    assert_eq!(
        host.start_recording(
            &room.room_id,
            "start-stale",
            ticket.observation_ref.as_deref()
        )
        .unwrap_err()
        .message,
        "liveclip_recording_observation_stale"
    );
}

fn contains_mark(bytes: &[u8]) -> bool {
    bytes
        .windows(SECRET_MARKER.len())
        .any(|part| part == SECRET_MARKER.as_bytes())
}

fn register(host: &LiveclipInstance, source: &Path) -> (String, PathBuf) {
    let reference = host
        .register_media_reference(
            FileGuard::open(source).unwrap(),
            MediaReferencePurpose::LocalImport,
            "合成片段.ts",
        )
        .unwrap();
    let copy = host
        .store
        .storage_directory()
        .join("media")
        .join(&reference)
        .join(SOURCE_FILE);
    (reference, copy)
}

fn import(
    host: &LiveclipInstance,
    request_id: &str,
    reference: &str,
) -> TaskResult<SubmissionReceipt> {
    host.submit_local_import(&TaskSubmission {
        request_id: request_id.into(),
        kind: TaskKind::Import,
        input_version: 1,
        input: json!({"media_refs":[reference]}),
        max_attempts: 1,
    })
}

#[test]
fn expiry_reservation_and_consumption_are_mutually_exclusive() {
    let root = temp();
    let original = root.path().join("合成 原片.ts");
    fs::write(&original, vec![0x47; 376]).unwrap();
    let clock = Arc::new(TestClock(AtomicI64::new(1_000)));
    let host = instance(root.path(), &clock);
    let (consumed, kept) = register(&host, &original);
    let (reserved, removed) = register(&host, &original);
    import(&host, "consume-first", &consumed).unwrap();

    clock.set(301_001);
    assert!(
        host.store
            .reserve_media_expiry(&consumed, clock.now_ms())
            .unwrap()
            .is_none()
    );
    assert!(
        host.store
            .reserve_media_expiry(&reserved, clock.now_ms())
            .unwrap()
            .is_some()
    );
    clock.set(3_000);
    assert!(import(&host, "consume-too-late", &reserved).is_err());
    assert!(removed.exists(), "reservation precedes disk I/O");
    clock.set(301_001);
    let round = host.scheduler().dispatch_round(&[]).unwrap();
    let outcome = round.media_expiry.unwrap().unwrap();
    assert_eq!(outcome.removed, 1);
    assert!(kept.exists());
    assert!(!removed.exists());
    assert!(
        host.scheduler()
            .dispatch_round(&[])
            .unwrap()
            .media_expiry
            .is_none()
    );
    assert_eq!(fs::read(&original).unwrap(), vec![0x47; 376]);
}

#[test]
fn dispatch_rounds_with_expiry_sweep_leave_drain_completable() {
    let root = temp();
    let clock = Arc::new(TestClock(AtomicI64::new(1_000)));
    let host = instance(root.path(), &clock);
    // The first round runs the sweep; the following rounds are not due and skip it.
    for _ in 0..5 {
        drop(host.scheduler().dispatch_round(&[]).unwrap());
    }
    let progress = host.scheduler().begin_drain().unwrap();
    assert_eq!(progress.unverified, 0, "sweep activity must complete");
    assert_eq!(progress.critical_writes_pending, 0);
    assert!(progress.complete, "an idle host must finish draining");
}

#[test]
fn expiry_leaves_replacements_and_open_refs_and_reconciles_renamed_copy_after_reopen() {
    let root = temp();
    let original = root.path().join("合成 原片.ts");
    let bytes = vec![0x47; 376];
    fs::write(&original, &bytes).unwrap();
    let clock = Arc::new(TestClock(AtomicI64::new(1_000)));
    let host = instance(root.path(), &clock);
    let (changed, substituted) = register(&host, &original);
    let (open, occupied) = register(&host, &original);
    let (interrupted, pending) = register(&host, &original);
    let saved_copy = substituted.with_file_name("old.keep");
    fs::rename(&substituted, &saved_copy).unwrap();
    fs::write(&substituted, &bytes).unwrap();
    clock.set(301_001);
    host.store
        .reserve_media_expiry(&interrupted, clock.now_ms())
        .unwrap()
        .unwrap();
    let directory = DirectoryGuard::open(pending.parent().unwrap()).unwrap();
    host.store
        .plan_media_expiry(&interrupted, &directory_key(&directory))
        .unwrap();
    let id = directory.identity();
    drop(directory);
    let private = PublicationParent::open(pending.parent().unwrap().parent().unwrap()).unwrap();
    let quarantined = format!("expired-{interrupted}");
    drop(
        rename_export_directory(
            &private,
            OsStr::new(&interrupted),
            id,
            &private,
            OsStr::new(&quarantined),
        )
        .unwrap(),
    );
    drop(private);
    let held = FileGuard::open(&occupied).unwrap();

    drop(host);
    let reopened = instance(root.path(), &clock);
    let round = reopened.scheduler().dispatch_round(&[]).unwrap();
    let stats = round.media_expiry.unwrap().unwrap();
    assert_eq!(stats.removed, 1);
    assert_eq!(stats.deferred, 2);
    assert!(
        !pending
            .parent()
            .unwrap()
            .with_file_name(quarantined)
            .exists()
    );
    assert!(occupied.exists());
    assert_eq!(fs::read(&substituted).unwrap(), bytes);
    assert_eq!(fs::read(&saved_copy).unwrap(), bytes);
    let retry = reopened.store.due_media_expiries(361_001, 8).unwrap();
    assert_eq!(
        retry
            .iter()
            .find(|item| item.reference == changed)
            .unwrap()
            .issue,
        Some(MediaExpiryIssue::IdentityMismatch)
    );
    assert_eq!(
        retry
            .iter()
            .find(|item| item.reference == open)
            .unwrap()
            .issue,
        Some(MediaExpiryIssue::Occupied)
    );
    drop(held);
    clock.set(361_001);
    let stats = reopened.media_expiry.run().unwrap();
    assert_eq!(stats.removed, 1);
    assert_eq!(stats.deferred, 1);
    assert!(!occupied.exists());
    assert_eq!(fs::read(&substituted).unwrap(), bytes);
}

const MANUAL_LEAF: &str =
    "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:14\n#EXTINF:3,\nseg.ts\n";
const MANUAL_ANCHOR: &str = "synthetic-anchor-private-body";

fn fixture_get(address: SocketAddr, path: &str) -> Vec<u8> {
    let mut wire = TcpStream::connect_timeout(&address, Duration::from_secs(3)).unwrap();
    wire.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    write!(wire, "GET {path} HTTP/1.0\r\n\r\n").unwrap();
    let mut response = Vec::new();
    wire.read_to_end(&mut response).unwrap();
    let end = response
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .unwrap();
    assert!(
        !response[..end]
            .windows(b"x-live-broadcast-id".len())
            .any(|bytes| bytes.eq_ignore_ascii_case(b"x-live-broadcast-id"))
    );
    response.split_off(end + 4)
}

struct ManualFixtureProvider {
    address: SocketAddr,
    path: String,
    url: String,
}

impl NativeSourceProvider for ManualFixtureProvider {
    fn verify_room(
        &self,
        room: &RoomIdentity,
        pasted_url: Option<&str>,
    ) -> TaskResult<RoomIdentity> {
        assert!(pasted_url == Some(self.url.as_str()));
        assert_eq!(
            fixture_get(self.address, &self.path),
            MANUAL_LEAF.as_bytes()
        );
        Ok(room.clone())
    }

    fn can_reacquire(&self, _: &RoomIdentity) -> bool {
        false
    }
    fn fetch_url(&self, _: &RoomIdentity) -> TaskResult<String> {
        unreachable!("session URL stays in host memory")
    }
}

impl SessionMediaReader for ManualFixtureProvider {
    fn resolved(&self) -> ResolvedSource {
        ResolvedSource {
            opaque_handle: self.url.clone(),
            stable_broadcast_id: None,
            actual_quality: Some("720p".into()),
        }
    }

    fn recheck(
        &mut self,
        query: &SourceQuery,
        guard: &dyn Fn() -> TaskResult<()>,
    ) -> TaskResult<()> {
        guard()?;
        assert!(query.source_ref == self.url);
        let leaf = fixture_get(self.address, &self.path);
        guard()?;
        let anchor = fixture_get(self.address, "/seg.ts");
        guard()?;
        assert_eq!(leaf, MANUAL_LEAF.as_bytes());
        assert_eq!(anchor, MANUAL_ANCHOR.as_bytes());
        Ok(())
    }

    fn playlist(
        &mut self,
        _: usize,
        _: &dyn Fn() -> TaskResult<()>,
    ) -> TaskResult<liveclip_capture::ReaderPlaylist> {
        panic!("a stale session must not reach the capture Reader")
    }

    fn chunk(&mut self, _: &str, _: usize, _: &dyn Fn() -> TaskResult<()>) -> TaskResult<Vec<u8>> {
        panic!("a stale session must not reach the capture Reader")
    }
}

#[test]
fn manual_confirmation_binds_redacted_receipt_and_reopen_settles_without_a_reader() {
    let root = temp();
    let clock = Arc::new(TestClock(AtomicI64::new(10_000)));
    let manifest = super::phase_h_tests::tools_manifest(root.path());
    let make_host = || {
        let clock = clock.clone();
        LiveclipHost::new(
            root.path().into(),
            root.path().into(),
            ResourceManifest {
                ffmpeg: manifest.ffmpeg.clone(),
                ffprobe: manifest.ffprobe.clone(),
                ..Default::default()
            },
            move |_, _, _| {
                let mut ports = ports(clock.clone());
                ports.media_references = Arc::new(NoExternalMedia);
                Ok(ports)
            },
        )
        .enter()
        .unwrap()
    };
    let host = make_host();
    let room = create_room(&host, "manual-room", false);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let path = format!("/manual.m3u8?signature={SECRET_MARKER}");
    let url = format!("http://{address}{path}");
    let server = thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        for body in [MANUAL_LEAF, MANUAL_LEAF, MANUAL_ANCHOR] {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut wire = loop {
                match listener.accept() {
                    Ok((wire, _)) => break wire,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        thread::sleep(Duration::from_millis(1))
                    }
                    Err(error) => panic!("fixture accept: {error}"),
                }
            };
            wire.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut request = String::new();
            BufReader::new(&wire).read_line(&mut request).unwrap();
            write!(
                wire,
                "HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let fixture = || ManualFixtureProvider {
        address,
        path: path.clone(),
        url: url.clone(),
    };
    let authority = host.source_authorization();
    authority.install_provider(Arc::new(fixture())).unwrap();
    assert!(!host.source_capabilities()[0].supports_stable_broadcast_id);
    assert!(Arc::ptr_eq(
        &host.source_probe().unwrap(),
        &host.source_probe().unwrap()
    ));
    let start = Instant::now();
    let grant = authority
        .grant(
            &command("manual-grant", 0),
            &room.room_id,
            NativeSourceGrant::SessionUrl(url.clone()),
        )
        .unwrap();
    let authorization_ms = start.elapsed().as_secs_f64() * 1_000.0;
    let current = host
        .service()
        .rooms(false)
        .unwrap()
        .into_iter()
        .find(|item| item.room_id == room.room_id)
        .unwrap();
    let cursor = host.service().snapshot().unwrap().cursor;
    let observation = host
        .remember_observation(RecordingObservation::manual_fixture(
            &current,
            url.clone(),
            clock.now_ms(),
            Box::new(fixture()),
        ))
        .unwrap();
    assert!(observation.confirmation_required);
    let reference = observation.observation_ref.as_deref().unwrap();
    assert!(
        host.start_recording(&room.room_id, "manual-claim", None)
            .is_err()
    );
    assert!(
        host.poll_authorized_room(&room.room_id, "automatic")
            .unwrap()
            .is_none()
    );
    let start = Instant::now();
    let receipt = host
        .start_recording(&room.room_id, "manual-claim", Some(reference))
        .unwrap();
    let confirmation_ms = start.elapsed().as_secs_f64() * 1_000.0;
    println!(
        "J host fixture authorization={authorization_ms:.3} ms confirmation={confirmation_ms:.3} ms"
    );
    server.join().unwrap();
    assert!(receipt.created);
    assert_eq!(
        host.start_recording(&room.room_id, "manual-claim", Some(reference))
            .unwrap()
            .task_id,
        receipt.task_id
    );
    assert_eq!(
        host.start_recording(&room.room_id, "manual-claim", Some("wrong-ticket"))
            .unwrap_err()
            .code,
        ErrorCode::RequestConflict
    );
    assert!(
        host.start_recording(&room.room_id, "different-request", Some(reference))
            .is_err()
    );

    let key = grant.authorization_ref.as_deref().unwrap();
    let other = BroadcastClaim {
        room_id: room.room_id.clone(),
        identity: BroadcastIdentity::ConfirmedSession("other-manual".into()),
        recording_task: TaskSubmission {
            request_id: "another-confirmation".into(),
            kind: TaskKind::Recording,
            input_version: 2,
            max_attempts: 1,
            input: json!({"manual":{"session_id":"other-manual","confirmation_hash":"f".repeat(64)}}),
        },
    };
    assert_eq!(
        host.service()
            .claim_authorized_confirmed_session(&other, key, grant.revision, current.revision)
            .unwrap_err()
            .code,
        ErrorCode::StorageBusy
    );
    authority
        .revoke(
            &command("manual-revoke", grant.revision),
            &room.room_id,
            SourceRevocationReason::Operator,
        )
        .unwrap();
    let wire=serde_json::to_vec(&json!({
        "observation":observation,"receipt":receipt,"events":host.service().events(&cursor,128).unwrap(),
        "diagnostic":host.start_recording(&room.room_id,"different-request",Some(reference)).unwrap_err(),
    })).unwrap();
    let hash = format!("{:x}", Sha256::digest(MANUAL_ANCHOR.as_bytes()));
    let leaf = Sha256::digest(url.as_bytes());
    let assert_redacted = |bytes: &[u8]| {
        for marker in [
            SECRET_MARKER.as_bytes(),
            url.as_bytes(),
            MANUAL_ANCHOR.as_bytes(),
            hash.as_bytes(),
            &leaf[..],
        ] {
            assert!(!bytes.windows(marker.len()).any(|part| part == marker));
        }
    };
    assert_redacted(&wire);
    let mut wal = host.store.database_path().as_os_str().to_owned();
    wal.push("-wal");
    for path in [host.store.database_path().to_path_buf(), PathBuf::from(wal)] {
        if path.is_file() {
            assert_redacted(&fs::read(path).unwrap());
        }
    }
    let task_id = receipt.task_id.clone();
    drop(host);

    let reopened = make_host();
    assert_eq!(
        reopened
            .start_recording(&room.room_id, "manual-claim", Some(reference))
            .unwrap()
            .task_id,
        task_id
    );
    let work = reopened
        .scheduler()
        .dispatch_round(&[TaskKind::Recording])
        .unwrap()
        .claims
        .pop()
        .unwrap()
        .unwrap();
    let input = serde_json::to_vec(&work.task.request.input).unwrap();
    assert_redacted(&input);
    assert!(
        !input
            .windows(reference.len())
            .any(|part| part == reference.as_bytes())
    );
    assert_eq!(work.task.request.max_attempts, 1);
    assert_eq!(
        reopened.run_authorized_capture(work).unwrap(),
        CaptureTermination::Interrupted { retry_at_ms: None }
    );
    let settled = reopened.service().task(&task_id).unwrap();
    assert_eq!(settled.state, TaskState::Failed);
    assert!(
        reopened
            .service()
            .retry_task(&command("retry-manual", settled.revision), &task_id)
            .is_err()
    );
}

#[test]
fn session_url_provider_probes_and_confirms_real_loopback() {
    use crate::liveclip_entry::{AuthorizationInput, authorize};
    let root = temp();
    let clock = Arc::new(TestClock(AtomicI64::new(10_000)));
    let manifest = super::phase_h_tests::tools_manifest(root.path());
    let make_host = || {
        let fixture_clock = clock.clone();
        let ports_clock = clock.clone();
        LiveclipHost::new(
            root.path().into(),
            root.path().into(),
            ResourceManifest {
                ffmpeg: manifest.ffmpeg.clone(),
                ffprobe: manifest.ffprobe.clone(),
                ..Default::default()
            },
            move |_, _, _| {
                let mut ports = ports(ports_clock.clone());
                ports.media_references = Arc::new(NoExternalMedia);
                Ok(ports)
            },
        )
        .with_session_url_provider()
        .with_source_probe_for_test(Arc::new(
            live_source::HlsSource::loopback_fixture(fixture_clock).unwrap(),
        ))
        .enter()
        .unwrap()
    };
    let host = make_host();
    let room = create_room(&host, "session-url-room", false);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let server = thread::spawn(move || {
        for _ in 0..9 {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut wire = loop {
                match listener.accept() {
                    Ok((wire, _)) => break wire,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(error) => panic!("fixture accept: {error}"),
                }
            };
            wire.set_nonblocking(false).unwrap();
            wire.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut request = String::new();
            BufReader::new(&wire).read_line(&mut request).unwrap();
            let path = request.split_whitespace().nth(1).unwrap();
            if path.starts_with("/redirect") {
                wire.write_all(b"HTTP/1.0 302 Found\r\nLocation: http://127.0.0.1:1/rejected\r\nContent-Length: 0\r\n\r\n").unwrap();
                continue;
            }
            let body = if path.starts_with("/empty") {
                "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:14\n"
            } else if path.starts_with("/ended") {
                "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:14\n#EXTINF:3,\nseg.ts\n#EXT-X-ENDLIST\n"
            } else if path.starts_with("/invalid") {
                SECRET_MARKER
            } else if path.starts_with("/seg.ts") {
                MANUAL_ANCHOR
            } else {
                MANUAL_LEAF
            };
            write!(
                wire,
                "HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let grant = |id: &str, url: String| {
        serde_json::to_value(authorize(
            &host,
            AuthorizationInput::Grant {
                command: command(id, 0),
                room_id: room.room_id.clone(),
                url,
            },
        ))
        .unwrap()
    };
    let url = |path| format!("http://{address}/{path}?signature={SECRET_MARKER}");
    for (i, (path, issue)) in [
        ("empty", "liveclip_probe_empty"),
        ("ended", "liveclip_probe_ended"),
        ("invalid", "liveclip_probe_invalid_playlist"),
        ("redirect", "liveclip_probe_redirect_rejected"),
    ]
    .into_iter()
    .enumerate()
    {
        clock.set(10_000 + i as i64 * 120_000);
        let reply = grant(path, url(path));
        assert_eq!(reply["diagnostic"]["code"], issue);
        assert!(!reply.to_string().contains(SECRET_MARKER));
    }
    assert_eq!(
        grant("address", "https://127.0.0.2:1/private".into())["diagnostic"]["code"],
        "liveclip_probe_address_rejected"
    );
    clock.set(500_000);
    let start = Instant::now();
    let granted = grant("valid", url("live"));
    assert_eq!(granted["ok"], true);
    let auth = start.elapsed();
    clock.set(505_000);
    let cursor = host.service().snapshot().unwrap().cursor;
    let observation = host.observe_room(&room.room_id).unwrap();
    assert!(observation.confirmation_required);
    assert!(
        host.start_recording(&room.room_id, "confirm", None)
            .is_err()
    );
    clock.set(510_000);
    let start = Instant::now();
    let receipt = host
        .start_recording(
            &room.room_id,
            "confirm",
            observation.observation_ref.as_deref(),
        )
        .unwrap();
    let confirm = start.elapsed();
    assert!(receipt.created);
    println!(
        "SessionUrl authorization={:.3} ms confirmation={:.3} ms",
        auth.as_secs_f64() * 1000.,
        confirm.as_secs_f64() * 1000.
    );
    server.join().unwrap();
    let wire = serde_json::to_vec(&json!({
        "grant": granted, "observation": observation, "receipt": receipt,
        "task": host.service().task(&receipt.task_id).unwrap(),
        "events": host.service().events(&cursor, 128).unwrap(),
    }))
    .unwrap();
    let digest = format!("{:x}", Sha256::digest(MANUAL_ANCHOR));
    let leaf = url("live");
    let assert_redacted = |bytes: &[u8]| {
        for marker in [SECRET_MARKER, MANUAL_ANCHOR, digest.as_str(), leaf.as_str()] {
            assert!(
                !bytes
                    .windows(marker.len())
                    .any(|part| part == marker.as_bytes())
            );
        }
    };
    assert_redacted(&wire);
    for name in ["liveclip.sqlite3", "liveclip.sqlite3-wal"] {
        if let Ok(bytes) = fs::read(root.path().join("liveclip-v2").join(name)) {
            assert_redacted(&bytes);
        }
    }
    drop(host);
    let reopened = make_host();
    let authority = reopened.source_authorization();
    assert_eq!(
        authority.list().unwrap()[0].state,
        SourceAuthorizationState::ReauthorizationRequired
    );
    assert!(authority.resumable_rooms().unwrap().is_empty());
    assert!(
        reopened
            .poll_authorized_room(&room.room_id, "automatic")
            .unwrap()
            .is_none()
    );
}
