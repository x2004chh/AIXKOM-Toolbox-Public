mod support;

use liveclip_capture::{
    Capture, CaptureHistory, Disk, HlsReader, Limits, ManagedCaptureWriter, ReaderPlaylist, Wait,
};
use liveclip_service::*;
use media_process::{Managed, WriterIdentity, WriterScope};
use std::{
    collections::{BTreeMap, VecDeque},
    fs, io,
    path::Path,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};

const ROOM: &str = "authorized-fixture";
const SESSION: &str = "session-1";
const ENTRY: &str = "https://example.test/window/leaf.m3u8?private=demo";

#[derive(Default)]
struct Fixture(AtomicI64);
impl Clock for Fixture {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::Relaxed)
    }
}
impl Wait for Fixture {
    fn sleep(&self, duration: Duration) {
        self.0
            .fetch_add(duration.as_millis() as i64, Ordering::Relaxed);
    }
}
impl Disk for Fixture {
    fn available(&self, _: &Path) -> io::Result<u64> {
        Ok(u64::MAX)
    }
}
impl CaptureHistory for Fixture {
    fn media_states(&self, _: &str) -> TaskResult<BTreeMap<String, bool>> {
        Ok(BTreeMap::new())
    }
}
impl SourcePort for Fixture {
    fn capabilities(&self) -> SourceCapabilities {
        unreachable!("injected capture owns the read and refresh path")
    }
    fn observe(&self, _: &SourceQuery) -> TaskResult<SourceObservation> {
        unreachable!("injected capture uses the supplied observation")
    }
    fn refresh(&self, _: &SourceQuery, _: &BroadcastIdentity) -> TaskResult<ResolvedSource> {
        unreachable!("injected capture refreshes through the reader")
    }
}

