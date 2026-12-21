use super::{
    WallClock,
    ownership::{CaptureOwnership, WorkspaceWriters, acquire, writer_identity},
    recording::{RecordingInput, RecordingRuntime, VolumeProbe},
    scheduler::Scheduler,
    tests::DeniedPorts,
};
use liveclip_capture::{Capture, CaptureRecovery, CaptureWriterSession, Limits, Tools, Wait};
use liveclip_service::{
    BroadcastClaim, BroadcastIdentity, BroadcastQueue, CaptureExit, CaptureTermination, Clock,
    LiveclipManagement, LiveclipService, LiveclipStore, MonitorChange, PreviousOwnerStatus,
    RecordingState, ResolvedSource, RevisionRequest, RoomSettings, SourceQuery, StopMode,
    TaskFence, TaskKind, TaskSubmission, WriteScope, WriterOwnershipPort,
};
use media_process::Managed;
use serde_json::json;
use std::{
    fs,
    io::{self, BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    process::Command,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

#[test]
fn no_recording_takeover_from_pending_or_a_torn_receipt() {
    let root = super::tests::temp();
    let scope = WriteScope::Broadcast {
        room_id: "room".into(),
        broadcast_id: "show".into(),
    };
    let old = TaskFence {
        task_id: "task".into(),
        owner_id: "old".into(),
        generation: 1,
        fence: "fence".into(),
    };
    {
        let scopes = WorkspaceWriters::open(root.path()).unwrap();
        let _host = scopes.lock(&scope).unwrap();
        let native = scopes.scope(&scope, true).unwrap();
        let mut lock = acquire(&native).unwrap();
        drop(
            lock.begin_writer_session(writer_identity(&old), None)
                .unwrap(),
        );
    }
    let scopes = Arc::new(WorkspaceWriters::open(root.path()).unwrap());
    let ownership = CaptureOwnership {
        recordings: Ok(scopes.clone()),
        destinations: Arc::new(DeniedPorts),
    };
    let guard = ownership.acquire(&scope).unwrap();
    assert_eq!(
        guard.previous_owner_status(&old).unwrap(),
        PreviousOwnerStatus::Unverified
    );
    drop(guard);
    let dir = fs::read_dir(root.path())
        .unwrap()
        .filter_map(Result::ok)
        .find(|item| item.file_type().unwrap().is_dir())
        .unwrap();
    let journal = dir.path().join(".writer-ownership.json");
    fs::write(&journal, b"{\"interrupted\":").unwrap();
    let guard = ownership.acquire(&scope).unwrap();
    assert_eq!(
        guard.previous_owner_status(&old).unwrap(),
        PreviousOwnerStatus::Unverified
    );
    assert_eq!(fs::read(journal).unwrap(), b"{\"interrupted\":");
}

#[test]
fn guarded_loopback_recording_preserves_all_three_stop_modes_and_reopens_history() {
    let fixture = super::tests::temp();
    let tools = fixture_tools();
    let bytes = make_media(&tools, fixture.path());
    for (mode, state, exit, dispatched) in [
        (
            StopMode::Pause,
            RecordingState::Paused,
            CaptureExit::Paused,
            false,
        ),
        (
            StopMode::SaveOnly,
            RecordingState::Stopped,
            CaptureExit::Stopped,
            false,
        ),
        (
            StopMode::SaveAndDispatch,
            RecordingState::Stopped,
            CaptureExit::Stopped,
            true,
        ),
    ] {
        let root = super::tests::temp();
        let store = LiveclipStore::open(root.path()).unwrap();
        let clock: Arc<dyn Clock> = Arc::new(WallClock);
        let private = store.storage_directory().join("ownership");
        fs::create_dir(&private).unwrap();
        let scopes = Arc::new(WorkspaceWriters::open(&private).unwrap());
        let ownership = Arc::new(CaptureOwnership {
            recordings: Ok(scopes.clone()),
            destinations: Arc::new(DeniedPorts),
        });
        let service = Arc::new(LiveclipService::new(
            store.clone(),
            clock.clone(),
            Arc::new(super::tests::NoWake),
            ownership.clone(),
        ));
        let runtime = RecordingRuntime::new(
            store.clone(),
            service.clone(),
            clock.clone(),
            scopes,
            tools.clone(),
        )
        .unwrap();
        let scheduler = Scheduler::new(
            service.clone(),
            Some(Arc::new(CaptureRecovery {
                storage_root: store.storage_directory().into(),
                tools: tools.clone(),
            })),
        );
        let room = service.mutate_room(
            &RevisionRequest { request_id: "new-room".into(), expected_revision: 0 },
            &MonitorChange::Create(RoomSettings {
                provider: "fixture".into(), room_key: "room".into(), display_name: "主播".into(),
                source_ref: "authorization-fixture".into(), media_settings: json!({}),
                route_settings: json!([{"lane":"product","rule_version_id":null,"parameters":{}}]),
            }),
        ).unwrap();
        let queued = service
            .claim_broadcast(&BroadcastClaim {
                room_id: room.room_id.clone(),
                identity: BroadcastIdentity::ConfirmedSession("show".into()),
                recording_task: TaskSubmission {
                    request_id: "record-fixture".into(),
                    kind: TaskKind::Recording,
                    input: serde_json::to_value(RecordingInput::from_room(&room)).unwrap(),
                    input_version: 1,
                    max_attempts: 3,
                },
            })
            .unwrap();
        let work = scheduler
            .dispatch_round(&[TaskKind::Recording])
            .unwrap()
            .claims
            .pop()
            .unwrap()
            .unwrap();
        let original = work.task.lease.identity.clone();
        let segment = bytes.clone();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/index.m3u8", listener.local_addr().unwrap());
        let server = thread::spawn(move || serve(listener, &segment));
        let terminal = runtime.run_claimed(work, |_, recorded, fence, writer| {
            let capture = Capture {
                storage_root: store.storage_directory().to_owned(),
                tools: tools.clone(),
                source: runtime.source.clone(),
                query: SourceQuery {
                    room: liveclip_service::RoomIdentity {
                        provider: "fixture".into(),
                        room_key: "room".into(),
                    },
                    source_ref: url.clone(),
                    preferred_quality: None,
                },
                broadcast: BroadcastIdentity::ProviderStable("show".into()),
                history: service.clone(),
                disk: Arc::new(VolumeProbe),
                clock: clock.clone(),
                wait: Arc::new(StopOnWait {
                    service: service.clone(),
                    recording: recorded.recording_id,
                    mode,
                }),
                limits: Limits {
                    rotation_bytes: 1,
                    reserve_bytes: 0,
                    ..Limits::default()
                },
            };
            service.with_guarded_capture_sink(
                fence,
                super::scheduler::CAPTURE_LEASE,
                &VolumeProbe,
                |request, sink| {
                    capture.run_structured_with_writer(
                        request,
                        ResolvedSource {
                            opaque_handle: url,
                            stable_broadcast_id: Some("show".into()),
                            actual_quality: None,
                        },
                        sink,
                        writer,
                    )
                },
            )
        });
        server.join().unwrap();
        assert_eq!(terminal.unwrap(), CaptureTermination::Exited(exit));
        let media = service.media(10, None).unwrap();
        assert_eq!(media.len(), 1);
        assert!(media[0].sealed);
        let reloaded = LiveclipStore::open(root.path()).unwrap();
        let snapshot = reloaded.snapshot().unwrap();
        assert_eq!(snapshot.recordings[0].state, state);
        assert_eq!(
            snapshot
                .active_tasks
                .iter()
                .any(|task| task.kind == TaskKind::Transcribe),
            dispatched
        );
        let scope = WriteScope::Broadcast {
            room_id: room.room_id,
            broadcast_id: "show".into(),
        };
        assert_eq!(
            ownership
                .acquire(&scope)
                .unwrap()
                .previous_owner_status(&original)
                .unwrap(),
            PreviousOwnerStatus::Reclaimed
        );
        let expected = if mode == StopMode::Pause {
            liveclip_service::TaskState::Paused
        } else {
            liveclip_service::TaskState::Succeeded
        };
        assert_eq!(reloaded.task(&queued.task_id).unwrap().state, expected);
        if mode == StopMode::Pause {
            let paused = reloaded.task(&queued.task_id).unwrap();
            service
                .retry_task(
                    &RevisionRequest {
                        request_id: "resume-fixture".into(),
                        expected_revision: paused.revision,
                    },
                    &queued.task_id,
                )
                .unwrap();
            let resumed = scheduler
                .dispatch_round(&[TaskKind::Recording])
                .unwrap()
                .claims
                .pop()
                .unwrap()
                .unwrap();
            let next = resumed.task.lease.identity.clone();
            assert!(next.generation > original.generation);
            runtime
                .run_claimed(resumed, |_, _, _, writer| {
                    writer.begin()?;
                    writer.complete()?;
                    Ok(CaptureTermination::Exited(CaptureExit::Stopped))
                })
                .unwrap();
            let guard = ownership.acquire(&scope).unwrap();
            assert_eq!(
                guard.previous_owner_status(&next).unwrap(),
                PreviousOwnerStatus::Reclaimed
            );
            assert_eq!(
                guard.previous_owner_status(&original).unwrap(),
                PreviousOwnerStatus::Unverified
            );
            assert_eq!(
                service.media(10, None).unwrap()[0].media_id,
                media[0].media_id
            );
        }
    }
}

struct StopOnWait {
    service: Arc<LiveclipService>,
    recording: String,
    mode: StopMode,
}
impl Wait for StopOnWait {
    fn sleep(&self, _: Duration) {
        let view = self
            .service
            .capture_status(&self.recording)
            .unwrap()
            .recording;
        assert_eq!(view.next_segment, 1);
        self.service
            .stop_recording_checked(
                &RevisionRequest {
                    request_id: "stop-fixture".into(),
                    expected_revision: view.revision,
                },
                &self.recording,
                self.mode,
            )
            .unwrap();
    }
}

/// L11c-2b3：经 `phase_h_tests::media_tools_dir`（只取环境变量、红线拒绝在先）。
fn fixture_tools() -> Tools {
    let folder = super::phase_h_tests::media_tools_dir();
    Tools {
        ffmpeg: folder.join("ffmpeg.exe"),
        ffprobe: folder.join("ffprobe.exe"),
    }
}

fn make_media(tools: &Tools, fixture: &Path) -> Vec<u8> {
    let path = fixture.join("测试 片段.ts");
    let output = Managed::spawn(
        Command::new(&tools.ffmpeg)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=64x64:r=25",
                "-t",
                "1",
                "-c:v",
                "mpeg2video",
                "-f",
                "mpegts",
            ])
            .arg(&path),
    )
    .unwrap()
    .finish(Duration::from_secs(15))
    .unwrap();
    assert!(output.status.success(), "{output:?}");
    fs::read(path).unwrap()
}

fn serve(listener: TcpListener, segment: &[u8]) {
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(12);
    for _ in 0..2 {
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("loopback fixture did not receive a request: {error}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        reply(&mut stream, segment);
    }
}

fn reply(stream: &mut TcpStream, segment: &[u8]) {
    let mut reader = BufReader::new(&mut *stream);
    let mut request = String::new();
    reader.read_line(&mut request).unwrap();
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
            break;
        }
    }
    let body: &[u8] = if request.starts_with("GET /index.m3u8 ") {
        b"#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1.0,\n/seg.ts\n"
    } else {
        assert!(request.starts_with("GET /seg.ts "));
        segment
    };
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\nX-Live-Broadcast-Id: show\r\n\r\n", body.len()).unwrap();
    stream.write_all(body).unwrap();
}
