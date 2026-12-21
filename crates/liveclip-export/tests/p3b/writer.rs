use super::*;
use liveclip_export::{ExportMediaExecutor, ManagedExportExecutor};
use media_process::{WriterIdentity, WriterScope, WriterSessionReceipt, WriterSessionStatus};
use std::io::BufRead;
use std::process::{Child, Stdio};
use std::thread;
use std::time::Instant;

fn local_fixture(tools: &Tools) -> Fixture {
    local_fixture_with_projection(tools, false)
}

fn local_fixture_with_projection(tools: &Tools, projected: bool) -> Fixture {
    let sources = tempfile::Builder::new()
        .prefix("导出 媒体 ")
        .tempdir()
        .unwrap();
    let generated = [
        generate_local(tools, sources.path().join("主媒体 有音轨.mov"), true),
        generate_local(tools, sources.path().join("附加媒体 无音轨.mov"), false),
    ];
    let store_root = tempfile::Builder::new()
        .prefix("导出 数据库 ")
        .tempdir()
        .unwrap();
    let host_root = tempfile::Builder::new()
        .prefix("导出 工作区 ")
        .tempdir()
        .unwrap();
    let host = Arc::new(Host {
        root: host_root.path().to_path_buf(),
        capacity: ENOUGH,
        log: Arc::default(),
    });
    let clock = Arc::new(TestClock(AtomicI64::new(1000)));
    let store = LiveclipStore::open(store_root.path()).unwrap();
    let service = LiveclipService::new(
        LiveclipStore::open(store_root.path()).unwrap(),
        clock.clone(),
        Arc::new(NoWake),
        Arc::new(Ownership(Arc::new(AtomicBool::new(false)))),
    );
    let room = monitor(&service);
    let broadcast = service
        .claim_broadcast(&BroadcastClaim {
            room_id: room.room_id.clone(),
            identity: BroadcastIdentity::ProviderStable("broadcast".into()),
            recording_task: TaskSubmission {
                request_id: "recording".into(),
                kind: TaskKind::Recording,
                input_version: 1,
                input: json!({"value":"recording"}),
                max_attempts: 3,
            },
        })
        .unwrap();
    let recorder = service
        .claim("recorder", LEASE)
        .unwrap()
        .unwrap()
        .lease
        .identity;
    let work = store.recording_work(&recorder, clock.now_ms()).unwrap();
    let files: Vec<ClosedSegment> = generated
        .iter()
        .enumerate()
        .map(|(segment, source)| sealed_file(&store, &work, segment as u64, source))
        .collect();
    for (index, file) in files.iter().enumerate() {
        if projected {
            if index == 1 {
                let gap = store
                    .begin_capture_gap_bound(
                        &recorder,
                        "between-pieces",
                        &StoredGap {
                            observed_at_ms: 1000,
                            end_ms: None,
                            time_basis: "utc_unix".into(),
                            reason: "playlist_discontinuity".into(),
                        },
                        Some(CaptureGapBoundary {
                            first_segment_after: 1,
                            next_source_sequence: Some(1),
                            discontinuity: true,
                        }),
                        clock.now_ms(),
                    )
                    .unwrap();
                store
                    .end_capture_gap(&recorder, &gap, 1000, clock.now_ms())
                    .unwrap();
            }
            service
                .seal_segment_with_projection(
                    &recorder,
                    file,
                    origin(),
                    CapturePieceSource {
                        attempt: work.view.attempt,
                        first_sequence: (index * 2) as u64,
                        last_sequence: (index * 2) as u64,
                        last_pts: local_video_pts(tools, &generated[index].path)
                            .into_iter()
                            .max()
                            .unwrap()
                            * 90
                            / 1000,
                    },
                )
                .unwrap();
        } else {
            service
                .seal_segment_with_origin(&recorder, file, origin())
                .unwrap();
        }
    }
    service.finish(&recorder, &TaskFinish::Succeeded).unwrap();
    let media: [String; 2] = std::array::from_fn(|index| files[index].media.media_id.clone());
    let project = service
        .create_project(&rev("project", 0), "review", &media)
        .unwrap();
    let pinned = Arc::new(Pinned {
        project_id: project.project_id.clone(),
        originals: files
            .iter()
            .map(|file| {
                (
                    file.media.media_id.clone(),
                    store
                        .storage_directory()
                        .join(&file.destination_relative_path),
                )
            })
            .collect(),
        held: Mutex::default(),
    });
    let service = service
        .with_media_references(pinned.clone())
        .with_export_directories(host.clone());
    let primary = service
        .import_srt_with_offset(
            &rev("primary", 0),
            &media[0],
            PRIMARY_SRT,
            PRIMARY_OFFSET_MS,
        )
        .unwrap();
    let alternate = service
        .import_srt_with_offset(&rev("alternate", 0), &media[1], ALTERNATE_SRT, 0)
        .unwrap();
    let rules = service
        .write_rule_version(
            &rev("rules", 0),
            &RulePackChange::Create {
                display_name: "Rules".into(),
                rules: json!({}),
            },
        )
        .unwrap();
    let plan = ReviewPlan {
        version: 1,
        settings: json!({"aspect":"original","subtitles":"srt"}),
        segments: PLAN
            .iter()
            .map(|&(medium, start_ms, end_ms)| PlanSegment {
                media_id: files[medium].media.media_id.clone(),
                media_sha256: files[medium].media.sha256.clone(),
                source: TimeSpan { start_ms, end_ms },
            })
            .collect(),
    };
    let draft = service
        .create_draft(&ReviewDraft {
            task_id: broadcast.task_id.clone(),
            project_id: project.project_id.clone(),
            media_id: primary.media_id.clone(),
            transcript_id: primary.transcript_id.clone(),
            rule_version_id: rules.rule_version_id,
            plan,
            operator_id: "operator".into(),
            evidence_segment_ids: Vec::new(),
        })
        .unwrap();
    service
        .revise(&ReviewUpdate {
            task_id: broadcast.task_id,
            review_id: draft.review_id.clone(),
            expected_revision: 1,
            operator_id: "operator".into(),
            change: ReviewChange::Approve,
            evidence_segment_ids: Vec::new(),
            reason: String::new(),
        })
        .unwrap();
    service
        .submit_export(
            &rev("export", 2),
            &ExportSubmission {
                review_id: draft.review_id,
                review_revision: 2,
                destination_key: DESTINATION.into(),
            },
        )
        .unwrap();
    let export = service
        .claim("exporter", LEASE)
        .unwrap()
        .unwrap()
        .lease
        .identity;
    Fixture {
        store_root,
        sources,
        _host_root: host_root,
        service,
        host,
        pinned,
        export,
        project_id: project.project_id,
        media,
        originals: generated.map(|source| source.path),
        primary,
        alternate,
    }
}