enum Step {
    Playlist(&'static str, TaskResult<Option<ReaderPlaylist>>),
    Chunk(&'static str, TaskResult<Vec<u8>>),
    Refresh(TaskResult<Option<ResolvedSource>>),
}

struct Reader(Mutex<VecDeque<Step>>, bool);
impl HlsReader for Reader {
    fn confirmed_session_id(&self) -> Option<&str> {
        self.1.then_some(SESSION)
    }

    fn read_playlist(
        &self,
        source: &ResolvedSource,
        limit: usize,
    ) -> TaskResult<Option<ReaderPlaylist>> {
        assert_eq!(limit, 256 * 1024);
        let Some(Step::Playlist(handle, result)) = self.0.lock().unwrap().pop_front() else {
            panic!("unexpected playlist request");
        };
        assert_eq!(source.opaque_handle, handle);
        result
    }

    fn read_chunk(&self, source: &ResolvedSource, url: &str, limit: usize) -> TaskResult<Vec<u8>> {
        assert_eq!(limit, 32 * 1024 * 1024);
        assert_eq!(url, "https://example.test/window/chunk.ts?private=demo");
        let Some(Step::Chunk(handle, result)) = self.0.lock().unwrap().pop_front() else {
            panic!("unexpected chunk request");
        };
        assert_eq!(source.opaque_handle, handle);
        result
    }

    fn refresh(
        &self,
        query: &SourceQuery,
        broadcast: &BroadcastIdentity,
    ) -> TaskResult<Option<ResolvedSource>> {
        assert_eq!(query.room.room_key, ROOM);
        assert_eq!(
            *broadcast,
            if self.1 {
                BroadcastIdentity::ConfirmedSession(SESSION.into())
            } else {
                BroadcastIdentity::ProviderStable(SESSION.into())
            }
        );
        let Some(Step::Refresh(result)) = self.0.lock().unwrap().pop_front() else {
            panic!("unexpected refresh");
        };
        result
    }
}

#[derive(Default)]
struct Sink {
    origins: Mutex<Vec<ContainerOrigin>>,
    gaps: Mutex<Vec<GapObservation>>,
}
impl JobControl for Sink {
    fn heartbeat(&self) -> TaskResult<()> {
        Ok(())
    }
    fn checkpoint(&self, _: &Checkpoint) -> TaskResult<CheckpointDecision> {
        unreachable!()
    }
}
impl CaptureSink for Sink {
    fn validate_capture_writer(&self, writer: &dyn ScopedWriterGuard) -> TaskResult<()> {
        assert_eq!(
            writer.scope()?,
            &WriteScope::Broadcast {
                room_id: ROOM.into(),
                broadcast_id: SESSION.into()
            }
        );
        Ok(())
    }

    fn seal_segment_guarded(
        &self,
        segment: &ClosedSegment,
        origin: Option<ContainerOrigin>,
        writer: &dyn ScopedWriterGuard,
    ) -> TaskResult<SegmentReceipt> {
        self.validate_capture_writer(writer)?;
        self.seal_segment_with_origin(segment, origin.expect("fixture origin"))
    }

    fn stop_mode(&self) -> TaskResult<Option<StopMode>> {
        Ok(None)
    }
    fn mark_write(&self) -> TaskResult<()> {
        Ok(())
    }
    fn report_gap(&self, gap: &GapObservation) -> TaskResult<()> {
        self.gaps.lock().unwrap().push(gap.clone());
        Ok(())
    }
    fn seal_segment(&self, _: &ClosedSegment) -> TaskResult<SegmentReceipt> {
        panic!("legacy seal used")
    }
    fn seal_segment_classified(&self, _: &ClosedSegment) -> TaskResult<SegmentReceipt> {
        panic!("the media fixture has an exact origin")
    }
    fn seal_segment_with_origin(
        &self,
        segment: &ClosedSegment,
        origin: ContainerOrigin,
    ) -> TaskResult<SegmentReceipt> {
        assert_eq!(segment.media.first_pts, Some(origin.pts));
        self.origins.lock().unwrap().push(origin);
        Ok(SegmentReceipt {
            media_id: segment.media.media_id.clone(),
            downstream: Vec::new(),
        })
    }
}

fn source(handle: &str) -> ResolvedSource {
    ResolvedSource {
        opaque_handle: handle.into(),
        stable_broadcast_id: Some(SESSION.into()),
        actual_quality: None,
    }
}

fn read_error(code: ErrorCode, retry_at_ms: Option<i64>) -> TaskError {
    TaskError {
        code,
        retryable: false,
        retry_at_ms,
        message: ENTRY.into(),
    }
}

fn playlist(text: &str) -> ReaderPlaylist {
    ReaderPlaylist {
        effective_url: ENTRY.into(),
        bytes: text.as_bytes().to_vec(),
    }
}

fn run(root: &Path, steps: Vec<Step>, sink: &Sink) -> (TaskResult<CaptureTermination>, i64) {
    let fixture = Arc::new(Fixture::default());
    let capture = Capture {
        storage_root: root.to_owned(),
        tools: support::media_tools(),
        source: fixture.clone(),
        query: SourceQuery {
            room: RoomIdentity {
                provider: "direct-hls".into(),
                room_key: ROOM.into(),
            },
            source_ref: "host-owned-reference".into(),
            preferred_quality: None,
        },
        broadcast: BroadcastIdentity::ProviderStable(SESSION.into()),
        history: fixture.clone(),
        disk: fixture.clone(),
        clock: fixture.clone(),
        wait: fixture.clone(),
        limits: Limits::default(),
    };
    let reader = Arc::new(Reader(Mutex::new(steps.into()), false));
    let recorder = capture.with_reader(reader.clone());
    let request = CaptureRequest {
        recording_id: ROOM.into(),
        attempt: 1,
        next_segment: 0,
        config_version: 1,
        relative_dir: format!("recordings/{ROOM}"),
        route: Vec::new(),
    };
    fs::create_dir_all(root.join(&request.relative_dir)).unwrap();
    let result = recorder.run_structured(&request, source("initial"), sink);
    assert!(reader.0.lock().unwrap().is_empty());
    (result, fixture.now_ms())
}

fn generate(root: &Path, offset: &str, audio: bool) -> Vec<u8> {
    let path = root.join("synthetic.ts");
    let tools = support::media_tools();
    let mut command = Command::new(&tools.ffmpeg);
    command.args([
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=96x64:rate=10",
    ]);
    if audio {
        command.args([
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
        ]);
    }
    command
        .args([
            "-t",
            "1",
            "-vf",
            "select=not(eq(mod(n\\,3)\\,1))",
            "-fps_mode",
            "vfr",
            "-c:v",
            "mpeg2video",
            "-bf",
            "0",
            "-output_ts_offset",
            offset,
            "-mpegts_copyts",
            "1",
            "-muxdelay",
            "0",
            "-avoid_negative_ts",
            "disabled",
            "-f",
            "mpegts",
        ])
        .arg(&path);
    let output = Managed::spawn(&mut command)
        .unwrap()
        .finish(Duration::from_secs(20))
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let mut probe = Command::new(tools.ffprobe);
    probe
        .args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-select_streams",
            "v:0",
            "-show_entries",
            "packet=pts",
            "-of",
            "json",
        ])
        .arg(&path);
    let output = Managed::spawn(&mut probe)
        .unwrap()
        .finish(Duration::from_secs(20))
        .unwrap();
    assert!(output.status.success());
    let probe: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let pts: Vec<_> = probe["packets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|packet| packet["pts"].as_i64().unwrap())
        .collect();
    let steps: std::collections::BTreeSet<_> =
        pts.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert!(
        steps.len() > 1,
        "fixture must have variable frame intervals"
    );
    fs::read(path).unwrap()
}

const ENDLIST: &str =
    "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1.0,\nchunk.ts?private=demo\n#EXT-X-ENDLIST\n";

#[test]
fn injected_reader_seals_the_exact_origin_for_signed_vfr_and_video_only() {
    for (offset, audio, index, pts) in [
        ("-0.5", true, 1, -45902),
        ("2", true, 1, 179098),
        ("2", false, 0, 180000),
    ] {
        let root = tempfile::tempdir().unwrap();
        let ts = generate(root.path(), offset, audio);
        let sink = Sink::default();
        let (result, _) = run(
            root.path(),
            vec![
                Step::Playlist("initial", Ok(Some(playlist(ENDLIST)))),
                Step::Chunk("initial", Ok(ts)),
            ],
            &sink,
        );
        assert_eq!(result.unwrap(), CaptureTermination::SourceEnded);
        assert_eq!(
            *sink.origins.lock().unwrap(),
            vec![ContainerOrigin {
                stream_index: index,
                pts,
                numerator: 1,
                denominator: 90_000,
            }]
        );
    }
}

#[test]
fn injected_reader_refreshes_authorization_and_honors_rate_limit_until_confirmed_end() {
    let root = tempfile::tempdir().unwrap();
    let sink = Sink::default();
    let (result, now) = run(
        root.path(),
        vec![
            Step::Playlist(
                "initial",
                Err(read_error(ErrorCode::SourceAuthorizationRequired, None)),
            ),
            Step::Refresh(Ok(Some(source("renewed")))),
            Step::Playlist("renewed", Ok(Some(playlist(ENDLIST)))),
            Step::Chunk(
                "renewed",
                Err(read_error(ErrorCode::SourceRateLimited, Some(11_000))),
            ),
            Step::Refresh(Ok(None)),
        ],
        &sink,
    );
    assert_eq!(result.unwrap(), CaptureTermination::SourceEnded);
    assert_eq!(now, 11_000);
    assert!(sink.origins.lock().unwrap().is_empty());
    let gaps = sink.gaps.lock().unwrap();
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].reason, "source_interrupted");
    assert_eq!(gaps[0].end_ms, None);
}

