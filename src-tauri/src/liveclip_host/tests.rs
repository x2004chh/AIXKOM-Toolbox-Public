use super::{
    resources::{ArtifactKind, ArtifactPin, ResourceFailure},
    *,
};
use liveclip_service::{
    BroadcastClaim, BroadcastIdentity, BroadcastQueue, CaptureRecoveryRequest, CheckedExportItem,
    ExportPublication, FileFingerprint, LiveclipManagement, MonitorChange, PreviousOwnerStatus,
    RevisionRequest, RoomSettings, TaskKind, TaskService, TaskState, TaskSubmission,
    VerifiedCaptureStaging, WriteScope, WriterGuard,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    process::Command,
    sync::{
        Barrier,
        atomic::{AtomicI64, AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};
use tempfile::{Builder, TempDir};

struct FixedClock(AtomicI64);

impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

pub(super) struct NoWake;
impl EventWake for NoWake {
    fn wake(&self) {}
}

pub(super) struct DeniedPorts;
impl WriterOwnershipPort for DeniedPorts {
    fn acquire(&self, _: &WriteScope) -> TaskResult<Box<dyn WriterGuard>> {
        Ok(Box::new(Self))
    }
}
impl WriterGuard for DeniedPorts {
    fn previous_owner_status(
        &self,
        _: &liveclip_service::TaskFence,
    ) -> TaskResult<PreviousOwnerStatus> {
        Ok(PreviousOwnerStatus::Unverified)
    }
}
impl MediaReferencePort for DeniedPorts {
    fn resolve_readonly(&self, _: &str) -> TaskResult<PathBuf> {
        Err(unavailable())
    }
}
impl ExportDirectoryPort for DeniedPorts {
    fn allocate_staging(&self, _: &str, _: &str) -> TaskResult<(String, PathBuf)> {
        Err(unavailable())
    }
    fn verify_staging(&self, _: &str, _: &[CheckedExportItem]) -> TaskResult<FileFingerprint> {
        Err(unavailable())
    }
    fn final_fingerprint(&self, _: &ExportPublication) -> TaskResult<Option<FileFingerprint>> {
        Err(unavailable())
    }
    fn publish_no_replace(&self, _: &ExportPublication) -> TaskResult<()> {
        Err(unavailable())
    }
}
impl CaptureRecoveryPort for DeniedPorts {
    fn verify_staging(
        &self,
        _: &CaptureRecoveryRequest,
    ) -> TaskResult<Vec<VerifiedCaptureStaging>> {
        panic!("recovery must never verify staging without a reclaimed owner");
    }
}

fn unavailable() -> TaskError {
    fault(
        ErrorCode::CapabilityUnavailable,
        "fixture_unavailable",
        false,
    )
}

pub(super) fn temp() -> TempDir {
    Builder::new().prefix("直播 宿主 测试 ").tempdir().unwrap()
}

pub(super) fn ports(clock: Arc<dyn Clock>) -> HostPorts {
    HostPorts {
        clock,
        wake: Arc::new(NoWake),
        ownership: Arc::new(DeniedPorts),
        export_directories: Arc::new(DeniedPorts),
        media_references: Arc::new(DeniedPorts),
        capture_recovery: Some(Arc::new(DeniedPorts)),
    }
}

fn pin(bytes: &[u8]) -> ArtifactPin {
    ArtifactPin {
        bytes: bytes.len() as u64,
        sha256: Sha256::digest(bytes).into(),
    }
}

#[test]
fn lazy_entry_failure_releases_resources_and_retry_is_single_flight() {
    let root = temp();
    let resource_root = temp();
    let bin = resource_root.path().join("runtime/liveclip/bin");
    fs::create_dir_all(&bin).unwrap();
    let ffmpeg = bin.join("ffmpeg.exe");
    fs::write(&ffmpeg, b"program").unwrap();

    let calls = Arc::new(AtomicUsize::new(0));
    let host = LiveclipHost::new(
        root.path().into(),
        resource_root.path().into(),
        ResourceManifest {
            ffmpeg: Some(pin(b"program")),
            ..ResourceManifest::default()
        },
        {
            let calls = Arc::clone(&calls);
            move |_, _, resources| {
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    assert!(resources.path(ArtifactKind::Ffmpeg).is_ok());
                    return Err(unavailable());
                }
                Ok(ports(Arc::new(WallClock)))
            }
        },
    );
    assert!(host.entered().unwrap().is_none());
    assert!(!root.path().join("liveclip-v2").exists());
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    assert!(host.enter().is_err());
    assert!(host.enter().is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // A failed assembly must not leave the verified executable pinned.
    fs::write(&ffmpeg, b"program").unwrap();

    let start = Barrier::new(7);
    let entries = thread::scope(|scope| {
        let threads: Vec<_> = (0..6)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    host.retry_entry().unwrap()
                })
            })
            .collect();
        start.wait();
        threads
            .into_iter()
            .map(|child| child.join().unwrap())
            .collect::<Vec<_>>()
    });
    let entry = &entries[0];
    assert!(entries.iter().all(|other| Arc::ptr_eq(entry, other)));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(
        entry
            .directories()
            .storage
            .join("liveclip.sqlite3")
            .is_file()
    );
    assert!(entry.directories().recordings.is_dir());
    let opened = entry
        .directories()
        .open_directory(HostDirectory::Recordings)
        .unwrap();
    assert_eq!(
        opened.identity(),
        DirectoryGuard::open(&entry.directories().recordings)
            .unwrap()
            .identity()
    );
    assert!(entry.directories().preview_cache.is_dir());
    assert_eq!(entry.service().snapshot().unwrap().summary.active, 0);
    assert!(fs::write(&ffmpeg, b"changed").is_err());
}

