use liveclip_export::{
    AvailableSpace, CapacityPort, ExportContext, ExportInput, ExportMedia, ExportTranscript,
    GapEvidence, ItemOutcome, MediaExport, MediaOrigin, PlanHashVersion, SourceGap, StageOutcome,
    TranscriptContent, plan_sha256,
};
use liveclip_service::{
    ApprovedPlan, Checkpoint, CheckpointDecision, ErrorCode, ExportItemKind, ExportPort,
    ExportStaging, JobControl, PlanSegment, ReviewPlan, TaskResult, TimeSpan, TranscriptSegment,
    VerifiedExportItem, VerifiedMedia,
};
use media_process::Tools;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tempfile::{TempDir, tempdir};

const FFMPEG_HASH: &str = "3256173f3f8bffd7df12227c68adf68025edb1832273a9530688a7bb1ed8edec";
const FFPROBE_HASH: &str = "f0d36ecbbdd3bcfac3efa078c96c7271c2e68b3810595552ac3b7f17e9a65c52";

fn hash(path: &Path) -> String {
    let mut digest = Sha256::new();
    io::copy(&mut File::open(path).unwrap(), &mut digest).unwrap();
    format!("{:x}", digest.finalize())
}

// L11c-2b3：工具只从环境变量取，不回落到任何默认目录；红线拒绝先于任何文件系统访问；
// 只按 pin 哈希核对，不再要求位于某个目录。

/// 红线根：工具路径等于或位于其下一律拒绝。红线根字符串只出现在这份清单里。
const FORBIDDEN_ROOTS: [&str; 4] = [
    r"E:\LiveClipStudio",
    r"E:\直播素材",
    r"E:\直播回放下载",
    r"C:\Users\SampleUser\AppData\Local\AIXKOM电商工具箱",
];

/// 纯字符串规范化（不访问文件系统）：去掉 `\\?\`、`\\.\`、`\??\` 前缀，`/` 改 `\`，解析 `.`
/// 与 `..`，去掉分量尾部的点与空格，合并重复分隔符，转大写。只接受 `X:\…`；含 `~` 的分量
/// 可能是 8.3 短名，无法按字符串判断，拒绝。
fn lexical_key(text: &str) -> Result<String, &'static str> {
    let mut text = text.trim().replace('/', "\\");
    for prefix in [r"\\?\", r"\\.\", r"\??\"] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest.to_owned();
            break;
        }
    }
    let drive = match text.as_bytes() {
        [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic() => letter.to_ascii_uppercase(),
        _ => return Err("必须是带盘符的绝对路径（X:\\…）"),
    };
    let mut parts = Vec::new();
    for part in text[3..].split('\\') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ if part.contains('~') => return Err("含 `~`（可能是 8.3 短名），无法按字符串判断"),
            _ => {
                let part = part.trim_end_matches(['.', ' ']);
                if !part.is_empty() {
                    parts.push(part);
                }
            }
        }
    }
    Ok(format!("{}:\\{}", char::from(drive), parts.join("\\")).to_uppercase())
}

/// 路径落在红线根下（或无法按字符串判断）就 panic。先于对该路径的任何文件系统访问调用。
fn refuse_forbidden(path: &Path) {
    let text = path.to_string_lossy();
    let key = lexical_key(&text).unwrap_or_else(|why| panic!("媒体工具路径 {text} 不可用：{why}"));
    let protected = r"\APPDATA\LOCAL\AIXKOM电商工具箱";
    if key.ends_with(protected) || key.contains(&format!("{protected}\\")) {
        panic!("拒绝读取本地工具箱数据目录");
    }
    for root in FORBIDDEN_ROOTS {
        let root_key = lexical_key(root).expect("红线根是带盘符的绝对路径");
        if key == root_key || key.starts_with(&format!("{root_key}\\")) {
            panic!("媒体工具路径 {text} 落在红线目录 {root} 下，拒绝（L11c-2b3）");
        }
    }
}