fn generate_local(tools: &Tools, path: PathBuf, has_audio: bool) -> Generated {
    let mut args = strings(&[
        "-v",
        "error",
        "-n",
        "-f",
        "lavfi",
        "-i",
        "nullsrc=s=128x72:r=25:d=3",
    ]);
    if has_audio {
        args.extend(strings(&["-f", "lavfi", "-i", "aevalsrc=0.8*sin(2*PI*1000*t)*(between(t\\,0.60\\,0.61)+between(t\\,1.20\\,1.21)+between(t\\,2.08\\,2.09)):s=48000:d=3"]));
    }
    args.extend(strings(&["-vf", "geq=lum='if(eq(N,15)+eq(N,30)+eq(N,52),235,20+2*N)':cb=128:cr=128,select='not(eq(mod(n,9),2))'",
        "-c:v", "libx264", "-crf", "10", "-pix_fmt", "yuv420p", "-bf", "2", "-g", "100",
        "-fps_mode", "passthrough", "-video_track_timescale", "90000",
        "-output_ts_offset", "2", "-c:a", "pcm_s16le", "-f", "mov"]));
    args.push(path.as_os_str().into());
    execute(&tools.ffmpeg, args);
    let metadata: Value = serde_json::from_slice(
        &execute(
            &tools.ffprobe,
            [
                OsString::from("-v"),
                "error".into(),
                "-show_format".into(),
                "-show_streams".into(),
                "-of".into(),
                "json".into(),
                path.as_os_str().into(),
            ],
        )
        .stdout,
    )
    .unwrap();
    assert_eq!(metadata["format"]["start_time"], "2.000000");
    assert_eq!(numeric(&metadata["streams"][0]["start_pts"]), 180_000);
    Generated {
        sha256: hash(&path),
        file_bytes: fs::metadata(&path).unwrap().len(),
        streams: metadata["streams"].clone(),
        path,
    }
}

