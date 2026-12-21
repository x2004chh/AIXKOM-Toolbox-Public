//! L7c-2: the export chain end to end on real media.
//!
//! A real private store in a temporary directory drives sealing, approval (v2), export
//! reservation and lease. Media are generated with the approved R11 tools; a missing or
//! mismatched tool fails the test, nothing is skipped. `MediaExport` is the adapter for
//! `LiveclipService::run_export_with_context`. The directory, scratch and publication ports
//! are test doubles written after `liveclip-service/tests/l1xb/execution.rs`. The port tests
//! call `ExportPort::estimate_export_space` and `ExportPort::stage_with_context` directly with
//! the store's real frozen input.

use liveclip_export::MediaExport;
use liveclip_service::*;
use media_process::Tools;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};
use tempfile::{TempDir, tempdir};

const FFMPEG_HASH: &str = "3256173f3f8bffd7df12227c68adf68025edb1832273a9530688a7bb1ed8edec";
const FFPROBE_HASH: &str = "f0d36ecbbdd3bcfac3efa078c96c7271c2e68b3810595552ac3b7f17e9a65c52";
const LEASE: Duration = Duration::from_secs(60);
const SCRATCH_TOKEN: &str = "e2e-scratch-token";
const DESTINATION: &str = "destination";
const ARTIFACTS: [&str; 3] = ["clip.mp4", "clip.srt", "manifest.json"];
const PRIMARY_SRT: &str = "1\n00:00:00,050 --> 00:00:01,100\n固定字幕\n第二行\n";
const ALTERNATE_SRT: &str = "1\n00:00:00,300 --> 00:00:00,600\n副片字幕\n";
const PRIMARY_OFFSET_MS: i64 = 10;
/// Approved cuts as (medium index, media-local start ms, end ms). Medium 0 has audio and
/// medium 1 has none. The output is 650 + 330 + 403 + 400 = 1783 ms.
const PLAN: [(usize, u64, u64); 4] = [
    (0, 101, 751),
    (1, 280, 610),
    (0, 997, 1400),
    (0, 1899, 2299),
];
const DURATION_MS: u64 = 1783;
/// The approved tracks on the output timeline: the primary cue 60..1110 (offset 10) clipped
/// to cuts 1 and 3, the alternate cue 300..600 clipped to cut 2, nothing in cut 4.
const EXPECTED_SRT: &str = "1\n00:00:00,000 --> 00:00:00,650\n固定字幕\n第二行\n\n\
    2\n00:00:00,670 --> 00:00:00,970\n副片字幕\n\n\
    3\n00:00:00,980 --> 00:00:01,093\n固定字幕\n第二行\n\n";
const ENOUGH: ExportAvailableSpace = ExportAvailableSpace {
    scratch_bytes: 2_000_000_000,
    staging_bytes: 2_000_000_000,
    shared_volume: true,
};
/// A fixed old modification time. A reused file keeps it; a rewritten file cannot.
const AGED: Duration = Duration::from_secs(1_000_000_000);

// ---- R11 media tools (same location and fingerprint rules as `offline_export.rs`) ----

fn hash(path: &Path) -> String {
    let mut digest = Sha256::new();
    io::copy(&mut File::open(path).unwrap(), &mut digest).unwrap();
    format!("{:x}", digest.finalize())
}

// L11c-2b3：工具只从环境变量取，不回落到任何默认目录；红线拒绝先于任何文件系统访问；
// 只按 pin 哈希核对，不再要求位于某个目录。`p3b_writer` 共用以下函数。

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

