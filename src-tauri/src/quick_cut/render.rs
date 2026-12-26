//! Local review copies only. No review mutation, approval or publication receipt.
use crate::{
    liveclip_desktop::{PreviewMediaRead, PreviewMediaResolution},
    liveclip_host::LiveclipInstance,
};
use liveclip_service::TimeSpan;
use media_process::{
    FileGuard, Managed, PublicationParent, Tools, guarded_file_path, publication_child_name,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const CANCELLED: &str = "已取消剪辑";
const VERIFY_ERROR: &str = "半成品画面、声音或时长不符合要求";
#[path = "picture_gap.rs"]
mod picture_gap;
const OUTPUT_ERROR: &str = "无法写入半成品目录，请检查磁盘空间和目录权限";
const LAYOUT_ERROR: &str = "商品分类与片段不匹配或目录名称无效，请重新筛选";
const LOCAL_INPUT: [&str; 4] = [
    "-protocol_whitelist",
    "file",
    "-format_whitelist",
    "mov,mpegts",
];

pub(super) fn render(
    host: &LiveclipInstance,
    media_id: &str,
    item: &super::Item,
    output_dir: &Path,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(usize, Option<(usize, u64)>) -> Result<(), String>,
) -> Result<Vec<PathBuf>, String> {
    let spans = &item.spans;
    let products = &item.products;
    check(cancelled)?;
    if spans.is_empty() {
        return Err("没有可导出的片段".into());
    }
    if spans.iter().any(|s| !super::bounds::allowed(s)) {
        return Err(super::bounds::REFILTER.into());
    }
    validate_layout(products, spans.len())?;
    let tools = host
        .resources()
        .media_tools()
        .map_err(|_| "视频工具校验失败")?;
    // Resolve and hash the sealed source once for the entire recording. Keep its guard
    // and the host's executable guards alive until every media process has exited.
    let PreviewMediaResolution::Ready(source) = host
        .preview_reader(None)
        .resolve(media_id)
        .map_err(|_| "原录像无法读取或内容已变化，请检查素材")?
    else {
        return Err("录像尚未准备好，请等待导入完成".into());
    };
    let input = guarded_file_path(&source.guard).map_err(|_| "无法定位原录像")?;
    let job = Job {
        tools: &tools,
        input: &input,
        cancelled,
        nvenc: std::cell::Cell::new(true),
        minor: crate::task_history::library_state(host).is_ok_and(|h| h.minor(media_id)),
    };
    let info = job.probe(&input)?;
    if spans.iter().any(|span| {
        span.start_ms >= span.end_ms
            || span.start_ms >= info.duration_ms
            || span.end_ms > info.duration_ms.saturating_add(250)
    }) {
        return Err("片段时间超出原录像范围，请重新选段".into());
    }
    let recording = recording_directory(output_dir)?;
    let mut paths = Vec::with_capacity(spans.len());
    let mut failed = 0;
    let mut first = String::new();
    for (index, span) in spans.iter().enumerate() {
        check(cancelled)?;
        // Old checkpoints have no product list. Continue those in their original
        // directory so a verified clip need not be encoded a second time.
        let product = products
            .get(index)
            .map(|name| child_directory(&recording, OsStr::new(name)))
            .transpose()?;
        let destination = product.as_ref().unwrap_or(&recording);
        if destination
            .directory()
            .and_then(|d| d.disk_space())
            .map_err(|_| OUTPUT_ERROR)?
            .caller_available_bytes
            < 512 * 1024 * 1024
        {
            return Err("半成品所在磁盘空间不足，已保存的片段可继续使用。".into());
        }
        let key = draft_key(&source.fingerprint.sha256, span);
        let directory = destination.path().map_err(|_| OUTPUT_ERROR)?;
        let mut result = job.clip(directory, span, &key, &info);
        let mut adjustment = None;
        if result.as_deref().is_err_and(|e| e == VERIFY_ERROR)
            && let Some(start_ms) = job.next_complete_cue(host, media_id, item, span)
        {
            let shorter = TimeSpan {
                start_ms,
                end_ms: span.end_ms,
            };
            let key = draft_key(&source.fingerprint.sha256, &shorter);
            result = job.clip(directory, &shorter, &key, &info);
            adjustment = Some((index, start_ms));
        }
        match result {
            Ok(path) => paths.push(path),
            Err(e) if e == CANCELLED || e == OUTPUT_ERROR => return Err(e),
            Err(e) => {
                if failed == 0 {
                    first = format!("{} 附近的片段未导出，{e}", timestamp(span.start_ms));
                }
                failed += 1;
                continue;
            }
        }
        progress(paths.len(), adjustment)?;
    }
    if failed != 0 {
        return Err(format!(
            "已保留 {} 段，另有 {failed} 段待重试。{first}",
            paths.len()
        ));
    }
    Ok(paths)
}

fn validate_layout(products: &[String], count: usize) -> Result<(), &'static str> {
    if !products.is_empty()
        && (products.len() != count
            || products
                .iter()
                .any(|name| publication_child_name(OsStr::new(name)).is_err()))
    {
        return Err(LAYOUT_ERROR);
    }
    Ok(())
}