fn local_video_pts(tools: &Tools, path: &Path) -> Vec<i64> {
    let output = execute(
        &tools.ffprobe,
        [
            std::ffi::OsStr::new("-v"),
            std::ffi::OsStr::new("error"),
            std::ffi::OsStr::new("-select_streams"),
            std::ffi::OsStr::new("v:0"),
            std::ffi::OsStr::new("-show_frames"),
            std::ffi::OsStr::new("-show_entries"),
            std::ffi::OsStr::new("frame=best_effort_timestamp_time"),
            std::ffi::OsStr::new("-of"),
            std::ffi::OsStr::new("json"),
            path.as_os_str(),
        ],
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    report["frames"]
        .as_array()
        .unwrap()
        .iter()
        .map(|frame| {
            (frame["best_effort_timestamp_time"]
                .as_str()
                .unwrap()
                .parse::<f64>()
                .unwrap()
                * 1_000_000.0)
                .round() as i64
        })
        .collect()
}

#[test]
fn projected_interpiece_gap_exports_exact_pts_and_srt() {
    let tools = fixture_tools();
    let f = local_fixture_with_projection(&tools, true);
    let media = MediaExport::new(tools.clone()).unwrap();
    let outcome = f
        .service
        .run_export_with_writer(&f.export, &f.project_id, &media, LEASE, |attempt| {
            for medium in &attempt.input.media {
                assert_eq!(medium.continuity.recording_gaps.as_ref().unwrap().len(), 1);
                assert!(medium.continuity.continuous_ranges.is_some());
            }
            let stage = media.stage_with_context(attempt.input, attempt.staging, &attempt.context);
            if let ExportStageOutcome::Failed { error, .. } = &stage {
                panic!("projected export: {error:?}");
            }
            Ok(HeldExportStage::new(stage, ()))
        })
        .unwrap();
    assert!(matches!(outcome, ExportRunOutcome::Published(_)));
    let destination = f.host.root.join(DESTINATION);
    let mut expected = Vec::new();
    let mut offset_us = 0;
    for (index, start, end) in PLAN {
        let start_us = start as i64 * 1000;
        let end_us = end as i64 * 1000;
        expected.extend(
            local_video_pts(&tools, &f.originals[index])
                .into_iter()
                .map(|pts| pts - 2_000_000)
                .filter(|pts| (start_us..end_us).contains(pts))
                .enumerate()
                .map(|(frame, pts)| {
                    if frame == 0 {
                        offset_us
                    } else {
                        pts - start_us + offset_us
                    }
                }),
        );
        offset_us += end_us - start_us;
    }
    assert_eq!(
        local_video_pts(&tools, &destination.join("clip.mp4")),
        expected
    );
    assert_eq!(
        fs::read_to_string(destination.join("clip.srt")).unwrap(),
        EXPECTED_SRT
    );
}

const NONCE: [u8; 16] = [37; 16];
const CHILD_MODE: &str = "AIXKOM_TEST_P3B_CHILD_MODE";
const CHILD_ROOT: &str = "AIXKOM_TEST_P3B_CHILD_ROOT";

/// L11c-2b3：沿用 `AIXKOM_L3_PHASE2_MEDIA_TOOLS`（目录），未设置时 panic；红线拒绝用
/// `frozen_e2e` 的同一份清单。原来不做哈希，这里也不补（每个子进程都会重算约 200 MB），
/// 指纹由 check-guarded 预检核对。
fn fixture_tools() -> Tools {
    const KEY: &str = "AIXKOM_L3_PHASE2_MEDIA_TOOLS";
    let path = super::env_path(KEY, "获批工具目录（含 ffmpeg.exe、ffprobe.exe）");
    super::canonical(KEY, &path);
    Tools {
        ffmpeg: path.join("ffmpeg.exe"),
        ffprobe: path.join("ffprobe.exe"),
    }
}

fn new_scope(root: &Path) -> WriterScope {
    let path = root.join("持久写入域");
    fs::create_dir(&path).unwrap();
    WriterScope::initialize(&path, NONCE).unwrap()
}

fn identity(generation: u64) -> TaskFence {
    TaskFence {
        task_id: "test-export".into(),
        owner_id: format!("test-owner-{generation}"),
        generation,
        fence: format!("test-fence-{generation}"),
    }
}

fn receipt(scope: &WriterScope, fence: &TaskFence) -> WriterSessionReceipt {
    let guard = scope.try_acquire().unwrap().unwrap();
    let prior = WriterIdentity {
        task_id: fence.task_id.clone(),
        owner_id: fence.owner_id.clone(),
        generation: fence.generation,
        fence: fence.fence.clone(),
    };
    let WriterSessionStatus::Reclaimed(receipt) = guard.previous_session_status(&prior) else {
        panic!("missing exact writer receipt");
    };
    assert!(receipt.job_empty);
    assert_eq!(receipt.commands_started, receipt.commands_exited_with_eof);
    receipt
}

struct CountCommands {
    executor: ManagedExportExecutor,
    phases: Mutex<Vec<String>>,
}

impl ExportMediaExecutor for CountCommands {
    fn run_checked(
        &self,
        command: &mut Command,
        phase: &str,
        timeout: Duration,
        check: &mut dyn FnMut() -> io::Result<()>,
    ) -> TaskResult<Output> {
        self.phases.lock().unwrap().push(phase.to_owned());
        self.executor.run_checked(command, phase, timeout, check)
    }

    fn interactive_stdin(&self) -> TaskResult<()> {
        self.executor.interactive_stdin()
    }
}

#[test]
fn synthetic_export_uses_one_writer_and_preserves_default_results() {
    let tools = fixture_tools();
    let default = local_fixture(&tools);
    let controlled = local_fixture(&tools);
    let media = MediaExport::new(tools.clone()).unwrap();
    let baseline = default
        .service
        .run_export_with_writer(
            &default.export,
            &default.project_id,
            &media,
            LEASE,
            |attempt| {
                let outcome =
                    media.stage_with_context(attempt.input, attempt.staging, &attempt.context);
                if let ExportStageOutcome::Failed { error, .. } = &outcome {
                    panic!("default renderer: {error:?}");
                }
                Ok(HeldExportStage::new(outcome, ()))
            },
        )
        .unwrap();
    let scope = new_scope(&controlled.host.root);
    let result = controlled
        .service
        .run_export_with_writer(
            &controlled.export,
            &controlled.project_id,
            &media,
            LEASE,
            |attempt| {
                let executor = Arc::new(CountCommands {
                    executor: ManagedExportExecutor::begin(
                        &scope,
                        attempt.owner,
                        attempt.previous,
                        Instant::now() + LEASE,
                    )?,
                    phases: Mutex::default(),
                });
                let staged = MediaExport::new(tools)?
                    .with_executor(executor.clone())
                    .stage_with_context(attempt.input, attempt.staging, &attempt.context);
                let (finished, guard) = executor.executor.finish()?;
                assert!(scope.try_acquire().unwrap().is_none());
                let phases = executor.phases.lock().unwrap();
                assert!(phases.len() >= 10, "{phases:?}");
                assert_eq!(finished.commands_started as usize, phases.len());
                assert_eq!(finished.commands_started, finished.commands_exited_with_eof);
                Ok(HeldExportStage::new(staged, guard))
            },
        )
        .unwrap();
    assert!(matches!(baseline, ExportRunOutcome::Published(_)));
    assert!(matches!(result, ExportRunOutcome::Published(_)));
    for artifact in ["clip.mp4", "clip.srt"] {
        let path = |fixture: &Fixture| fixture.host.root.join(DESTINATION).join(artifact);
        assert_eq!(
            hash(&path(&default)),
            hash(&path(&controlled)),
            "{artifact}"
        );
    }
    assert!(receipt(&scope, &controlled.export).commands_started >= 10);

    let via_adapter = local_fixture(&fixture_tools());
    let adapter_scope = new_scope(&via_adapter.host.root);
    let result = via_adapter
        .service
        .run_export_with_writer(
            &via_adapter.export,
            &via_adapter.project_id,
            &media,
            LEASE,
            |attempt| media.stage_with_writer(&adapter_scope, attempt, Instant::now() + LEASE),
        )
        .unwrap();
    assert!(matches!(result, ExportRunOutcome::Published(_)));
    assert_eq!(
        receipt(&adapter_scope, &via_adapter.export).commands_started,
        receipt(&scope, &controlled.export).commands_started
    );
}

struct RecordingAtFirstSegment<'a> {
    service: &'a LiveclipService,
    control: &'a dyn JobControl,
    submitted: AtomicBool,
}