#[test]
fn injected_reader_rejects_cross_origin_chunks_and_sanitizes_unsafe_reader_errors() {
    for step in [
        Step::Playlist(
            "initial",
            Ok(Some(playlist(
                "#EXTM3U\n#EXTINF:1,\nhttps://other.test/chunk.ts\n#EXT-X-ENDLIST\n",
            ))),
        ),
        Step::Playlist("initial", Err(read_error(ErrorCode::InvalidInput, None))),
    ] {
        let root = tempfile::tempdir().unwrap();
        let (result, _) = run(root.path(), vec![step], &Sink::default());
        let error = result.unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(!error.message.contains("private"));
    }
}

#[test]
fn confirmed_session_seals_written_segment_and_does_not_resume_after_unproven_refresh() {
    let root = tempfile::Builder::new()
        .prefix("手工 会话 ")
        .tempdir()
        .unwrap();
    let bytes = generate(root.path(), "2", false);
    let fixture = Arc::new(Fixture::default());
    let capture = Capture {
        storage_root: root.path().into(),
        tools: support::media_tools(),
        source: fixture.clone(),
        query: SourceQuery {
            room: RoomIdentity {
                provider: "direct-hls".into(),
                room_key: ROOM.into(),
            },
            source_ref: "host-owned-reference".into(),
            preferred_quality: None,
        },
        broadcast: BroadcastIdentity::ConfirmedSession(SESSION.into()),
        history: fixture.clone(),
        disk: fixture.clone(),
        clock: fixture.clone(),
        wait: fixture,
        limits: Limits::default(),
    };
    let reader = Arc::new(Reader(
        Mutex::new(VecDeque::from([
            Step::Playlist(
                "initial",
                Ok(Some(playlist(ENDLIST.trim_end_matches("#EXT-X-ENDLIST\n")))),
            ),
            Step::Chunk("initial", Ok(bytes)),
            Step::Playlist(
                "initial",
                Err(TaskError {
                    retryable: true,
                    ..read_error(ErrorCode::SourceUnavailable, None)
                }),
            ),
            Step::Refresh(Err(read_error(ErrorCode::InsufficientEvidence, None))),
        ])),
        true,
    ));
    let recorder = capture.with_reader(reader.clone());
    let request = CaptureRequest {
        recording_id: ROOM.into(),
        attempt: 1,
        next_segment: 0,
        config_version: 1,
        relative_dir: format!("recordings/{ROOM}"),
        route: Vec::new(),
    };
    fs::create_dir_all(root.path().join(&request.relative_dir)).unwrap();
    let owned = root.path().join("writer");
    fs::create_dir(&owned).unwrap();
    let scope = WriterScope::initialize(&owned, [0x23; 16]).unwrap();
    let mut guard = scope.try_acquire().unwrap().unwrap();
    let owner = TaskFence {
        task_id: "manual".into(),
        owner_id: "owner".into(),
        generation: 1,
        fence: "fence".into(),
    };
    let session = guard
        .begin_writer_session(
            WriterIdentity {
                task_id: owner.task_id.clone(),
                owner_id: owner.owner_id.clone(),
                generation: 1,
                fence: owner.fence.clone(),
            },
            None,
        )
        .unwrap();
    let mut writer = ManagedCaptureWriter::new(
        session,
        WriteScope::Broadcast {
            room_id: ROOM.into(),
            broadcast_id: SESSION.into(),
        },
        owner,
    )
    .unwrap();
    let sink = Sink::default();
    let manual_source = || ResolvedSource {
        stable_broadcast_id: None,
        ..source("initial")
    };
    assert_eq!(
        recorder
            .run_structured_with_writer(&request, manual_source(), &sink, &mut writer)
            .unwrap_err()
            .code,
        ErrorCode::InsufficientEvidence
    );
    let terminal = recorder
        .run_confirmed_session_with_writer(&request, manual_source(), &sink, &mut writer)
        .unwrap();
    assert_eq!(
        terminal,
        CaptureTermination::Interrupted { retry_at_ms: None }
    );
    assert!(reader.0.lock().unwrap().is_empty());
    assert_eq!(sink.origins.lock().unwrap().len(), 1);
    let gaps = sink.gaps.lock().unwrap();
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].end_ms, None);
    let receipt = writer.receipt().unwrap();
    assert_eq!(receipt.commands_started, 2);
    assert_eq!(receipt.commands_exited_with_eof, 2);
}