fn recording_directory(path: &Path) -> Result<PublicationParent, &'static str> {
    let base =
        PublicationParent::open(path.parent().ok_or(OUTPUT_ERROR)?).map_err(|_| OUTPUT_ERROR)?;
    child_directory(&base, path.file_name().ok_or(OUTPUT_ERROR)?)
}

// Pin each ancestor before creating the next component. A directory left by an
// earlier export must pass the same no-reparse checks as a newly created one.
fn child_directory(
    parent: &PublicationParent,
    name: &OsStr,
) -> Result<PublicationParent, &'static str> {
    publication_child_name(name).map_err(|_| LAYOUT_ERROR)?;
    let path = parent.path().map_err(|_| OUTPUT_ERROR)?.join(name);
    match fs::create_dir(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err(OUTPUT_ERROR),
    }
    PublicationParent::open(&path).map_err(|_| OUTPUT_ERROR)
}

fn check(cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    if cancelled() {
        Err(CANCELLED.into())
    } else {
        Ok(())
    }
}

fn draft_key(sha256: &str, span: &TimeSpan) -> String {
    let key = format!("draft-v1/{sha256}/{}/{}", span.start_ms, span.end_ms);
    format!("AIXKOM-draft-{:x}", Sha256::digest(key.as_bytes()))
}

fn timestamp(ms: u64) -> String {
    format!(
        "{:02}-{:02}-{:02}.{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1_000 % 60,
        ms % 1_000
    )
}

fn seconds(ms: u64) -> String {
    format!("{}.{:03}", ms / 1_000, ms % 1_000)
}

struct Job<'a> {
    tools: &'a Tools,
    input: &'a Path,
    cancelled: &'a dyn Fn() -> bool,
    nvenc: std::cell::Cell<bool>,
    minor: bool,
}