#[test]
fn resource_pins_are_independent_and_hold_the_verified_object() {
    let root = temp();
    let bin = root.path().join("runtime/liveclip/bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("ffmpeg.exe"), b"mpeg").unwrap();
    fs::write(bin.join("ffprobe.exe"), b"fake").unwrap();
    fs::write(bin.join("liveclip-asr-worker.exe"), b"worker").unwrap();

    let verified = Resources::verify(
        root.path(),
        &ResourceManifest {
            ffmpeg: Some(pin(b"mpeg")),
            ffprobe: Some(pin(b"real")),
            speech_worker: Some(pin(b"wrong length")),
            speech_model: Some(pin(b"model")),
        },
    );
    assert_eq!(
        verified.path(ArtifactKind::Ffmpeg).unwrap(),
        bin.join("ffmpeg.exe")
    );
    assert_eq!(
        verified.path(ArtifactKind::Ffprobe),
        Err(ResourceFailure::HashMismatch)
    );
    assert_eq!(verified.speech_checks(), (0, 0));
    assert!(verified.prepare_speech(false).is_err());
    assert_eq!(
        verified.path(ArtifactKind::SpeechModel),
        Err(ResourceFailure::Missing)
    );
    assert_eq!(
        verified.path(ArtifactKind::SpeechWorker),
        Err(ResourceFailure::SizeMismatch)
    );
    assert!(fs::rename(bin.join("ffmpeg.exe"), bin.join("replacement.exe")).is_err());
    drop(verified);
    fs::rename(bin.join("ffmpeg.exe"), bin.join("replacement.exe")).unwrap();
}

/// L11a: while `Resources` holds the verified artifacts, no directory on the install chain and
/// no artifact may be renamed, replaced or rewritten. Each attempt that succeeds is reported, and
/// a released control run proves the same attempts would otherwise succeed.
#[test]
fn held_resources_block_directory_and_artifact_replacement() {
    let temp = temp();
    let install = temp.path().join("安装 根");
    let liveclip = install.join("runtime/liveclip");
    let bin = liveclip.join("bin");
    let whisper = liveclip.join("models/whisper");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&whisper).unwrap();
    let artifacts = [
        (bin.join("ffmpeg.exe"), b"ffmpeg".as_slice()),
        (bin.join("ffprobe.exe"), b"ffprobe".as_slice()),
        (bin.join("liveclip-asr-worker.exe"), b"worker".as_slice()),
        (whisper.join("ggml-model.bin"), b"model".as_slice()),
    ];
    for (path, bytes) in &artifacts {
        fs::write(path, bytes).unwrap();
    }
    let directories = [
        ("runtime", install.join("runtime")),
        ("liveclip", liveclip.clone()),
        ("bin", bin.clone()),
        ("models", liveclip.join("models")),
        ("whisper", whisper.clone()),
    ];
    let attempts = |label: &str| -> Vec<String> {
        let mut succeeded = Vec::new();
        for (name, directory) in &directories {
            let moved = directory.with_file_name(format!("{name}-moved"));
            if fs::rename(directory, &moved).is_ok() {
                succeeded.push(format!("{label}: rename {name}"));
                // A fresh directory would now answer to the verified name.
                if fs::create_dir(directory).is_ok() {
                    succeeded.push(format!("{label}: replace {name}"));
                    fs::remove_dir(directory).unwrap();
                }
                fs::rename(&moved, directory).unwrap();
            }
        }
        for (path, bytes) in &artifacts {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let moved = path.with_extension("moved");
            if fs::rename(path, &moved).is_ok() {
                succeeded.push(format!("{label}: rename {name}"));
                fs::rename(&moved, path).unwrap();
            }
            let replacement = path.with_extension("replacement");
            fs::write(&replacement, bytes).unwrap();
            if fs::rename(&replacement, path).is_ok() {
                succeeded.push(format!("{label}: replace {name}"));
            } else {
                fs::remove_file(&replacement).unwrap();
            }
            if fs::OpenOptions::new().write(true).open(path).is_ok() {
                succeeded.push(format!("{label}: write {name}"));
            }
        }
        succeeded
    };

    let resources = Resources::verify(
        &install,
        &ResourceManifest {
            ffmpeg: Some(pin(b"ffmpeg")),
            ffprobe: Some(pin(b"ffprobe")),
            speech_worker: Some(pin(b"worker")),
            speech_model: Some(pin(b"model")),
        },
    );
    resources.prepare_speech(false).unwrap();
    for kind in [
        ArtifactKind::Ffmpeg,
        ArtifactKind::Ffprobe,
        ArtifactKind::SpeechWorker,
        ArtifactKind::SpeechModel,
    ] {
        assert!(resources.path(kind).is_ok(), "{kind:?}");
    }
    let held = attempts("held");
    for (path, bytes) in &artifacts {
        assert_eq!(fs::read(path).unwrap(), *bytes);
    }
    drop(resources);
    let released = attempts("released");
    println!("held={held:?}");
    println!("released={released:?}");
    assert!(held.is_empty(), "held resources allowed: {held:?}");
    for name in ["runtime", "liveclip", "bin", "ffmpeg.exe"] {
        assert!(
            released
                .iter()
                .any(|attempt| attempt.ends_with(&format!("rename {name}"))),
            "control run could not rename {name}: {released:?}"
        );
    }
}