/// 从环境变量取工具路径；未设置时 panic，不回落。返回前做红线拒绝（纯字符串）。
fn env_path(key: &str, what: &str) -> PathBuf {
    let path = PathBuf::from(std::env::var_os(key).unwrap_or_else(|| {
        panic!(
            "未设置 {key}：请通过 tools/dev/check-guarded.ps1 -MediaToolsDirectory <获批工具目录> 运行，\
             或手工把 {key} 设为{what}的绝对路径（L11c-2b3：不再回落到任何默认目录）"
        )
    }));
    refuse_forbidden(&path);
    path
}

/// 规范化（解析链接）后再做一次红线拒绝，返回规范化路径。
fn canonical(key: &str, path: &Path) -> PathBuf {
    let canonical = path
        .canonicalize()
        .unwrap_or_else(|error| panic!("{key}={} 无法解析：{error}", path.display()));
    refuse_forbidden(&canonical);
    canonical
}

fn tools() -> &'static Tools {
    static TOOLS: OnceLock<Tools> = OnceLock::new();
    TOOLS.get_or_init(|| {
        let tool = |key: &str, expected: &str| {
            let path = canonical(key, &env_path(key, "获批工具文件"));
            assert_eq!(hash(&path), expected, "R11 tool fingerprint mismatch");
            path
        };
        Tools {
            ffmpeg: tool("R11_FFMPEG", FFMPEG_HASH),
            ffprobe: tool("R11_FFPROBE", FFPROBE_HASH),
        }
    })
}