impl Job<'_> {
    fn run(
        &self,
        command: &mut Command,
        timeout: Duration,
        message: &str,
    ) -> Result<Vec<u8>, String> {
        check(self.cancelled)?;
        let directory = Path::new(command.get_program())
            .parent()
            .ok_or(message)?
            .to_owned();
        command.env_clear().current_dir(directory);
        if let Some(root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", root);
        }
        let result = Managed::spawn(command).and_then(|process| {
            process.finish_checked(timeout, || {
                if (self.cancelled)() {
                    Err(io::ErrorKind::Interrupted.into())
                } else {
                    Ok(())
                }
            })
        });
        check(self.cancelled)?;
        let output = result.map_err(|err| match err.kind() {
            io::ErrorKind::TimedOut => "剪辑超时，已完成的片段已保留",
            io::ErrorKind::Interrupted => CANCELLED,
            _ => message,
        })?;
        // The same tightly bounded macroblock warning as the opted-in import.
        // Its encoded output must still pass the independent strict decode.
        let known_warning = self.minor
            && message == ENCODE_ERROR
            && std::str::from_utf8(&output.stderr)
                .ok()
                .is_some_and(recoverable_picture_log);
        if !output.status.success() || (!output.stderr.is_empty() && !known_warning) {
            return Err(message.into());
        }
        Ok(output.stdout)
    }

    fn probe(&self, path: &Path) -> Result<Video, String> {
        let mut command = Command::new(&self.tools.ffprobe);
        command.args(["-v", "error"]).args(LOCAL_INPUT)
            .args(["-show_entries", "format=duration:format_tags=comment:stream=codec_type,codec_name,width,height,duration:stream_disposition=attached_pic", "-of", "json"])
            .arg(path);
        let bytes = self.run(&mut command, Duration::from_secs(30), "无法读取视频信息")?;
        Video::parse(&bytes).ok_or_else(|| "未找到有效视频轨道或时长".into())
    }

    fn clip(
        &self,
        output_dir: &Path,
        span: &TimeSpan,
        key: &str,
        source: &Video,
    ) -> Result<PathBuf, String> {
        let stem = format!(
            "待审_{}_至_{}",
            timestamp(span.start_ms),
            timestamp(span.end_ms)
        );
        let length = span.end_ms - span.start_ms;
        // Check all suffixes, even if the original conflicting file was later moved.
        for entry in fs::read_dir(output_dir).map_err(|_| OUTPUT_ERROR)? {
            let entry = entry.map_err(|_| OUTPUT_ERROR)?;
            let name = entry.file_name();
            if name
                .to_str()
                .is_some_and(|s| s.starts_with(&stem) && s.ends_with(".mp4"))
                && self.verify(&entry.path(), source, length, key).is_ok()
            {
                return Ok(entry.path());
            }
            check(self.cancelled)?;
        }
        // Encode in a private sibling directory. A failed encode never occupies a final
        // name. The MP4 itself carries the restart marker, so there is no sidecar race.
        let scratch = tempfile::Builder::new()
            .prefix(".quick-cut-")
            .tempdir_in(output_dir)
            .map_err(|_| OUTPUT_ERROR)?;
        if self.nvenc.get()
            && source.width.is_multiple_of(2)
            && source.height.is_multiple_of(2)
            && length >= 8_000
        {
            let accelerated = scratch.path().join("accelerated.mp4");
            match self.encode(&accelerated, span, source, key, true) {
                Ok(()) => return publish(&accelerated, output_dir, &stem),
                Err(e) if e == CANCELLED || e == OUTPUT_ERROR => return Err(e),
                Err(_) => self.nvenc.set(false),
            }
        }
        check(self.cancelled)?;
        let stage = scratch.path().join("clip.mp4");
        self.encode(&stage, span, source, key, false)?;
        publish(&stage, output_dir, &stem)
    }

    fn encode(
        &self,
        stage: &Path,
        span: &TimeSpan,
        source: &Video,
        key: &str,
        gpu: bool,
    ) -> Result<(), String> {
        let length = span.end_ms - span.start_ms;
        let mut ff = Command::new(&self.tools.ffmpeg);
        ff.args(["-v", "repeat+error"]);
        if self.minor {
            ff.args(["-max_error_rate", "0"]);
        } else {
            ff.arg("-xerror");
        }
        ff.args(["-nostdin", "-n", "-ss", &seconds(span.start_ms)])
            .args(LOCAL_INPUT)
            .arg("-i")
            .arg(self.input)
            .args([
                "-t",
                &seconds(length),
                "-map",
                "0:V:0",
                "-map",
                "0:a:0?",
                "-sn",
                "-dn",
                "-map_metadata",
                "-1",
                "-map_chapters",
                "-1",
                "-metadata",
                &format!("comment={key}"),
            ]);
        if gpu {
            ff.args([
                "-c:v",
                "h264_nvenc",
                "-preset",
                "p4",
                "-tune",
                "hq",
                "-rc",
                "vbr",
                "-cq",
                "20",
                "-b:v",
                "0",
                "-spatial-aq",
                "1",
            ]);
        } else {
            ff.args([
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-crf",
                "18",
                "-threads:v",
                "4",
            ]);
        }
        ff.args([
            "-pix_fmt",
            if source.width.is_multiple_of(2) && source.height.is_multiple_of(2) {
                "yuv420p"
            } else {
                "yuv444p"
            },
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
        ])
        .arg(stage);
        self.run(&mut ff, timeout(length), ENCODE_ERROR)?;
        fs::OpenOptions::new()
            .write(true)
            .open(stage)
            .and_then(|f| f.sync_all())
            .map_err(|_| OUTPUT_ERROR)?;
        self.verify(stage, source, length, key)?;
        check(self.cancelled)
    }

    fn verify(&self, path: &Path, source: &Video, length: u64, key: &str) -> Result<(), String> {
        let _held = FileGuard::open(path).map_err(|_| "无法读取半成品")?;
        if !self.probe(path)?.matches(source, length, key) {
            return Err(VERIFY_ERROR.into());
        }
        let mut decode = Command::new(&self.tools.ffmpeg);
        decode
            .args(["-v", "error", "-xerror", "-nostdin"])
            .args(LOCAL_INPUT)
            .arg("-i")
            .arg(path)
            .args(["-map", "0:V:0", "-map", "0:a:0?", "-f", "null", "-"]);
        self.run(&mut decode, timeout(length), "半成品解码校验失败")?;
        Ok(())
    }
}