impl JobControl for RecordingAtFirstSegment<'_> {
    fn heartbeat(&self) -> TaskResult<()> {
        self.control.heartbeat()
    }

    fn checkpoint(&self, checkpoint: &Checkpoint) -> TaskResult<CheckpointDecision> {
        if checkpoint.position["next_segment"] == 1 && !self.submitted.swap(true, Ordering::SeqCst)
        {
            submit_competing_recording(self.service)?;
        }
        self.control.checkpoint(checkpoint)
    }
}

#[test]
fn synthetic_render_retains_the_same_checkpoint_with_both_executors() {
    let tools = fixture_tools();
    let media = MediaExport::new(tools.clone()).unwrap();
    for controlled in [false, true] {
        let f = local_fixture(&tools);
        let scope = new_scope(&f.host.root);
        let result = f
            .service
            .run_export_with_writer(&f.export, &f.project_id, &media, LEASE, |attempt| {
                let control = RecordingAtFirstSegment {
                    service: &f.service,
                    control: attempt.context.control,
                    submitted: AtomicBool::new(false),
                };
                let context = ExportStageContext {
                    control: &control,
                    ..attempt.context
                };
                if controlled {
                    media.stage_with_writer(
                        &scope,
                        ExportWriterAttempt { context, ..attempt },
                        Instant::now() + LEASE,
                    )
                } else {
                    let outcome =
                        media.stage_with_context(attempt.input, attempt.staging, &context);
                    if let ExportStageOutcome::Failed { error, .. } = &outcome {
                        panic!("default renderer: {error:?}");
                    }
                    Ok(HeldExportStage::new(outcome, ()))
                }
            })
            .unwrap();
        assert_eq!(
            result,
            ExportRunOutcome::Suspended(CheckpointDecision::Yield)
        );
        assert_eq!(f.task().checkpoint.unwrap().position["next_segment"], 1);
        assert_eq!(f.host.log.retained.load(Ordering::SeqCst), 1);
        if controlled {
            assert!(receipt(&scope, &f.export).commands_started >= 5);
        }
    }
}