#[test]
fn l11a_release_manifest_takes_only_fixed_path_pins() {
    use super::resources::ResourceManifest;
    use aixkom_self_test::ReleasePin;
    let production = ResourceManifest::release();
    assert_eq!(
        [
            production.ffmpeg.is_some(),
            production.ffprobe.is_some(),
            production.speech_worker.is_some(),
            production.speech_model.is_some(),
        ],
        [!aixkom_self_test::RELEASE_PINS.is_empty(); 4]
    );
    let manifest = ResourceManifest::from_pins(&[
        ReleasePin {
            kind: "ffmpeg",
            path: "runtime/liveclip/bin/ffmpeg.exe",
            bytes: 3,
            sha256: [1; 32],
        },
        // Right kind, another artifact's path: dropped.
        ReleasePin {
            kind: "ffprobe",
            path: "runtime/liveclip/bin/ffmpeg.exe",
            bytes: 3,
            sha256: [2; 32],
        },
        ReleasePin {
            kind: "unknown",
            path: "runtime/liveclip/bin/liveclip-asr-worker.exe",
            bytes: 3,
            sha256: [3; 32],
        },
        ReleasePin {
            kind: "speech_model",
            path: "runtime/liveclip/models/whisper/ggml-model.bin",
            bytes: 9,
            sha256: [4; 32],
        },
    ]);
    let ffmpeg = manifest.ffmpeg.clone().expect("fixed-path pin");
    assert_eq!((ffmpeg.bytes, ffmpeg.sha256), (3, [1; 32]));
    assert!(manifest.ffprobe.is_none() && manifest.speech_worker.is_none());
    let model = manifest.speech_model.clone().expect("fixed-path pin");
    assert_eq!((model.bytes, model.sha256), (9, [4; 32]));
    let root = temp();
    let resources = Resources::verify(root.path(), &manifest);
    assert_eq!(
        resources.path(ArtifactKind::Ffprobe),
        Err(ResourceFailure::PinUnavailable)
    );
    assert_eq!(
        resources.path(ArtifactKind::Ffmpeg),
        Err(ResourceFailure::Missing)
    );
}

#[test]
fn install_reparse_is_rejected() {
    let root = temp();
    let target_bin = root.path().join("fixture-target/runtime/liveclip/bin");
    let junction = root.path().join("install");
    fs::create_dir_all(&target_bin).unwrap();
    fs::write(target_bin.join("ffmpeg.exe"), b"program").unwrap();
    // A junction here is the rejected test input. It never supplies a tool path.
    let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let created = Command::new(system.join("System32/WindowsPowerShell/v1.0/powershell.exe"))
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$ErrorActionPreference = 'Stop'; New-Item -ItemType Junction -Path $env:L10B4_LINK -Target $env:L10B4_TARGET | Out-Null",
        ])
        .env("L10B4_LINK", &junction)
        .env("L10B4_TARGET", root.path().join("fixture-target"))
        .output()
        .unwrap();
    assert!(created.status.success(), "{created:?}");
    let verified = Resources::verify(
        &junction,
        &ResourceManifest {
            ffmpeg: Some(pin(b"program")),
            ..ResourceManifest::default()
        },
    );
    assert_eq!(
        verified.path(ArtifactKind::Ffmpeg),
        Err(ResourceFailure::UnsafePath)
    );
}