fn execute(path: &Path, arguments: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Output {
    let result = Command::new(path).args(arguments).output().unwrap();
    assert!(
        result.status.success(),
        "fixture tool failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    result
}

fn strings(values: &[&str]) -> Vec<std::ffi::OsString> {
    values.iter().map(std::ffi::OsString::from).collect()
}

fn probe(path: &Path) -> Value {
    let mut args = strings(&[
        "-v",
        "error",
        "-show_format",
        "-show_streams",
        "-of",
        "json",
    ]);
    args.push(path.into());
    serde_json::from_slice(&execute(&tools().ffprobe, args).stdout).unwrap()
}

fn numeric(value: &Value) -> i64 {
    value
        .as_i64()
        .or_else(|| value.as_str()?.parse().ok())
        .unwrap()
}

fn video_pts(path: &Path) -> Vec<i64> {
    let metadata = probe(path);
    let stream = &metadata["streams"][0];
    let (a, b) = stream["time_base"]
        .as_str()
        .unwrap()
        .split_once('/')
        .unwrap();
    let rate = a.parse::<i64>().unwrap() * 1_000_000;
    let den = b.parse::<i64>().unwrap();
    let mut args = strings(&[
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_frames",
        "-show_entries",
        "frame=best_effort_timestamp",
        "-of",
        "json",
    ]);
    args.push(path.into());
    let report: Value = serde_json::from_slice(&execute(&tools().ffprobe, args).stdout).unwrap();
    report["frames"]
        .as_array()
        .unwrap()
        .iter()
        .map(|frame| (numeric(&frame["best_effort_timestamp"]) * rate + den / 2) / den)
        .collect()
}

fn grayscale(path: &Path) -> Vec<u8> {
    let mut args = strings(&["-v", "error", "-i"]);
    args.push(path.into());
    args.extend(strings(&[
        "-map",
        "0:v:0",
        "-vf",
        "scale=1:1,format=gray",
        "-fps_mode",
        "passthrough",
        "-c:v",
        "rawvideo",
        "-threads:v",
        "1",
        "-f",
        "rawvideo",
        "-",
    ]));
    execute(&tools().ffmpeg, args).stdout
}

fn decoded_audio(path: &Path) -> Vec<i16> {
    let mut args = strings(&["-v", "error", "-i"]);
    args.push(path.into());
    args.extend(strings(&[
        "-map", "0:a:0", "-ac", "1", "-ar", "48000", "-f", "s16le", "-",
    ]));
    let output = execute(&tools().ffmpeg, args);
    let (samples, tail) = output.stdout.as_chunks::<2>();
    assert!(tail.is_empty());
    samples.iter().copied().map(i16::from_le_bytes).collect()
}

fn make_source(path: &Path, media_id: &str, has_audio: bool) -> ExportMedia<'static> {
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
    args.push(path.into());
    execute(&tools().ffmpeg, args);
    let metadata = probe(path);
    assert_eq!(metadata["format"]["start_time"], "2.000000");
    let video = &metadata["streams"][0];
    assert_eq!(numeric(&video["start_pts"]), 180_000);
    ExportMedia {
        media: VerifiedMedia {
            media_id: media_id.into(),
            sha256: hash(path),
            file_bytes: fs::metadata(path).unwrap().len(),
            duration_ms: 3_000,
            streams: metadata["streams"].clone(),
            first_pts: Some(180_000),
            timebase: Some(liveclip_service::TimeBase {
                numerator: 1,
                denominator: 90_000,
            }),
            source_start_ms: None,
            source_time_basis: Some(liveclip_service::TimeBasis::StreamPts),
        },
        readonly_path: path.to_path_buf().into(),
        origin: Some(MediaOrigin {
            stream_index: 0,
            pts: 180_000,
            numerator: 1,
            denominator: 90_000,
        }),
        gaps: GapEvidence::Checked(vec![]),
    }
}

fn segment(source: &ExportMedia<'_>, start_ms: u64, end_ms: u64) -> PlanSegment {
    PlanSegment {
        media_id: source.media.media_id.clone(),
        media_sha256: source.media.sha256.clone(),
        source: TimeSpan { start_ms, end_ms },
    }
}

fn rehash(input: &mut ExportInput<'_>) {
    input.approved.plan_sha256 = plan_sha256(&input.approved.plan, input.plan_hash).unwrap();
}

struct Fixture {
    root: TempDir,
    scratch: PathBuf,
    staging: ExportStaging,
    input: ExportInput<'static>,
}

impl Fixture {
    fn new(portrait: bool, long_path: bool) -> Self {
        let root = tempdir().unwrap();
        let mut directory = root.path().to_path_buf();
        if long_path {
            for _ in 0..7 {
                directory = directory.join("中文路径和空格 export fixture 12345678");
            }
            assert!(directory.as_os_str().to_string_lossy().len() > 260);
        }
        fs::create_dir_all(&directory).unwrap();
        let first = make_source(&directory.join("源片 一.mov"), "source-a", true);
        let second = make_source(&directory.join("源片 无音轨.mov"), "source-b", false);
        let scratch = directory.join("中间文件");
        let staging = ExportStaging {
            export_id: "test-approved".into(),
            staging_dir: directory.join("交付 暂存"),
        };
        fs::create_dir(&scratch).unwrap();
        fs::create_dir(&staging.staging_dir).unwrap();
        let plan = ReviewPlan {
            version: 2,
            segments: vec![
                segment(&first, 101, 751),
                segment(&second, 280, 610),
                segment(&first, 997, 1400),
                segment(&first, 1899, 2299),
            ],
            settings: json!({"aspect": if portrait { "9:16" } else { "original" }, "subtitles": "srt"}),
        };
        let mut input = ExportInput {
            approved: ApprovedPlan {
                review_id: "review".into(),
                review_revision: 4,
                transcript_id: "frozen".into(),
                rule_version_id: "rules".into(),
                plan_sha256: String::new(),
                plan,
            },
            plan_hash: PlanHashVersion::Legacy,
            primary_media_id: "source-a".into(),
            media: vec![first, second],
            transcripts: vec![
                ExportTranscript {
                    media_id: "source-a".into(),
                    transcript_id: "frozen".into(),
                    revision: 3,
                    offset_ms: Some(10),
                    content: TranscriptContent::Complete(vec![TranscriptSegment {
                        segment_id: "cue".into(),
                        time: TimeSpan {
                            start_ms: 50,
                            end_ms: 1100,
                        },
                        text: "固定字幕\n第二行".into(),
                        raw_segment_ids: vec![],
                    }]),
                },
                ExportTranscript {
                    media_id: "source-a".into(),
                    transcript_id: "later".into(),
                    revision: 4,
                    offset_ms: Some(0),
                    content: TranscriptContent::Complete(vec![]),
                },
            ],
        };
        rehash(&mut input);
        Self {
            root,
            scratch,
            staging,
            input,
        }
    }

    fn stage(
        &self,
        control: &Control,
        space: &dyn CapacityPort,
        checkpoint: Option<&Checkpoint>,
    ) -> StageOutcome {
        MediaExport::new(tools().clone()).unwrap().stage_input(
            &self.input,
            &self.staging,
            &ExportContext {
                scratch: &self.scratch,
                checkpoint,
                capacity: space,
                control,
            },
        )
    }
}

struct Capacity(u64, bool);

impl CapacityPort for Capacity {
    fn available(&self, _: &Path, _: &Path) -> TaskResult<AvailableSpace> {
        Ok(AvailableSpace {
            scratch_bytes: self.0,
            staging_bytes: self.0,
            shared_volume: self.1,
        })
    }
}

const ENOUGH: Capacity = Capacity(2_000_000_000, true);

#[derive(Default)]
struct Control {
    checkpoint: Mutex<Option<Checkpoint>>,
    stop: Option<(usize, CheckpointDecision)>,
    requested: Option<(Instant, CheckpointDecision)>,
    cancel_when_video_exists: Option<PathBuf>,
}

impl JobControl for Control {
    fn heartbeat(&self) -> TaskResult<()> {
        Ok(())
    }

    fn checkpoint(&self, checkpoint: &Checkpoint) -> TaskResult<CheckpointDecision> {
        *self.checkpoint.lock().unwrap() = Some(checkpoint.clone());
        let next = checkpoint.position["next_segment"].as_u64().unwrap();
        if self
            .cancel_when_video_exists
            .as_ref()
            .is_some_and(|path| path.is_file())
        {
            return Ok(CheckpointDecision::Cancel);
        }
        if let Some((start, decision)) = self.requested
            && start.elapsed() >= Duration::from_millis(750)
        {
            return Ok(decision);
        }
        Ok(self
            .stop
            .filter(|(at, _)| next >= *at as u64)
            .map_or(CheckpointDecision::Continue, |(_, choice)| choice))
    }
}

fn ready(outcome: StageOutcome) -> Vec<VerifiedExportItem> {
    match outcome {
        StageOutcome::Ready(items) => items,
        unexpected => panic!("expected staged output: {unexpected:?}"),
    }
}

fn failed(outcome: StageOutcome, code: ErrorCode) -> liveclip_export::StageFailure {
    match outcome {
        StageOutcome::Failed(result) => {
            assert_eq!(result.error.code, code, "{result:?}");
            result
        }
        unexpected => panic!("expected failure: {unexpected:?}"),
    }
}

#[test]
fn vfr_jump_cut_audio_subtitles_and_receipt() {
    let fixture = Fixture::new(false, false);
    let exporter = MediaExport::new(tools().clone()).unwrap();
    let estimate = exporter.estimate(&fixture.input).unwrap();
    let items = ready(fixture.stage(&Control::default(), &ENOUGH, None));
    assert_eq!(items.len(), 3);
    let output = fixture.staging.staging_dir.join("clip.mp4");
    let srt = fs::read_to_string(fixture.staging.staging_dir.join("clip.srt")).unwrap();
    let manifest: Value = serde_json::from_slice(
        &fs::read(fixture.staging.staging_dir.join("manifest.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        srt,
        "1\n00:00:00,000 --> 00:00:00,650\n固定字幕\n第二行\n\n2\n00:00:00,980 --> 00:00:01,093\n固定字幕\n第二行\n\n"
    );
    assert_eq!(
        manifest["segments"][1]["subtitle_state"],
        "no_selected_track"
    );
    assert_eq!(
        manifest["segments"][1]["media_verification"]["audio_mode"],
        "silence_no_track"
    );
    assert_eq!(manifest["plan_sha256"], fixture.input.approved.plan_sha256);
    assert_eq!(
        manifest["outputs"],
        serde_json::to_value(&items[..2]).unwrap()
    );
    for item in &items {
        let path = fixture.staging.staging_dir.join(&item.relative_path);
        assert_eq!(item.sha256, hash(&path));
        assert_eq!(item.file_bytes, fs::metadata(&path).unwrap().len());
    }
    assert_eq!(items[0].verification["full_decode"], true);
    let actual_colors = grayscale(&output);
    let mut expected_colors = Vec::new();
    let mut expected_pts = Vec::new();
    let mut offset = 0;
    for cut in &fixture.input.approved.plan.segments {
        let source = fixture
            .input
            .media
            .iter()
            .find(|media| media.media.media_id == cut.media_id)
            .unwrap();
        let local_start = cut.source.start_ms as i64 * 1000;
        let local_end = cut.source.end_ms as i64 * 1000;
        let mut first = true;
        for (pts, color) in video_pts(&source.readonly_path)
            .into_iter()
            .zip(grayscale(&source.readonly_path))
        {
            let local = pts - 2_000_000;
            if (local_start..local_end).contains(&local) {
                expected_colors.push(color);
                expected_pts.push(if first {
                    offset
                } else {
                    offset + local - local_start
                });
                first = false;
            }
        }
        offset += local_end - local_start;
    }
    assert_eq!(actual_colors.len(), expected_colors.len());
    assert!(
        actual_colors
            .iter()
            .zip(expected_colors)
            .all(|(actual, expected)| actual.abs_diff(expected) <= 4)
    );
    let frame_pts = video_pts(&output);
    assert_eq!(frame_pts, expected_pts);
    let audio = decoded_audio(&output);
    assert!(
        audio[32_000..46_000]
            .iter()
            .all(|sample| sample.unsigned_abs() < 4)
    );
    let flashes: Vec<_> = actual_colors
        .iter()
        .zip(frame_pts)
        .filter_map(|(color, pts)| {
            (*color > 230 && !(650_000..980_000).contains(&pts)).then_some(pts)
        })
        .collect();
    assert_eq!(flashes.len(), 3);
    let mut differences = Vec::new();
    for flash in flashes {
        let sample = (flash * 48 / 1000) as usize;
        let start = sample - 1920;
        let end = sample + 1920;
        let onset = audio[start..end]
            .iter()
            .position(|level| level.unsigned_abs() > 2500)
            .map(|at| (start + at) as i64 * 1_000_000 / 48_000)
            .unwrap();
        differences.push(flash.abs_diff(onset));
    }
    assert!(differences.iter().all(|difference| *difference <= 40_000));
    let staging_bytes = items.iter().map(|item| item.file_bytes).sum::<u64>();
    let scratch_peak = items[0].verification["scratch_peak_measured_bytes"]
        .as_u64()
        .unwrap();
    assert!(scratch_peak > estimate.pcm_bytes && scratch_peak < estimate.scratch_bytes);
    assert!(staging_bytes < estimate.staging_bytes);
    println!(
        "L7_EVIDENCE {}",
        json!({"sync_us":differences,"pcm_estimated_bytes":estimate.pcm_bytes,
        "scratch_estimated_bytes":estimate.scratch_bytes, "staging_estimated_bytes":estimate.staging_bytes,
        "scratch_peak_bytes":scratch_peak, "staging_peak_bytes":staging_bytes})
    );
}

#[test]
fn portrait_unicode_long_path_and_frozen_extra_track() {
    let mut fixture = Fixture::new(true, true);
    fixture.input.plan_hash = PlanHashVersion::Frozen;
    fixture.input.approved.plan.settings["transcript_ids"] =
        json!({"source-a":"frozen", "source-b":"other"});
    fixture.input.transcripts.push(ExportTranscript {
        media_id: "source-b".into(),
        transcript_id: "other".into(),
        revision: 1,
        offset_ms: Some(-20),
        content: TranscriptContent::Complete(vec![TranscriptSegment {
            segment_id: "alt".into(),
            time: TimeSpan {
                start_ms: 280,
                end_ms: 650,
            },
            text: "副片字幕".into(),
            raw_segment_ids: vec![],
        }]),
    });
    rehash(&mut fixture.input);
    let items = ready(fixture.stage(&Control::default(), &ENOUGH, None));
    assert_eq!(items[0].verification["width"], 1080);
    assert_eq!(items[0].verification["height"], 1920);
    let srt = fs::read_to_string(fixture.staging.staging_dir.join("clip.srt")).unwrap();
    assert!(srt.contains("00:00:00,650 --> 00:00:00,980\n副片字幕"));
}

#[test]
fn disk_full_legacy_port_invalid_plan_and_conflict_fail_closed() {
    let mut fixture = Fixture::new(false, false);
    let no_space = failed(
        fixture.stage(&Control::default(), &Capacity(1024, false), None),
        ErrorCode::DiskFull,
    );
    assert!(matches!(
        no_space.items[0],
        ItemOutcome::Pending(ExportItemKind::Video)
    ));
    assert_eq!(fs::read_dir(&fixture.scratch).unwrap().count(), 0);
    let exporter = MediaExport::new(tools().clone()).unwrap();
    assert_eq!(
        exporter
            .stage(
                &fixture.input.approved,
                &fixture.staging,
                &Control::default()
            )
            .unwrap_err()
            .code,
        ErrorCode::CapabilityUnavailable
    );
    let target = fixture.staging.staging_dir.join("clip.mp4");
    fs::write(&target, b"already exists").unwrap();
    let held = File::options()
        .read(true)
        .share_mode(0)
        .open(&target)
        .unwrap();
    assert!(File::open(&target).is_err());
    failed(
        fixture.stage(&Control::default(), &ENOUGH, None),
        ErrorCode::PublicationConflict,
    );
    drop(held);
    assert_eq!(fs::read(&target).unwrap(), b"already exists");
    let newer_staging = fixture.root.path().join("second-staging");
    fs::create_dir(&newer_staging).unwrap();
    fixture.staging.staging_dir = newer_staging;
    fixture.input.plan_hash = PlanHashVersion::Frozen;
    fixture.input.approved.plan.settings["transcript_ids"] =
        json!({"source-a":"later", "source-b":null});
    rehash(&mut fixture.input);
    failed(
        fixture.stage(&Control::default(), &ENOUGH, None),
        ErrorCode::InvalidInput,
    );
    fixture.input.plan_hash = PlanHashVersion::Legacy;
    fixture.input.approved.plan.settings = json!({"aspect":"16:9","subtitles":"basic"});
    rehash(&mut fixture.input);
    failed(
        fixture.stage(&Control::default(), &ENOUGH, None),
        ErrorCode::InvalidInput,
    );
}

#[test]
fn unresolved_or_intersecting_gap_has_segment_number_and_zero_cue_is_valid() {
    let mut fixture = Fixture::new(false, false);
    fixture.input.media[0].gaps = GapEvidence::Unresolved;
    let failure = failed(
        fixture.stage(&Control::default(), &ENOUGH, None),
        ErrorCode::VerificationFailed,
    );
    assert!(failure.error.message.contains("segment 1"));
    fixture.input.media[0].gaps = GapEvidence::Checked(vec![SourceGap {
        start_ms: 300,
        end_ms: Some(320),
    }]);
    let failure = failed(
        fixture.stage(&Control::default(), &ENOUGH, None),
        ErrorCode::VerificationFailed,
    );
    assert!(
        matches!(&failure.items[0], ItemOutcome::Failed(ExportItemKind::Video, problem)
        if problem.message.contains("segment 1"))
    );
    fixture.input.media[0].gaps = GapEvidence::Checked(vec![SourceGap {
        start_ms: 1400,
        end_ms: Some(1899),
    }]);
    fixture.input.transcripts[0].content = TranscriptContent::Complete(vec![]);
    let items = ready(fixture.stage(&Control::default(), &ENOUGH, None));
    assert_eq!(items[1].verification["cue_count"], 0);
    assert_eq!(items[1].file_bytes, 0);
}

#[test]
fn windows_safe_point_wait_and_verified_checkpoint_resume() {
    for decision in [
        CheckpointDecision::Yield,
        CheckpointDecision::Drain,
        CheckpointDecision::Cancel,
    ] {
        let fixture = Fixture::new(false, false);
        let now = Instant::now();
        let control = Control {
            requested: Some((now, decision)),
            ..Default::default()
        };
        assert!(
            matches!(fixture.stage(&control, &ENOUGH, None), StageOutcome::Suspended(actual) if actual == decision)
        );
        let elapsed_ms = now
            .elapsed()
            .saturating_sub(Duration::from_millis(750))
            .as_millis();
        println!(
            "L7_EVIDENCE {}",
            json!({"safe_point":format!("{decision:?}"),"wait_ms":elapsed_ms})
        );
        assert!(elapsed_ms <= 30_000);
    }

    let fixture = Fixture::new(false, false);
    let control = Control {
        stop: Some((1, CheckpointDecision::Yield)),
        ..Default::default()
    };
    assert!(matches!(
        fixture.stage(&control, &ENOUGH, None),
        StageOutcome::Suspended(CheckpointDecision::Yield)
    ));
    let saved = control.checkpoint.into_inner().unwrap().unwrap();
    assert_eq!(saved.position["next_segment"], 1);
    let chunk_path = fixture.scratch.join("segment-000000.mp4");
    let completion = fs::metadata(&chunk_path).unwrap().modified().unwrap();
    let items = ready(fixture.stage(&Control::default(), &ENOUGH, Some(&saved)));
    assert_eq!(items.len(), 3);
    assert_eq!(
        fs::metadata(chunk_path).unwrap().modified().unwrap(),
        completion
    );
}

#[test]
fn cancel_after_mux_clears_staging_and_corrupt_checkpoint_segment_is_rebuilt() {
    let fixture = Fixture::new(false, false);
    let control = Control {
        cancel_when_video_exists: Some(fixture.staging.staging_dir.join("clip.mp4")),
        ..Default::default()
    };
    assert!(matches!(
        fixture.stage(&control, &ENOUGH, None),
        StageOutcome::Suspended(CheckpointDecision::Cancel)
    ));
    assert_eq!(
        fs::read_dir(&fixture.staging.staging_dir).unwrap().count(),
        0
    );
    let cancelled_checkpoint = control.checkpoint.into_inner().unwrap().unwrap();
    assert_eq!(cancelled_checkpoint.position["next_segment"], 4);
    let damaged = fixture.scratch.join("segment-000001.mp4");
    let wanted = hash(&damaged);
    fs::write(&damaged, b"synthetic crash with a torn file").unwrap();
    let original = fixture.scratch.join("segment-000000.mp4");
    let first_unchanged = fs::metadata(&original).unwrap().modified().unwrap();
    let items = ready(fixture.stage(&Control::default(), &ENOUGH, Some(&cancelled_checkpoint)));
    assert_eq!(items.len(), 3);
    assert_eq!(hash(&damaged), wanted);
    assert_eq!(
        fs::metadata(original).unwrap().modified().unwrap(),
        first_unchanged
    );
}

#[test]
fn unrecorded_pts_discontinuity_refuses_to_guess() {
    let mut fixture = Fixture::new(false, false);
    let discontinuous = fixture.root.path().join("时间戳跳变.ts");
    let mut args = strings(&["-v", "error", "-n", "-i"]);
    args.push(fixture.input.media[0].readonly_path.as_os_str().into());
    args.extend(strings(&[
        "-map",
        "0:v:0",
        "-an",
        "-vf",
        "setpts=PTS+gte(T\\,0.4)*0.25/TB",
        "-c:v",
        "libx264",
        "-bf",
        "0",
        "-fps_mode",
        "passthrough",
        "-muxdelay",
        "0",
        "-f",
        "mpegts",
    ]));
    args.push(discontinuous.as_os_str().into());
    execute(&tools().ffmpeg, args);
    let metadata = probe(&discontinuous);
    let source = &mut fixture.input.media[0];
    source.origin.as_mut().unwrap().pts = numeric(&metadata["streams"][0]["start_pts"]);
    source.media.sha256 = hash(&discontinuous);
    source.media.file_bytes = fs::metadata(&discontinuous).unwrap().len();
    source.readonly_path = discontinuous.into();
    fixture.input.approved.plan.segments = vec![segment(source, 101, 751)];
    rehash(&mut fixture.input);
    let failure = failed(
        fixture.stage(&Control::default(), &ENOUGH, None),
        ErrorCode::VerificationFailed,
    );
    assert!(
        failure
            .error
            .message
            .contains("segment 1: video PTS discontinuity"),
        "{failure:?}"
    );
}