fn exporter() -> MediaExport {
    MediaExport::new(tools().clone()).unwrap()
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

fn strings(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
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

struct Generated {
    path: PathBuf,
    sha256: String,
    file_bytes: u64,
    streams: Value,
}

/// The sealed-container shape L7 verifies (as in `offline_export.rs`): stream 0 starts at
/// PTS 180000 in 1/90000 and the format start time matches, so the persisted origin is exact.
fn generate(path: PathBuf, has_audio: bool) -> Generated {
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
    execute(&tools().ffmpeg, args);
    let metadata = probe(&path);
    assert_eq!(metadata["format"]["start_time"], "2.000000");
    assert_eq!(numeric(&metadata["streams"][0]["start_pts"]), 180_000);
    Generated {
        sha256: hash(&path),
        file_bytes: fs::metadata(&path).unwrap().len(),
        streams: metadata["streams"].clone(),
        path,
    }
}

/// Frame timestamps (us) and luma expected in the output, derived from the sources the same
/// way as `offline_export.rs`: every source frame inside a cut, re-based onto the output.
fn expected_frames(originals: &[PathBuf; 2]) -> (Vec<i64>, Vec<u8>) {
    let sources: Vec<(Vec<i64>, Vec<u8>)> = originals
        .iter()
        .map(|path| (video_pts(path), grayscale(path)))
        .collect();
    let mut pts = Vec::new();
    let mut colors = Vec::new();
    let mut offset = 0;
    for (medium, start, end) in PLAN {
        let local_start = start as i64 * 1000;
        let local_end = end as i64 * 1000;
        let mut first = true;
        for (&at, &color) in sources[medium].0.iter().zip(&sources[medium].1) {
            let local = at - 2_000_000;
            if (local_start..local_end).contains(&local) {
                colors.push(color);
                pts.push(if first {
                    offset
                } else {
                    offset + local - local_start
                });
                first = false;
            }
        }
        offset += local_end - local_start;
    }
    (pts, colors)
}

fn similar(actual: &[u8], expected: &[u8]) -> bool {
    actual.len() == expected.len()
        && actual
            .iter()
            .zip(expected)
            .all(|(actual, expected)| actual.abs_diff(*expected) <= 4)
}

// ---- Real private store ----

struct TestClock(AtomicI64);
impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct NoWake;
impl EventWake for NoWake {
    fn wake(&self) {}
}

struct Ownership(Arc<AtomicBool>);
struct Guard(Arc<AtomicBool>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl WriterGuard for Guard {
    fn previous_owner_status(&self, _: &TaskFence) -> TaskResult<PreviousOwnerStatus> {
        Ok(PreviousOwnerStatus::Reclaimed)
    }
}

impl WriterOwnershipPort for Ownership {
    fn acquire(&self, _: &WriteScope) -> TaskResult<Box<dyn WriterGuard>> {
        assert!(!self.0.swap(true, Ordering::SeqCst));
        Ok(Box::new(Guard(self.0.clone())))
    }
}

fn rev(id: &str, expected_revision: u64) -> RevisionRequest {
    RevisionRequest {
        request_id: id.into(),
        expected_revision,
    }
}

fn origin() -> ContainerOrigin {
    ContainerOrigin {
        stream_index: 0,
        pts: 180_000,
        numerator: 1,
        denominator: 90_000,
    }
}

fn monitor(service: &LiveclipService) -> MonitorRoom {
    let room = service
        .mutate_room(
            &rev("room", 0),
            &MonitorChange::Create(RoomSettings {
                provider: "fixture".into(),
                room_key: "room-key".into(),
                display_name: "主播".into(),
                source_ref: "test-room".into(),
                media_settings: json!({"quality":"source"}),
                route_settings: json!([{"lane":"product","rule_version_id":null,"parameters":{}}]),
            }),
        )
        .unwrap();
    service
        .mutate_room(
            &rev("arm", room.revision),
            &MonitorChange::SetArmed {
                room_id: room.room_id,
                armed: true,
            },
        )
        .unwrap()
}

/// Stages the generated bytes under the recording directory. Sealing moves them to the
/// managed destination and verifies them against `media`.
fn sealed_file(
    store: &LiveclipStore,
    work: &RecordingWork,
    segment: u64,
    source: &Generated,
) -> ClosedSegment {
    let base = format!(
        "{}/attempt-{}-segment-{segment}",
        work.relative_dir, work.view.attempt
    );
    let staged = format!("{base}.pending");
    fs::create_dir_all(store.storage_directory().join(&work.relative_dir)).unwrap();
    fs::copy(&source.path, store.storage_directory().join(&staged)).unwrap();
    ClosedSegment {
        segment,
        staged_relative_path: staged,
        destination_relative_path: format!("{base}.ts"),
        media: VerifiedMedia {
            media_id: format!("medium-{segment}"),
            sha256: source.sha256.clone(),
            file_bytes: source.file_bytes,
            duration_ms: 3000,
            streams: source.streams.clone(),
            first_pts: Some(180_000),
            timebase: Some(TimeBase {
                numerator: 1,
                denominator: 90_000,
            }),
            source_start_ms: None,
            source_time_basis: None,
        },
    }
}

/// Holds each managed original as a private stable copy and remembers where it put it.
struct Pinned {
    project_id: String,
    originals: Vec<(String, PathBuf)>,
    held: Mutex<Vec<(String, PathBuf)>>,
}

impl Pinned {
    fn held(&self, media_id: &str) -> PathBuf {
        self.held
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(id, _)| id == media_id)
            .unwrap()
            .1
            .clone()
    }
}

impl MediaReferencePort for Pinned {
    fn resolve_readonly(&self, _: &str) -> TaskResult<PathBuf> {
        panic!("fixture has no rebinds")
    }

    fn hold_export_media(
        &self,
        request: &ExportMediaReference<'_>,
    ) -> TaskResult<Option<Box<dyn HeldExportMedia>>> {
        assert_eq!(request.project_id, self.project_id);
        let ExportMediaLocator::Managed(path) = request.locator else {
            panic!("fixture has only managed originals")
        };
        let original = &self
            .originals
            .iter()
            .find(|(id, _)| id == request.media_id)
            .unwrap()
            .1;
        assert_eq!(path, original);
        let dir = tempdir().unwrap();
        let readonly = dir.path().join("stable-copy.mov");
        fs::write(&readonly, fs::read(path).unwrap()).unwrap();
        self.held
            .lock()
            .unwrap()
            .push((request.media_id.to_owned(), readonly.clone()));
        Ok(Some(Box::new(PinnedFile {
            _dir: dir,
            readonly,
        })))
    }
}

struct PinnedFile {
    _dir: TempDir,
    readonly: PathBuf,
}

impl HeldExportMedia for PinnedFile {
    fn readonly_path(&self) -> &Path {
        &self.readonly
    }
}

// ---- Directory, scratch and publication doubles (after l1xb `execution.rs`) ----

fn task_error(code: ErrorCode, message: &str) -> TaskError {
    TaskError {
        code,
        message: message.into(),
        retryable: false,
        retry_at_ms: None,
    }
}

fn names(dir: &Path) -> BTreeSet<String> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

/// The tree fingerprint the host attests: every listed file matches its evidence and nothing
/// else is present.
fn tree_fingerprint(dir: &Path, items: &[CheckedExportItem]) -> TaskResult<FileFingerprint> {
    let mismatch = || task_error(ErrorCode::VerificationFailed, "export tree differs");
    if names(dir).len() != items.len() {
        return Err(mismatch());
    }
    let mut combined = Sha256::new();
    let mut file_bytes = 0;
    for item in items {
        let path = dir.join(&item.relative_path);
        if !path.is_file()
            || hash(&path) != item.sha256
            || fs::metadata(&path).unwrap().len() != item.file_bytes
        {
            return Err(mismatch());
        }
        combined.update(item.sha256.as_bytes());
        file_bytes += item.file_bytes;
    }
    Ok(FileFingerprint {
        sha256: format!("{:x}", combined.finalize()),
        file_bytes,
    })
}

#[derive(Default)]
struct HostLog {
    staging_slots: AtomicUsize,
    scratch_held: AtomicBool,
    allocated: Mutex<Vec<PathBuf>>,
    retained: AtomicUsize,
    /// File names left in each reclaimed scratch directory, read just before removal.
    reclaimed: Mutex<Vec<BTreeSet<String>>>,
    quarantined: AtomicUsize,
    publish_calls: AtomicUsize,
    committed: Mutex<Option<String>>,
    /// Runs once inside scratch allocation: after the frozen input is held and fingerprinted
    /// by the service, before the adapter is entered.
    on_allocate: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

struct Host {
    root: PathBuf,
    capacity: ExportAvailableSpace,
    log: Arc<HostLog>,
}

impl ExportDirectoryPort for Host {
    fn allocate_staging(&self, _: &str, destination_key: &str) -> TaskResult<(String, PathBuf)> {
        assert_eq!(destination_key, DESTINATION);
        let slot = self.log.staging_slots.fetch_add(1, Ordering::SeqCst);
        let key = format!("stage-{slot}");
        let directory = self.root.join(&key);
        fs::create_dir(&directory).unwrap();
        Ok((key, directory))
    }

    fn verify_staging(
        &self,
        key: &str,
        items: &[CheckedExportItem],
    ) -> TaskResult<FileFingerprint> {
        tree_fingerprint(&self.root.join(key), items)
    }

    fn final_fingerprint(
        &self,
        publication: &ExportPublication,
    ) -> TaskResult<Option<FileFingerprint>> {
        let dir = self.root.join(&publication.destination_key);
        if dir.exists() {
            tree_fingerprint(&dir, &publication.items).map(Some)
        } else {
            Ok(None)
        }
    }

    fn publish_no_replace(&self, publication: &ExportPublication) -> TaskResult<()> {
        let destination = self.root.join(&publication.destination_key);
        if destination.exists() {
            return Err(task_error(
                ErrorCode::PublicationConflict,
                "destination exists",
            ));
        }
        fs::rename(self.root.join(&publication.staging_key), destination).unwrap();
        Ok(())
    }

    fn acquire_export_scratch(&self, export_id: &str) -> TaskResult<Box<dyn ExportScratchGuard>> {
        assert!(!self.log.scratch_held.swap(true, Ordering::SeqCst));
        Ok(Box::new(Scratch {
            root: self.root.join("scratch").join(export_id),
            log: self.log.clone(),
        }))
    }

    fn available_export_space(
        &self,
        scratch: &Path,
        staging: &Path,
    ) -> TaskResult<ExportAvailableSpace> {
        assert!(scratch.is_dir() && staging.is_dir() && scratch != staging);
        Ok(self.capacity)
    }

    fn publish_export_intent(
        &self,
        intent_id: &str,
        publication: &ExportPublication,
    ) -> TaskResult<()> {
        self.log.publish_calls.fetch_add(1, Ordering::SeqCst);
        self.publish_no_replace(publication)?;
        *self.log.committed.lock().unwrap() = Some(intent_id.into());
        Ok(())
    }

    fn export_publication_evidence(
        &self,
        intent_id: &str,
        publication: &ExportPublication,
    ) -> TaskResult<ExportPublicationEvidence> {
        let committed = self.log.committed.lock().unwrap().clone();
        Ok(match committed {
            Some(id) if id == intent_id => match self.final_fingerprint(publication)? {
                Some(fingerprint) => ExportPublicationEvidence::Published(fingerprint),
                None => ExportPublicationEvidence::Unknown,
            },
            Some(_) => ExportPublicationEvidence::Unknown,
            None => ExportPublicationEvidence::NotRenamed,
        })
    }
}

struct Scratch {
    root: PathBuf,
    log: Arc<HostLog>,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        assert!(self.log.scratch_held.swap(false, Ordering::SeqCst));
    }
}

impl ExportScratchGuard for Scratch {
    fn previous_owner_status(&self, _: &TaskFence) -> TaskResult<PreviousOwnerStatus> {
        Ok(PreviousOwnerStatus::Reclaimed)
    }

    fn allocate(
        &self,
        owner: &TaskFence,
        recorded: Option<&ExportScratchRecord>,
        checkpoint: Option<&Checkpoint>,
    ) -> TaskResult<ExportScratchAllocation> {
        let (key, resume) = match (recorded, checkpoint) {
            (Some(prior), Some(_)) => (prior.key.clone(), true),
            _ => (format!("{SCRATCH_TOKEN}-{}", owner.generation), false),
        };
        let directory = self.root.join(&key);
        fs::create_dir_all(&directory).unwrap();
        self.log.allocated.lock().unwrap().push(directory.clone());
        let hook = self.log.on_allocate.lock().unwrap().take();
        if let Some(hook) = hook {
            hook();
        }
        let scratch = ExportScratch { key, directory };
        Ok(if resume {
            ExportScratchAllocation::Resume(scratch)
        } else {
            ExportScratchAllocation::Fresh(scratch)
        })
    }

    fn retain(&self, _: &TaskFence, directory: &ExportScratch) -> TaskResult<()> {
        assert!(directory.directory.is_dir());
        self.log.retained.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn reclaim(&self, _: &TaskFence, directory: &ExportScratch) -> TaskResult<()> {
        let left = names(&directory.directory);
        fs::remove_dir_all(&directory.directory).unwrap();
        self.log.reclaimed.lock().unwrap().push(left);
        Ok(())
    }

    fn quarantine(&self, _: &TaskFence, key: &str) -> TaskResult<()> {
        assert!(valid_export_scratch_key(key));
        self.log.quarantined.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

// ---- Fixture: real store, real media, approved and leased export ----

struct Fixture {
    store_root: TempDir,
    sources: TempDir,
    _host_root: TempDir,
    service: LiveclipService,
    host: Arc<Host>,
    pinned: Arc<Pinned>,
    export: TaskFence,
    project_id: String,
    media: [String; 2],
    originals: [PathBuf; 2],
    primary: TranscriptView,
    alternate: TranscriptView,
}

impl Fixture {
    fn new(capacity: ExportAvailableSpace) -> Self {
        let sources = tempdir().unwrap();
        let generated = [
            generate(sources.path().join("主媒体 有音轨.mov"), true),
            generate(sources.path().join("附加媒体 无音轨.mov"), false),
        ];
        let store_root = tempdir().unwrap();
        let host_root = tempdir().unwrap();
        let host = Arc::new(Host {
            root: host_root.path().to_path_buf(),
            capacity,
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
        // No gap is recorded: any gap record would leave the media unresolved by design.
        for file in &files {
            service
                .seal_segment_with_origin(&recorder, file, origin())
                .unwrap();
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
        Self {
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

    fn run(&self) -> TaskResult<ExportRunOutcome> {
        self.service
            .run_export_with_context(&self.export, &self.project_id, &exporter(), LEASE)
    }

    fn frozen(&self) -> FrozenExportInput {
        self.service
            .frozen_export_input(&self.export, &self.project_id)
            .unwrap()
    }

    fn store(&self) -> LiveclipStore {
        LiveclipStore::open(self.store_root.path()).unwrap()
    }

    fn receipt(&self) -> ExportReceipt {
        self.service.export_receipt(&self.export.task_id).unwrap()
    }

    fn task(&self) -> TaskView {
        self.service.task(&self.export.task_id).unwrap()
    }

    /// Host paths and the private scratch token, which no receipt or diagnostic may carry.
    fn secrets(&self, extra: &[&Path]) -> Vec<String> {
        let mut paths = vec![
            self.store_root.path().to_path_buf(),
            self.sources.path().to_path_buf(),
            self.host.root.clone(),
        ];
        paths.extend(
            self.pinned
                .held
                .lock()
                .unwrap()
                .iter()
                .map(|(_, path)| path.clone()),
        );
        paths.extend(extra.iter().map(|path| path.to_path_buf()));
        let mut secrets: Vec<String> = paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        secrets.push(SCRATCH_TOKEN.into());
        secrets
    }
}

fn assert_clean(text: &str, secrets: &[String]) {
    for secret in secrets {
        let escaped = secret.replace('\\', "\\\\");
        assert!(
            !text.contains(secret.as_str()) && !text.contains(escaped.as_str()),
            "text leaks {secret}: {text}"
        );
    }
    assert!(
        !text.contains(":\\") && !text.contains(":/"),
        "text leaks a host path: {text}"
    );
}

fn sorted(receipt: &ExportReceipt) -> Vec<ExportItemReceipt> {
    let mut items = receipt.items.clone();
    items.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    items
}

/// A run that ended before publication: no published state anywhere, and no artifact in
/// the destination or any staging directory the host handed out.
fn assert_unpublished(f: &Fixture, states: [&str; 3]) {
    let receipt = f.receipt();
    assert_eq!(receipt.state, "failed");
    let items = sorted(&receipt);
    assert_eq!(
        items
            .iter()
            .map(|item| item.state.as_str())
            .collect::<Vec<_>>(),
        states
    );
    assert_clean(&format!("{receipt:?}"), &f.secrets(&[]));
    assert_eq!(f.task().state, TaskState::Failed);
    assert!(
        f.store()
            .export_intent(&f.export.task_id)
            .unwrap()
            .is_none()
    );
    assert_eq!(f.host.log.publish_calls.load(Ordering::SeqCst), 0);
    assert!(!f.host.root.join(DESTINATION).exists());
    let slots = f.host.log.staging_slots.load(Ordering::SeqCst);
    assert_eq!(slots, 1);
    assert!(names(&f.host.root.join("stage-0")).is_empty());
    assert_eq!(f.host.log.quarantined.load(Ordering::SeqCst), 1);
    assert!(f.host.log.reclaimed.lock().unwrap().is_empty());
    for directory in f.host.log.allocated.lock().unwrap().iter() {
        assert!(
            !names(directory)
                .iter()
                .any(|name| name.starts_with("segment-")),
            "no rendered segment may exist"
        );
    }
}

// ---- Port helpers ----

#[derive(Default)]
struct Control {
    stop: Option<(u64, CheckpointDecision)>,
    positions: Mutex<Vec<u64>>,
    last: Mutex<Option<Checkpoint>>,
}

impl Control {
    fn stop_at(next_segment: u64, decision: CheckpointDecision) -> Self {
        Self {
            stop: Some((next_segment, decision)),
            ..Self::default()
        }
    }

    /// `next_segment` of every safe point L7 reported, in order.
    fn positions(&self) -> Vec<u64> {
        self.positions.lock().unwrap().clone()
    }

    fn last(&self) -> Checkpoint {
        self.last.lock().unwrap().clone().unwrap()
    }
}

impl JobControl for Control {
    fn heartbeat(&self) -> TaskResult<()> {
        Ok(())
    }

    fn checkpoint(&self, checkpoint: &Checkpoint) -> TaskResult<CheckpointDecision> {
        let next = checkpoint.position["next_segment"].as_u64().unwrap();
        self.positions.lock().unwrap().push(next);
        *self.last.lock().unwrap() = Some(checkpoint.clone());
        Ok(match self.stop {
            Some((at, decision)) if next >= at => decision,
            _ => CheckpointDecision::Continue,
        })
    }
}

fn space(scratch_bytes: u64, staging_bytes: u64, shared_volume: bool) -> ExportAvailableSpace {
    ExportAvailableSpace {
        scratch_bytes,
        staging_bytes,
        shared_volume,
    }
}

fn scratch_at(root: &Path, name: &str) -> ExportScratch {
    let directory = root.join(format!("scratch {name}"));
    fs::create_dir(&directory).unwrap();
    ExportScratch {
        key: format!("{SCRATCH_TOKEN}-{name}"),
        directory,
    }
}

fn staging_at(root: &Path, name: &str, export_id: &str) -> ExportStaging {
    let staging_dir = root.join(format!("staging {name}"));
    fs::create_dir(&staging_dir).unwrap();
    ExportStaging {
        export_id: export_id.into(),
        staging_dir,
    }
}

fn stage(
    frozen: &FrozenExportInput,
    scratch: &ExportScratch,
    staging: &ExportStaging,
    capacity: ExportAvailableSpace,
    checkpoint: Option<&Checkpoint>,
    control: &dyn JobControl,
) -> ExportStageOutcome {
    exporter().stage_with_context(
        frozen,
        staging,
        &ExportStageContext {
            scratch,
            checkpoint,
            capacity,
            control,
        },
    )
}

fn ready(outcome: ExportStageOutcome) -> Vec<VerifiedExportItem> {
    match outcome {
        ExportStageOutcome::Ready(items) => items,
        ExportStageOutcome::Suspended(decision) => panic!("unexpected suspension: {decision:?}"),
        ExportStageOutcome::Failed { error, .. } => panic!("unexpected failure: {error:?}"),
    }
}

fn failed(
    outcome: ExportStageOutcome,
    code: ErrorCode,
    label: &str,
) -> (TaskError, Vec<ExportStageItem>) {
    match outcome {
        ExportStageOutcome::Failed { error, items } => {
            assert_eq!(error.code, code, "{label}: {error:?}");
            (error, items)
        }
        ExportStageOutcome::Ready(_) => panic!("{label}: staged instead of failing"),
        ExportStageOutcome::Suspended(decision) => {
            panic!("{label}: suspended ({decision:?}) instead of failing")
        }
    }
}

fn all_pending(items: &[ExportStageItem]) -> bool {
    items.len() == 3
        && items
            .iter()
            .all(|item| matches!(item, ExportStageItem::Pending(_)))
}

fn prefix_files(segments: usize) -> Vec<String> {
    (0..segments)
        .flat_map(|index| ["mp4", "pcm", "json"].map(|ext| format!("segment-{index:06}.{ext}")))
        .collect()
}

fn hashes(dir: &Path, files: &[String]) -> Vec<String> {
    files.iter().map(|name| hash(&dir.join(name))).collect()
}

fn aged() -> SystemTime {
    SystemTime::UNIX_EPOCH + AGED
}

fn age(dir: &Path, files: &[String]) {
    for name in files {
        File::options()
            .write(true)
            .open(dir.join(name))
            .unwrap()
            .set_modified(aged())
            .unwrap();
    }
}

fn modified(path: &Path) -> SystemTime {
    fs::metadata(path).unwrap().modified().unwrap()
}

#[derive(Debug, PartialEq)]
struct Rendered {
    video_sha256: String,
    subtitles_sha256: String,
    pts: Vec<i64>,
    colors: Vec<u8>,
}

fn rendered(staging: &ExportStaging) -> Rendered {
    let video = staging.staging_dir.join("clip.mp4");
    Rendered {
        video_sha256: hash(&video),
        subtitles_sha256: hash(&staging.staging_dir.join("clip.srt")),
        pts: video_pts(&video),
        colors: grayscale(&video),
    }
}

// ---- Tests ----

/// Dispatch item 1. Real store, two real media (the primary with audio), approval v2,
/// `run_export_with_context` with `MediaExport`, host doubles: published with three files.
#[test]
fn structured_run_with_media_export_publishes_three_verified_files() {
    let f = Fixture::new(ENOUGH);
    let ExportRunOutcome::Published(receipt) = f.run().unwrap() else {
        panic!("export did not publish")
    };
    assert_eq!(receipt, f.receipt());
    assert_eq!(receipt.task_id, f.export.task_id);
    assert_eq!(receipt.state, "published");
    assert_eq!(f.task().state, TaskState::Succeeded);
    let intent = f.store().export_intent(&f.export.task_id).unwrap().unwrap();
    assert_eq!(intent.state, IntentState::Published);
    assert_eq!(f.host.log.publish_calls.load(Ordering::SeqCst), 1);

    // Exactly L7's three artifacts; each one exists in the destination with the receipt's bytes.
    let destination = f.host.root.join(DESTINATION);
    assert_eq!(
        names(&destination),
        BTreeSet::from(ARTIFACTS.map(String::from))
    );
    let items = sorted(&receipt);
    assert_eq!(
        items
            .iter()
            .map(|item| (item.relative_path.as_str(), item.kind.as_str()))
            .collect::<Vec<_>>(),
        [
            ("clip.mp4", "video"),
            ("clip.srt", "subtitles"),
            ("manifest.json", "manifest"),
        ]
    );
    for item in &items {
        let path = destination.join(&item.relative_path);
        assert_eq!(item.state, "published");
        assert!(item.error.is_none());
        assert_eq!(item.sha256.as_deref(), Some(hash(&path).as_str()));
        assert_eq!(item.file_bytes, Some(fs::metadata(&path).unwrap().len()));
    }
    // Staging was renamed into the destination; nothing else was left beside it.
    assert_eq!(
        names(&f.host.root),
        BTreeSet::from([DESTINATION.to_owned(), "scratch".to_owned()])
    );

    // Scratch: L7 removed its own intermediates, then the host reclaimed the directory.
    let allocated = f.host.log.allocated.lock().unwrap().clone();
    assert_eq!(allocated.len(), 1);
    assert!(!allocated[0].exists());
    let reclaimed = f.host.log.reclaimed.lock().unwrap().clone();
    assert_eq!(reclaimed, [BTreeSet::from_iter(prefix_files(PLAN.len()))]);
    assert_eq!(f.host.log.quarantined.load(Ordering::SeqCst), 0);
    assert_eq!(f.host.log.retained.load(Ordering::SeqCst), 0);

    // The video decodes and spans the approved cuts, frame for frame.
    let video = destination.join("clip.mp4");
    let info = probe(&video);
    let stream = info["streams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|stream| stream["codec_type"] == "video")
        .unwrap();
    assert_eq!(stream["time_base"], "1/1000000");
    let video_us = numeric(&stream["duration_ts"]);
    assert!(
        video_us.abs_diff(DURATION_MS as i64 * 1000) <= 1000,
        "video lasts {video_us} us"
    );
    assert_eq!(
        items[0].verification.as_ref().unwrap()["duration_ms"],
        DURATION_MS
    );
    let (expected_pts, expected_colors) = expected_frames(&f.originals);
    assert_eq!(video_pts(&video), expected_pts);
    assert!(similar(&grayscale(&video), &expected_colors));

    // Subtitles are the approved tracks; the manifest names the frozen selection per cut.
    assert_eq!(
        fs::read_to_string(destination.join("clip.srt")).unwrap(),
        EXPECTED_SRT
    );
    let manifest_text = fs::read_to_string(destination.join("manifest.json")).unwrap();
    let manifest: Value = serde_json::from_str(&manifest_text).unwrap();
    assert_eq!(manifest["plan_sha256"], receipt.plan_sha256);
    assert_eq!(manifest["export_id"], receipt.export_id);
    let tracks: Vec<_> = manifest["segments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|segment| segment["transcript"]["id"].as_str().unwrap().to_owned())
        .collect();
    let (primary, alternate) = (
        f.primary.transcript_id.as_str(),
        f.alternate.transcript_id.as_str(),
    );
    assert_eq!(tracks, [primary, alternate, primary, primary]);
    assert_eq!(
        manifest["segments"][1]["media_verification"]["audio_mode"],
        "silence_no_track"
    );

    // Neither the receipt nor the manifest carries a host path or the scratch token.
    let secrets = f.secrets(&allocated.iter().map(PathBuf::as_path).collect::<Vec<_>>());
    assert_clean(&format!("{receipt:?}"), &secrets);
    assert_clean(&manifest_text, &secrets);
}

/// Dispatch item 2. Two failures before publication on the same real chain: L7 detects that
/// the held source changed after the service fingerprinted it, and the host's capacity
/// sample is short of the real estimate. Neither publishes or leaves a partial artifact.
#[test]
fn failures_before_publication_leave_no_partial_output_or_published_state() {
    let f = Fixture::new(ENOUGH);
    let pinned = f.pinned.clone();
    let primary = f.media[0].clone();
    *f.host.log.on_allocate.lock().unwrap() = Some(Box::new(move || {
        let path = pinned.held(&primary);
        let mut bytes = fs::read(&path).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        fs::write(&path, bytes).unwrap();
    }));
    let error = f.run().unwrap_err();
    assert_eq!(error.code, ErrorCode::VerificationFailed);
    assert_clean(&format!("{error:?}"), &f.secrets(&[]));
    assert_unpublished(&f, ["failed", "pending", "pending"]);
    let video = &sorted(&f.receipt())[0];
    assert_eq!(
        video.error.as_ref().unwrap().code,
        ErrorCode::VerificationFailed
    );

    let f = Fixture::new(space(1024, 1024, true));
    let error = f.run().unwrap_err();
    assert_eq!(error.code, ErrorCode::DiskFull);
    assert_clean(&format!("{error:?}"), &f.secrets(&[]));
    assert_unpublished(&f, ["pending", "pending", "pending"]);
    let allocated = f.host.log.allocated.lock().unwrap().clone();
    assert_eq!(allocated.len(), 1);
    assert!(names(&allocated[0]).is_empty());
}

/// Dispatch item 3. `estimate_export_space` and `stage_with_context` with the store's real
/// frozen input: a shared volume short of the combined budget, and split volumes with one
/// side short, are a stable `disk_full` that is redacted and leaves no scratch.
#[test]
fn port_capacity_shortfall_is_a_stable_redacted_disk_full() {
    let f = Fixture::new(ENOUGH);
    let frozen = f.frozen();
    let export_id = f.receipt().export_id;
    let estimate = exporter().estimate_export_space(&frozen).unwrap();
    let (scratch_need, staging_need) = (estimate.scratch_bytes, estimate.staging_bytes);
    let total = scratch_need + staging_need;
    // Each side alone would fit, so only the shared-volume sum makes this short.
    assert!(space(total - 1, total - 1, false).require(estimate).is_ok());
    assert!(space(total, total, true).require(estimate).is_ok());
    assert!(
        space(scratch_need, staging_need, false)
            .require(estimate)
            .is_ok()
    );
    let plenty = u64::MAX / 4;
    let work = tempdir().unwrap();
    let cases = [
        ("shared sum", space(total - 1, total - 1, true)),
        ("shared smaller sample", space(plenty, total - 1, true)),
        ("split scratch", space(scratch_need - 1, plenty, false)),
        ("split staging", space(plenty, staging_need - 1, false)),
    ];
    for (index, (label, capacity)) in cases.into_iter().enumerate() {
        assert_eq!(
            capacity.require(estimate).unwrap_err().code,
            ErrorCode::DiskFull,
            "{label}: service preflight"
        );
        let scratch = scratch_at(work.path(), &format!("capacity-{index}"));
        let staging = staging_at(work.path(), &format!("capacity-{index}"), &export_id);
        let control = Control::default();
        let outcome = stage(&frozen, &scratch, &staging, capacity, None, &control);
        let (error, items) = failed(outcome, ErrorCode::DiskFull, label);
        assert!(all_pending(&items), "{label}");
        assert_clean(
            &error.message,
            &f.secrets(&[work.path(), &scratch.directory, &staging.staging_dir]),
        );
        assert!(control.positions().is_empty(), "{label}: no work started");
        assert!(names(&scratch.directory).is_empty(), "{label}: scratch");
        assert!(names(&staging.staging_dir).is_empty(), "{label}: staging");
    }
}

/// Dispatch item 4. Pause via `stage_with_context` at the safe point after two cuts, then
/// resume from the version 1 checkpoint: an intact prefix is reused (its files keep a fixed
/// old mtime and L7 never reports a position below the checkpoint), a torn or deleted
/// prefix file is rebuilt (L7 rewinds to it and rewrites it), and every resumed result is
/// byte- and frame-identical to one uninterrupted run.
#[test]
fn port_resume_reuses_an_intact_prefix_and_rebuilds_a_tampered_one() {
    let f = Fixture::new(ENOUGH);
    let frozen = f.frozen();
    let export_id = f.receipt().export_id;
    let work = tempdir().unwrap();

    let reference_staging = staging_at(work.path(), "once", &export_id);
    let items = ready(stage(
        &frozen,
        &scratch_at(work.path(), "once"),
        &reference_staging,
        ENOUGH,
        None,
        &Control::default(),
    ));
    assert_eq!(items.len(), 3);
    assert_eq!(
        fs::read_to_string(reference_staging.staging_dir.join("clip.srt")).unwrap(),
        EXPECTED_SRT
    );
    let reference = rendered(&reference_staging);

    let scratch = scratch_at(work.path(), "resumed");
    let paused_staging = staging_at(work.path(), "paused", &export_id);
    let pausing = Control::stop_at(2, CheckpointDecision::Yield);
    assert!(matches!(
        stage(&frozen, &scratch, &paused_staging, ENOUGH, None, &pausing),
        ExportStageOutcome::Suspended(CheckpointDecision::Yield)
    ));
    assert!(names(&paused_staging.staging_dir).is_empty());
    let saved = pausing.last();
    assert_eq!(saved.version, 1);
    assert_eq!(
        saved.position,
        json!({"strategy":1,"export_id":export_id,
            "plan_sha256":frozen.approved.plan_sha256,"next_segment":2})
    );
    let prefix = prefix_files(2);
    let original = hashes(&scratch.directory, &prefix);

    // Intact prefix: reused as is.
    age(&scratch.directory, &prefix);
    let control = Control::default();
    let staging = staging_at(work.path(), "intact", &export_id);
    ready(stage(
        &frozen,
        &scratch,
        &staging,
        ENOUGH,
        Some(&saved),
        &control,
    ));
    let positions = control.positions();
    assert_eq!(positions.first(), Some(&2));
    assert_eq!(positions.iter().min(), Some(&2), "{positions:?}");
    for name in &prefix {
        assert_eq!(
            modified(&scratch.directory.join(name)),
            aged(),
            "{name} reused"
        );
    }
    assert_eq!(hashes(&scratch.directory, &prefix), original);
    assert_eq!(rendered(&staging), reference);

    // Torn second cut: the first is reused, the second is rebuilt to the same bytes.
    fs::write(
        scratch.directory.join("segment-000001.mp4"),
        b"torn segment",
    )
    .unwrap();
    age(&scratch.directory, &prefix);
    let control = Control::default();
    let staging = staging_at(work.path(), "torn", &export_id);
    ready(stage(
        &frozen,
        &scratch,
        &staging,
        ENOUGH,
        Some(&saved),
        &control,
    ));
    let positions = control.positions();
    assert_eq!(positions.first(), Some(&2));
    assert_eq!(positions.iter().min(), Some(&1), "{positions:?}");
    for name in &prefix[..3] {
        assert_eq!(
            modified(&scratch.directory.join(name)),
            aged(),
            "{name} reused"
        );
    }
    for name in &prefix[3..] {
        assert_ne!(
            modified(&scratch.directory.join(name)),
            aged(),
            "{name} rebuilt"
        );
    }
    assert_eq!(hashes(&scratch.directory, &prefix), original);
    assert_eq!(rendered(&staging), reference);

    // Deleted first-cut PCM: the whole prefix is rebuilt from cut 1.
    age(&scratch.directory, &prefix);
    fs::remove_file(scratch.directory.join("segment-000000.pcm")).unwrap();
    let control = Control::default();
    let staging = staging_at(work.path(), "deleted", &export_id);
    ready(stage(
        &frozen,
        &scratch,
        &staging,
        ENOUGH,
        Some(&saved),
        &control,
    ));
    let positions = control.positions();
    assert_eq!(positions.first(), Some(&2));
    assert_eq!(positions.iter().min(), Some(&0), "{positions:?}");
    for name in &prefix {
        assert_ne!(
            modified(&scratch.directory.join(name)),
            aged(),
            "{name} rebuilt"
        );
    }
    assert_eq!(hashes(&scratch.directory, &prefix), original);
    assert_eq!(rendered(&staging), reference);
}

/// Dispatch item 4, identity check. A checkpoint that is not this export's own progress
/// record (another plan hash or export ID, another version, a position past the plan, or
/// extra keys) is rejected with `invalid_input` before any work, and the scratch prefix is
/// left untouched.
#[test]
fn port_rejects_a_foreign_checkpoint_without_touching_the_prefix() {
    let f = Fixture::new(ENOUGH);
    let frozen = f.frozen();
    let export_id = f.receipt().export_id;
    let plan = frozen.approved.plan_sha256.clone();
    let past_end = PLAN.len() as u64 + 1;
    let work = tempdir().unwrap();
    let scratch = scratch_at(work.path(), "prefix");
    let sentinel = prefix_files(1).remove(0);
    fs::write(
        scratch.directory.join(&sentinel),
        b"prefix from an earlier attempt",
    )
    .unwrap();
    age(&scratch.directory, std::slice::from_ref(&sentinel));
    let position = |export: &str, plan: &str, next: u64| json!({"strategy":1,"export_id":export,"plan_sha256":plan,"next_segment":next});
    let mut extra = position(&export_id, &plan, 1);
    extra["path"] = json!("private value");
    let cases = [
        ("plan hash", 1, position(&export_id, &"0".repeat(64), 1)),
        ("export id", 1, position("another-export", &plan, 1)),
        ("version", 2, position(&export_id, &plan, 1)),
        ("range", 1, position(&export_id, &plan, past_end)),
        ("shape", 1, extra),
    ];
    for (index, (label, version, position)) in cases.into_iter().enumerate() {
        let checkpoint = Checkpoint { version, position };
        let staging = staging_at(work.path(), &format!("foreign-{index}"), &export_id);
        let control = Control::default();
        let outcome = stage(
            &frozen,
            &scratch,
            &staging,
            ENOUGH,
            Some(&checkpoint),
            &control,
        );
        let (error, items) = failed(outcome, ErrorCode::InvalidInput, label);
        assert!(all_pending(&items), "{label}");
        assert_clean(
            &error.message,
            &f.secrets(&[work.path(), &scratch.directory, &staging.staging_dir]),
        );
        assert!(control.positions().is_empty(), "{label}: no work started");
        assert_eq!(
            names(&scratch.directory),
            BTreeSet::from([sentinel.clone()])
        );
        let kept = scratch.directory.join(&sentinel);
        assert_eq!(fs::read(&kept).unwrap(), b"prefix from an earlier attempt");
        assert_eq!(modified(&kept), aged(), "{label}: prefix untouched");
        assert!(names(&staging.staging_dir).is_empty(), "{label}: staging");
    }
}

/// The host hands the port Windows verbatim (`\\?\`) scratch and staging paths
/// (`media_process::guarded_directory_path`), which may also be longer than `MAX_PATH`. The
/// concat list must still resolve its relative segment entries, and the staged result must
/// equal a run on short plain paths.
#[cfg(windows)]
#[test]
fn port_renders_from_long_verbatim_scratch_and_staging_paths() {
    let f = Fixture::new(ENOUGH);
    let frozen = f.frozen();
    let export_id = f.receipt().export_id;
    let work = tempdir().unwrap();

    let reference_staging = staging_at(work.path(), "plain", &export_id);
    ready(stage(
        &frozen,
        &scratch_at(work.path(), "plain"),
        &reference_staging,
        ENOUGH,
        None,
        &Control::default(),
    ));

    let mut deep = work.path().to_path_buf();
    for _ in 0..7 {
        deep = deep.join("中文路径和空格 export fixture 12345678");
    }
    fs::create_dir_all(&deep).unwrap();
    let verbatim = |path: PathBuf| {
        let path = path.canonicalize().unwrap();
        let text = path.as_os_str().to_string_lossy().into_owned();
        assert!(
            text.starts_with(r"\\?\") && text.chars().count() > 260,
            "not a long verbatim path: {text}"
        );
        path
    };
    let mut scratch = scratch_at(&deep, "verbatim");
    scratch.directory = verbatim(scratch.directory);
    let mut staging = staging_at(&deep, "verbatim", &export_id);
    staging.staging_dir = verbatim(staging.staging_dir);
    let items = ready(stage(
        &frozen,
        &scratch,
        &staging,
        ENOUGH,
        None,
        &Control::default(),
    ));
    assert_eq!(items.len(), 3);
    assert_eq!(
        fs::read_to_string(staging.staging_dir.join("clip.srt")).unwrap(),
        EXPECTED_SRT
    );
    assert_eq!(rendered(&staging), rendered(&reference_staging));
}

#[cfg(windows)]
#[path = "p3b/writer.rs"]
mod p3b_writer;