#[test]
fn path_cannot_fill_a_missing_install_artifact() {
    const CHILD: &str = "AIXKOM_L10B4_RESOURCE_TEST_ROOT";
    if let Some(root) = std::env::var_os(CHILD) {
        let path = PathBuf::from(root);
        let verified = Resources::verify(
            &path,
            &ResourceManifest {
                ffmpeg: Some(pin(b"program")),
                ..ResourceManifest::default()
            },
        );
        assert_eq!(
            verified.path(ArtifactKind::Ffmpeg),
            Err(ResourceFailure::Missing)
        );
        return;
    }
    let root = temp();
    let unsafe_path = temp();
    fs::write(unsafe_path.path().join("ffmpeg.exe"), b"program").unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "liveclip_host::tests::path_cannot_fill_a_missing_install_artifact",
        ])
        .env(CHILD, root.path())
        .env("PATH", unsafe_path.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
}

fn request(kind: TaskKind, id: &str) -> TaskSubmission {
    TaskSubmission {
        request_id: id.into(),
        kind,
        input_version: 1,
        input: json!({}),
        max_attempts: 3,
    }
}

fn queue_recording(service: &LiveclipService, id: &str) -> String {
    let room = service
        .mutate_room(
            &RevisionRequest {
                request_id: format!("room-{id}"),
                expected_revision: 0,
            },
            &MonitorChange::Create(RoomSettings {
                provider: "fixture".into(),
                room_key: id.into(),
                display_name: "主播".into(),
                source_ref: "fixture-room".into(),
                media_settings: json!({}),
                route_settings: json!([]),
            }),
        )
        .unwrap();
    service
        .claim_broadcast(&BroadcastClaim {
            room_id: room.room_id,
            identity: BroadcastIdentity::ConfirmedSession(id.into()),
            recording_task: request(TaskKind::Recording, id),
        })
        .unwrap()
        .task_id
}

fn scheduler_fixture(root: &Path) -> (Arc<FixedClock>, Arc<LiveclipInstance>) {
    let clock = Arc::new(FixedClock(AtomicI64::new(1_000)));
    let host = LiveclipHost::new(root.into(), root.into(), ResourceManifest::default(), {
        let clock = Arc::clone(&clock);
        move |_, _, _| Ok(ports(clock.clone()))
    });
    (clock, host.enter().unwrap())
}

#[test]
fn bounded_recovery_precedes_claim_and_unverified_recording_is_retained() {
    let root = temp();
    let (clock, entry) = scheduler_fixture(root.path());
    let service = entry.service();
    for index in 0..10 {
        service
            .submit(&request(TaskKind::Rules, &format!("rules-{index}")))
            .unwrap();
        assert!(
            service
                .claim_kinds("old", Duration::from_millis(1), &[TaskKind::Rules])
                .unwrap()
                .is_some()
        );
    }
    let old_recording = queue_recording(service, "old-recording");
    assert!(
        service
            .claim_kinds("old", Duration::from_millis(1), &[TaskKind::Recording])
            .unwrap()
            .is_some()
    );
    clock.0.store(1_002, Ordering::SeqCst);

    let scheduler = entry.scheduler();
    let round = scheduler.dispatch_round(&[TaskKind::Rules]).unwrap();
    let capture = round.capture.unwrap().unwrap();
    assert_eq!(capture.deferred.len(), 1);
    assert_eq!(capture.deferred[0].task_id, old_recording);
    assert_eq!(capture.deferred[0].code, ErrorCode::WriterUnverified);
    assert_eq!(
        service.task(&old_recording).unwrap().state,
        TaskState::Running
    );
    let other = round.other.unwrap();
    assert_eq!(other.recovered.len(), 8);
    assert!(other.next.is_some());
    let work = round.claims.into_iter().next().unwrap().unwrap();
    let claimed_id = &work.task.lease.identity.task_id;
    assert!(
        other
            .recovered
            .iter()
            .any(|task| &task.task_id == claimed_id)
    );

    let round = scheduler.dispatch_round(&[TaskKind::Rules]).unwrap();
    assert_eq!(round.other.unwrap().recovered.len(), 2);
    assert!(round.claims.is_empty());
}