const ENCODE_ERROR: &str = "半成品编码失败，请检查原录像和剩余磁盘空间";
fn recoverable_picture_log(log: &str) -> bool {
    static MB: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^\[h264 @ (?:0x)?[0-9a-fA-F]{1,16}\] error while decoding MB [0-9]{1,5} [0-9]{1,5}, bytestream -[1-9][0-9]{0,9}$").unwrap()
    });
    log.len() <= 512
        && log.ends_with('\n')
        && (1..=3).contains(&log.lines().count())
        && log.lines().all(|line| MB.is_match(line))
}

fn timeout(length_ms: u64) -> Duration {
    Duration::from_secs(90 + length_ms / 100)
}

fn publish(stage: &Path, directory: &Path, stem: &str) -> Result<PathBuf, String> {
    let mut temp = tempfile::TempPath::try_from_path(stage).map_err(|_| OUTPUT_ERROR)?;
    for copy in 1..=999 {
        let path = if copy == 1 {
            directory.join(format!("{stem}.mp4"))
        } else {
            directory.join(format!("{stem} ({copy}).mp4"))
        };
        match temp.persist_noclobber(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => temp = e.path,
            Err(_) => return Err(OUTPUT_ERROR.into()),
        }
    }
    Err("半成品目录中同名文件过多".into())
}

struct Video {
    width: u64,
    height: u64,
    duration_ms: u64,
    video_ms: Option<u64>,
    audio: bool,
    h264: bool,
    key: Option<String>,
}