fn child_command(root: &Path, mode: &str) -> Command {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "p3b_writer::writer_child_fixture", "--nocapture"])
        .env(CHILD_MODE, mode)
        .env(CHILD_ROOT, root);
    cmd
}

fn wait_for(root: &Path, marker: &str) {
    let until = Instant::now() + Duration::from_secs(15);
    while !root.join(marker).is_file() {
        assert!(Instant::now() < until, "missing fixture marker {marker}");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn writer_child_fixture() {
    let Ok(mode) = std::env::var(CHILD_MODE) else {
        return;
    };
    let root = PathBuf::from(std::env::var_os(CHILD_ROOT).unwrap());
    match mode.as_str() {
        "hard-kill-host" => {
            let scope = WriterScope::open(&root.join("持久写入域"), NONCE).unwrap();
            let executor =
                ManagedExportExecutor::begin(&scope, &identity(1), None, Instant::now() + LEASE)
                    .unwrap();
            let _ = executor.run_checked(
                &mut child_command(&root, "wait-after-q"),
                "test child",
                LEASE,
                &mut || Ok(()),
            );
            panic!("fixture host should have been killed");
        }
        "wait-after-q" => {
            fs::write(root.join("ready"), b"ready").unwrap();
            let mut input = String::new();
            std::io::stdin().lock().read_line(&mut input).unwrap();
            if input.trim() == "q" {
                fs::write(root.join("received-q"), b"q").unwrap();
            }
            thread::sleep(LEASE);
        }
        "quick" => {}
        _ => panic!("invalid fixture mode"),
    }
}

struct FixtureHost(Child);
impl Drop for FixtureHost {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn hard_killed_export_host_leaves_an_unverified_fence() {
    let temp = tempfile::Builder::new()
        .prefix("导出 硬杀 ")
        .tempdir()
        .unwrap();
    let scope = new_scope(temp.path());
    let mut host = FixtureHost(
        child_command(temp.path(), "hard-kill-host")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    wait_for(temp.path(), "ready");
    host.0.kill().unwrap();
    assert!(!host.0.wait().unwrap().success());
    assert_eq!(
        ManagedExportExecutor::previous_status(&scope, &identity(1)).unwrap(),
        PreviousOwnerStatus::Unverified
    );
    let blocked = ManagedExportExecutor::begin(
        &scope,
        &identity(2),
        Some(&identity(1)),
        Instant::now() + LEASE,
    );
    assert!(matches!(blocked, Err(error) if error.code == ErrorCode::WriterUnverified));
}

#[test]
fn publishes_staging_directory_while_writer_scope_is_held() {
    let temp = tempfile::Builder::new()
        .prefix("导出 发布 ")
        .tempdir()
        .unwrap();
    let staging = temp.path().join("stage-0");
    let destination = temp.path().join(DESTINATION);
    fs::create_dir(&staging).unwrap();
    fs::write(staging.join("clip.mp4"), b"staged bytes").unwrap();
    let scope = new_scope(temp.path());
    let owner = identity(1);
    let executor =
        ManagedExportExecutor::begin(&scope, &owner, None, Instant::now() + LEASE).unwrap();
    let output = executor
        .run_checked(
            &mut child_command(temp.path(), "quick"),
            "test export child",
            LEASE,
            &mut || Ok(()),
        )
        .unwrap();
    assert!(output.status.success());
    let (finished, guard) = executor.finish().unwrap();
    assert!(finished.job_empty);
    assert_eq!(finished.commands_started, 1);
    assert_eq!(finished.commands_exited_with_eof, 1);

    assert!(scope.try_acquire().unwrap().is_none());
    fs::rename(&staging, &destination).unwrap();
    assert_eq!(
        fs::read(destination.join("clip.mp4")).unwrap(),
        b"staged bytes"
    );
    assert!(scope.try_acquire().unwrap().is_none());
    drop(guard);
    assert_eq!(receipt(&scope, &owner), finished);
}

#[test]
fn sequential_job_requires_both_eofs_before_advancing_the_exact_fence() {
    let temp = tempfile::Builder::new()
        .prefix("多命令 导出 ")
        .tempdir()
        .unwrap();
    let scope = new_scope(temp.path());
    let owner = identity(1);
    let executor =
        ManagedExportExecutor::begin(&scope, &owner, None, Instant::now() + LEASE).unwrap();
    for phase in ["probe", "render", "concat", "mux", "verify"] {
        let mut command = child_command(temp.path(), "quick");
        let output = executor
            .run_checked(&mut command, phase, LEASE, &mut || Ok(()))
            .unwrap();
        assert!(output.status.success());
    }
    let (done, guard) = executor.finish().unwrap();
    assert!(done.job_empty);
    assert_eq!(
        (done.commands_started, done.commands_exited_with_eof),
        (5, 5)
    );
    assert!(scope.try_acquire().unwrap().is_none());
    drop(guard);
    assert_eq!(receipt(&scope, &owner), done);
    let mut wrong = owner.clone();
    wrong.fence.push_str("-other");
    assert_eq!(
        ManagedExportExecutor::previous_status(&scope, &wrong).unwrap(),
        PreviousOwnerStatus::Unverified
    );
    let next =
        ManagedExportExecutor::begin(&scope, &identity(2), Some(&owner), Instant::now() + LEASE)
            .unwrap();
    let (done, _) = next.finish().unwrap();
    assert_eq!(done.identity.generation, 2);
}

#[test]
fn deadline_kills_job_immediately_and_rejects_more_commands() {
    let temp = tempfile::Builder::new()
        .prefix("导出 超时 ")
        .tempdir()
        .unwrap();
    let scope = new_scope(temp.path());
    let start = Instant::now();
    let executor = ManagedExportExecutor::begin(
        &scope,
        &identity(1),
        None,
        start + Duration::from_millis(700),
    )
    .unwrap();
    let mut cmd = child_command(temp.path(), "wait-after-q");
    assert!(
        executor
            .run_checked(&mut cmd, "test timeout", LEASE, &mut || Ok(()))
            .is_err()
    );
    assert!(temp.path().join("ready").exists());
    assert!(!temp.path().join("received-q").exists());
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    let mut second = child_command(temp.path(), "quick");
    assert!(
        executor
            .run_checked(&mut second, "after timeout", LEASE, &mut || panic!(
                "stopped executor called back"
            ))
            .is_err()
    );
    let (r, guard) = executor.finish().unwrap();
    assert!(r.job_empty);
    assert_eq!(r.commands_started, 1);
    assert_eq!(r.commands_exited_with_eof, 1);
    drop(guard);
    assert_eq!(receipt(&scope, &identity(1)), r);
}

#[test]
fn recording_competition_releases_export_slot_and_reclaims_job() {
    let elapsed = exercise_stop(CheckpointDecision::Yield, TaskState::Queued, |f| {
        submit_competing_recording(&f.service).unwrap();
    });
    println!("P3b competition slot release: {} ms", elapsed.as_millis());
}

#[test]
fn requested_cancellation_and_drain_stop_the_export_writer() {
    exercise_stop(CheckpointDecision::Cancel, TaskState::Cancelled, |f| {
        f.service.cancel(&f.export.task_id).unwrap();
    });
    exercise_stop(CheckpointDecision::Drain, TaskState::Paused, |f| {
        f.service.begin_drain().unwrap();
    });
}

fn submit_competing_recording(service: &LiveclipService) -> TaskResult<()> {
    service.submit(&TaskSubmission {
        request_id: "competing-recording".into(),
        kind: TaskKind::Recording,
        input_version: 1,
        input: json!({"value":"synthetic recording"}),
        max_attempts: 3,
    })?;
    Ok(())
}

fn exercise_stop(
    expected: CheckpointDecision,
    task_state: TaskState,
    signal: impl FnOnce(&Fixture) + Send,
) -> Duration {
    let tools = fixture_tools();
    let f = local_fixture(&tools);
    let media = MediaExport::new(tools).unwrap();
    let scope = new_scope(&f.host.root);
    let slot = Mutex::new(());
    thread::scope(|threads| {
        let fixture = &f;
        let observer_scope = &scope;
        let observation_slot = &slot;
        let observer = threads.spawn(move || {
            wait_for(&fixture.host.root, "ready");
            let start = Instant::now();
            signal(fixture);
            let _business_slot = observation_slot.lock().unwrap();
            let elapsed = start.elapsed();
            assert!(elapsed < Duration::from_secs(30), "{elapsed:?}");
            assert!(
                elapsed >= Duration::from_secs(2),
                "child exited before forced stop: {elapsed:?}"
            );
            assert!(!fixture.host.log.scratch_held.load(Ordering::SeqCst));
            assert_eq!(receipt(observer_scope, &fixture.export).commands_started, 1);
            elapsed
        });
        let business_slot = slot.lock().unwrap();
        let result =
            f.service
                .run_export_with_writer(&f.export, &f.project_id, &media, LEASE, |attempt| {
                    stage_until_stopped(&f, &scope, expected, attempt)
                });
        assert_eq!(result.unwrap(), ExportRunOutcome::Suspended(expected));
        assert_eq!(f.task().state, task_state);
        drop(business_slot);
        observer.join().unwrap()
    })
}

fn stage_until_stopped(
    f: &Fixture,
    scope: &WriterScope,
    expected: CheckpointDecision,
    attempt: ExportWriterAttempt<'_>,
) -> TaskResult<HeldExportStage> {
    let executor = ManagedExportExecutor::begin(
        scope,
        attempt.owner,
        attempt.previous,
        Instant::now() + LEASE,
    )?;
    let checkpoint = Checkpoint {
        version: 1,
        position: json!({
            "strategy":1,"export_id":attempt.staging.export_id,
            "plan_sha256":f.receipt().plan_sha256,"next_segment":0,
        }),
    };
    let mut decision = CheckpointDecision::Continue;
    let mut child = child_command(&f.host.root, "wait-after-q");
    let result = executor.run_checked(&mut child, "test scheduler stop", LEASE, &mut || {
        decision = attempt
            .context
            .control
            .checkpoint(&checkpoint)
            .map_err(|error| io::Error::other(format!("{error:?}")))?;
        if decision == CheckpointDecision::Continue {
            Ok(())
        } else {
            Err(io::Error::other("stop export"))
        }
    });
    assert!(result.is_err());
    assert_eq!(decision, expected);
    assert!(f.host.root.join("received-q").is_file());
    let mut second = child_command(&f.host.root, "quick");
    assert!(
        executor
            .run_checked(&mut second, "after stop", LEASE, &mut || panic!(
                "stopped executor called back"
            ))
            .is_err()
    );
    let (r, guard) = executor.finish()?;
    assert_eq!(r.commands_started, 1);
    assert_eq!(r.commands_exited_with_eof, 1);
    assert!(r.job_empty);
    Ok(HeldExportStage::new(
        ExportStageOutcome::Suspended(decision),
        guard,
    ))
}