#[test]
fn active_export_does_not_block_recording_and_source_slots_are_bounded() {
    let root = temp();
    let (_, entry) = scheduler_fixture(root.path());
    let scheduler = entry.scheduler();
    let service = entry.service();

    let export_id = service
        .submit(&request(TaskKind::Export, "export-fixture"))
        .unwrap()
        .task_id;
    let first = scheduler.dispatch_round(&[TaskKind::Export]).unwrap();
    let (_, export) = first.export.unwrap().run().unwrap();
    let export = export.unwrap();
    assert_eq!(export.task.lease.identity.task_id, export_id);

    let source = scheduler.try_reserve_source().unwrap();
    let monitor = service
        .submit(&request(TaskKind::Monitor, "monitor-fixture"))
        .unwrap()
        .task_id;
    let recording = queue_recording(service, "recording-fixture");
    let round = scheduler
        .dispatch_round(&[TaskKind::Recording, TaskKind::Monitor, TaskKind::Export])
        .unwrap();
    assert!(round.export.is_none());
    assert_eq!(round.claims.len(), 1);
    let recording_work = round.claims.into_iter().next().unwrap().unwrap();
    assert_eq!(recording_work.task.lease.identity.task_id, recording);
    assert_eq!(service.task(&export_id).unwrap().state, TaskState::Running);
    assert_eq!(service.task(&monitor).unwrap().state, TaskState::Queued);

    drop(source);
    let round = scheduler.dispatch_round(&[TaskKind::Monitor]).unwrap();
    let monitor_work = round.claims.into_iter().next().unwrap().unwrap();
    assert_eq!(monitor_work.task.lease.identity.task_id, monitor);
}

#[test]
fn injected_probe_is_shared_and_reads_headerless_loopback_with_the_host_room_identity() {
    use live_source::{HlsLiveProbe, HlsProbeIssue, HlsSource};
    use liveclip_service::{RoomIdentity, SourceQuery};
    use std::{
        io::{BufRead, BufReader, Write},
        net::{Ipv4Addr, TcpListener},
    };

    let root = temp();
    let bin = root.path().join("runtime/liveclip/bin");
    fs::create_dir_all(&bin).unwrap();
    let tool = b"pinned fixture; never executed";
    for name in ["ffmpeg.exe", "ffprobe.exe"] {
        fs::write(bin.join(name), tool).unwrap();
    }
    let clock = Arc::new(FixedClock(AtomicI64::new(10_000)));
    let fixture = Arc::new(HlsSource::loopback_fixture(clock.clone()).unwrap());
    let host = LiveclipHost::new(
        root.path().into(),
        root.path().into(),
        ResourceManifest {
            ffmpeg: Some(pin(tool)),
            ffprobe: Some(pin(tool)),
            ..ResourceManifest::default()
        },
        {
            let clock = clock.clone();
            move |_, _, _| Ok(ports(clock.clone()))
        },
    )
    .with_source_probe_for_test(fixture.clone())
    .enter()
    .unwrap();

    let probe = host.source_probe().unwrap();
    assert!(Arc::ptr_eq(&probe, &fixture));
    assert!(Arc::ptr_eq(&probe, &host.recording().unwrap().source));

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let query = SourceQuery {
        room: RoomIdentity {
            provider: "direct-hls".into(),
            room_key: "fixture".into(),
        },
        source_ref: format!("http://{}/live.m3u8", listener.local_addr().unwrap()),
        preferred_quality: None,
    };
    let outside_fixture = SourceQuery {
        source_ref: "http://127.0.0.2/live.m3u8".into(),
        ..query.clone()
    };
    assert!(probe.next_poll_at_ms(&outside_fixture).is_err());
    let public = HlsSource::new(clock).unwrap();
    assert_eq!(
        public.probe_live_hls(&query).unwrap_err().issue,
        HlsProbeIssue::AddressRejected,
    );

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut request = BufReader::new(&stream);
        let mut line = String::new();
        request.read_line(&mut line).unwrap();
        assert_eq!(line.split_whitespace().nth(1), Some("/live.m3u8"));
        loop {
            line.clear();
            if request.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                break;
            }
        }
        let body =
            "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:1\n#EXTINF:4,\nseg.ts\n";
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len(),
        )
        .unwrap();
    });
    assert!(matches!(
        probe.probe_live_hls(&query).unwrap(),
        HlsLiveProbe::WithoutStableId(_),
    ));
    server.join().unwrap();
}