impl Video {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let value: Value = serde_json::from_slice(bytes).ok()?;
        let streams = value["streams"].as_array()?;
        let video = streams.iter().find(|stream| {
            stream["codec_type"] == "video" && stream["disposition"]["attached_pic"] != 1
        })?;
        let ms = |v: &Value| {
            let secs = v.as_str()?.parse::<f64>().ok()?;
            // Do not round a 24.9999 s or 65.0001 s output into the allowed range.
            if !secs.is_finite() || secs <= 0. {
                return None;
            }
            let ms = secs * 1_000.;
            let (lo, hi) = liveclip_rules::DurationPreference::speech_limits();
            Some(if ms < lo as f64 {
                ms.floor()
            } else if ms > hi as f64 {
                ms.ceil()
            } else {
                ms.round()
            } as u64)
        };
        Some(Video {
            width: video["width"].as_u64().filter(|v| *v > 0)?,
            height: video["height"].as_u64().filter(|v| *v > 0)?,
            duration_ms: ms(&value["format"]["duration"])?,
            video_ms: ms(&video["duration"]),
            audio: streams.iter().any(|stream| stream["codec_type"] == "audio"),
            h264: video["codec_name"] == "h264",
            key: value["format"]["tags"]["comment"]
                .as_str()
                .map(str::to_owned),
        })
    }

    fn matches(&self, source: &Video, length: u64, key: &str) -> bool {
        // Phone videos may have a display rotation, which FFmpeg bakes into the pixels.
        let dimensions = (self.width, self.height);
        let tolerance = 250.min(length / 4);
        super::bounds::length_ok(length)
            && super::bounds::length_ok(self.duration_ms)
            && self.video_ms.is_some_and(super::bounds::length_ok)
            && self.key.as_deref() == Some(key)
            && self.h264
            && self.audio == source.audio
            && (dimensions == (source.width, source.height)
                || dimensions == (source.height, source.width))
            && self.duration_ms.abs_diff(length) <= tolerance
            && self
                .video_ms
                .is_some_and(|ms| ms.abs_diff(length) <= tolerance)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn product_folders_are_either_a_complete_mapping_or_a_legacy_batch() {
        assert!(validate_layout(&[], 2).is_ok());
        assert!(validate_layout(&["条纹衬衫".into(), "待确认商品".into()], 2).is_ok());
        assert!(validate_layout(&["夹克".into()], 2).is_err());
        for invalid in [
            "",
            ".",
            "..",
            "../外套",
            r"衬衫\外套",
            "A:B",
            r"C:\目录",
            "CON.txt",
            "LPT²",
            "名称.",
            "名称 ",
            "abc\0def",
        ] {
            assert_eq!(validate_layout(&[invalid.into()], 1), Err(LAYOUT_ERROR));
        }
        // A supplementary character needs two Windows filename units.
        assert!(validate_layout(&["𠮷".repeat(128)], 1).is_err());
    }

    #[test]
    fn drafts_resume_under_the_same_recording_and_product_without_overwriting() {
        let root = tempfile::tempdir().unwrap();
        let video = root.path().join("十二月男装直播");
        for (product, data) in [("棉服", "一"), ("牛仔裤", "二"), ("棉服", "三")] {
            let recording = recording_directory(&video).unwrap();
            let folder = child_directory(&recording, OsStr::new(product)).unwrap();
            let path = folder.path().unwrap();
            let draft = path.join("draft.tmp");
            fs::write(&draft, data).unwrap();
            publish(&draft, path, "待审").unwrap();
        }
        for (product, file, data) in [
            ("棉服", "待审.mp4", "一"),
            ("牛仔裤", "待审.mp4", "二"),
            ("棉服", "待审 (2).mp4", "三"),
        ] {
            assert_eq!(
                fs::read_to_string(video.join(product).join(file)).unwrap(),
                data
            );
        }
        fs::write(video.join("夹克"), "旧文件").unwrap();
        let recording = recording_directory(&video).unwrap();
        assert!(child_directory(&recording, OsStr::new("夹克")).is_err());
        assert_eq!(fs::read_to_string(video.join("夹克")).unwrap(), "旧文件");
    }

    #[test]
    fn long_timeline_keeps_milliseconds_and_draft_identity() {
        let span = TimeSpan {
            start_ms: 15_123_080,
            end_ms: 15_140_002,
        };
        assert_eq!(timestamp(span.start_ms), "04-12-03.080");
        assert_eq!(seconds(span.start_ms), "15123.080");
        assert_eq!(seconds(span.end_ms - span.start_ms), "16.922");
        assert_ne!(draft_key("a", &span), draft_key("b", &span));
        let other = TimeSpan {
            end_ms: span.end_ms + 1,
            ..span
        };
        assert_ne!(draft_key("a", &span), draft_key("a", &other));
    }

    #[test]
    fn reuse_requires_matching_marker_dimensions_duration_and_audio() {
        let raw = serde_json::json!({
            "format":{"duration":"40.01", "tags":{"comment":"expected"}},
            "streams":[
                {"codec_type":"video","disposition":{"attached_pic":1}},
                {"codec_type":"video","codec_name":"h264","width":1080,"height":1920,"duration":"40.0"},
                {"codec_type":"audio","codec_name":"aac"}
            ]
        });
        let source = Video::parse(&serde_json::to_vec(&raw).unwrap()).unwrap();
        assert!(source.matches(&source, 40_000, "expected"));
        assert!(!source.matches(&source, 40_000, "other"));
        assert!(!source.matches(&source, 50_000, "expected"));
        let mut draft = Video::parse(&serde_json::to_vec(&raw).unwrap()).unwrap();
        draft.video_ms = Some(29_990);
        draft.duration_ms = 30_010;
        assert!(draft.matches(&source, 30_000, "expected"));
        draft.video_ms = Some(24_990);
        draft.duration_ms = 25_010;
        assert!(!draft.matches(&source, 25_000, "expected"));
        draft.video_ms = Some(60_000);
        draft.duration_ms = 60_010;
        assert!(draft.matches(&source, 60_000, "expected"));
        draft.video_ms = Some(65_000);
        draft.duration_ms = 65_010;
        assert!(!draft.matches(&source, 65_000, "expected"));
        draft.duration_ms = 40_010;
        draft.video_ms = Some(40_000);
        draft.audio = false;
        assert!(!draft.matches(&source, 40_000, "expected"));
        draft.audio = true;
        draft.height = 1280;
        assert!(!draft.matches(&source, 40_000, "expected"));
        draft.height = 1920;
        draft.video_ms = Some(80);
        assert!(!draft.matches(&source, 40_000, "expected"));
    }

    #[test]
    fn publishing_preserves_a_file_that_appeared_during_encoding() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("待审.mp4");
        let staged = dir.path().join("draft.tmp");
        fs::write(&original, b"original").unwrap();
        fs::write(&staged, b"new").unwrap();
        let result = publish(&staged, dir.path(), "待审").unwrap();
        assert_eq!(fs::read(&original).unwrap(), b"original");
        assert_eq!(result, dir.path().join("待审 (2).mp4"));
        assert_eq!(fs::read(result).unwrap(), b"new");
        assert!(!staged.exists());
    }
}
