use super::{
    LiveclipInstance, fault,
    media_registry::{PinnedMedia, SOURCE_FILE, object_key},
    ownership,
    scheduler::{ClaimedWork, WORK_LEASE},
    storage_error,
};
use liveclip_service::{
    ContainerOrigin, ErrorCode, LocalMediaEvidence, LocalMediaFormat, LocalMediaImportProgress,
    ShutdownHook, SubmissionReceipt, TaskError, TaskFence, TaskFinish, TaskKind, TaskResult,
    TaskService, TaskState, TaskSubmission, WorkerQueue,
};
use media_process::{
    DirectoryGuard, FileGuard, HeldRecordingFile, StorageError, WriterScope, WriterSession,
};
use serde_json::Value;
use std::{
    ffi::OsStr,
    io,
    path::Path,
    process::{Command, Output},
    time::{Duration, Instant},
};

const LOCAL_FORMATS: &str = "mov,mpegts";
const PROBE_LIMIT: usize = 256 * 1024;
const PROBE_ERROR: &str = "liveclip_local_import_probe_error";
const DECODE_ERROR: &str = "liveclip_local_import_decode_error";
const DECODE_WARNINGS: &str = "liveclip_local_import_decode_warnings";

impl LiveclipInstance {
    pub(crate) fn submit_local_import(
        &self,
        request: &TaskSubmission,
    ) -> TaskResult<SubmissionReceipt> {
        self.service.submit_local_media_import(request)
    }

    pub(crate) fn local_import_progress(
        &self,
        task_id: &str,
    ) -> TaskResult<LocalMediaImportProgress> {
        self.service.local_media_import_progress(task_id)
    }

    /// Consumes the Import slot for a v1 local import. No picker or mutable source path is reopened.
    pub(crate) fn run_local_import(
        &self,
        work: ClaimedWork,
    ) -> TaskResult<LocalMediaImportProgress> {
        let ClaimedWork { task, mut slot } = work;
        if task.request.kind != TaskKind::Import
            || task.request.input_version != 1
            || !task.request.input["media_refs"].is_array()
        {
            return Err(fault(
                ErrorCode::InvalidInput,
                "liveclip_local_import_claim_invalid",
                false,
            ));
        }
        let owner = task.lease.identity;
        let result = self.execute_local_import(&owner);
        if let Err(error) = &result {
            if error.code == ErrorCode::WriterUnverified {
                slot.retain_unverified();
            } else if !matches!(error.code, ErrorCode::StaleFence | ErrorCode::LeaseExpired) {
                let finish = match error.code {
                    ErrorCode::Cancelled => TaskFinish::Cancelled,
                    ErrorCode::ShuttingDown => TaskFinish::Yielded,
                    _ => TaskFinish::Failed(error.clone()),
                };
                self.service.finish(&owner, &finish)?;
            }
        }
        result
    }

    fn execute_local_import(&self, owner: &TaskFence) -> TaskResult<LocalMediaImportProgress> {
        let mut last_pulse = None;
        loop {
            self.local_import_control(owner, &mut last_pulse)?;
            let item = self
                .service
                .next_local_media_import(owner)?
                .ok_or_else(|| invalid("liveclip_local_import_work_missing"))?;
            // One explicit retry can cover only this item, never subsequent files in the task.
            let allow_minor = item.evidence.is_none()
                && crate::task_history::allow_minor(self, &owner.task_id, &item.media_id);
            let source = self.registry.pin_snapshot(&item.reference, || {
                self.local_import_control(owner, &mut last_pulse)
            })?;
            let evidence = match item.evidence {
                Some(evidence) => evidence,
                None => {
                    let (evidence, minor) =
                        self.verify_local_media(&source, owner, &mut last_pulse, allow_minor)?;
                    // A restart may publish prepared evidence without another decode.
                    // Persist the warning before even the prepare transaction.
                    if minor {
                        crate::task_history::mark_minor(self, &owner.task_id, &item.media_id)
                            .map_err(|_| storage_error("liveclip_local_import_minor_not_saved"))?;
                    }
                    self.service
                        .prepare_local_media_import(owner, &item.media_id, &evidence)?;
                    evidence
                }
            };
            last_pulse = None;
            self.local_import_control(owner, &mut last_pulse)?;
            self.store.validate_worker(owner, self.clock.now_ms())?;
            let (_source, destination) = publish_link(source, evidence.format, || {
                let mut last = Instant::now();
                self.registry.pin_snapshot(&item.reference, || {
                    if last.elapsed() >= Duration::from_secs(1) {
                        self.service.heartbeat(owner, WORK_LEASE)?;
                        last = Instant::now();
                    }
                    Ok(())
                })
            })?;
            let progress = self.service.publish_local_media_import(
                owner,
                &item.media_id,
                &object_key(&destination),
            )?;
            if progress.media_ids.len() == progress.total as usize
                || self.service.task(&owner.task_id)?.state == TaskState::Cancelled
            {
                return Ok(progress);
            }
        }
    }

    fn local_import_control(
        &self,
        owner: &TaskFence,
        last: &mut Option<Instant>,
    ) -> TaskResult<()> {
        let now = Instant::now();
        if last.is_some_and(|checked| now.duration_since(checked) < Duration::from_secs(1)) {
            return Ok(());
        }
        if !self.service.drain_progress()?.accepting_tasks {
            return Err(super::drain::shutting_down());
        }
        if self.service.task(&owner.task_id)?.cancel_requested {
            return Err(fault(
                ErrorCode::Cancelled,
                "liveclip_local_import_cancelled",
                false,
            ));
        }
        self.service.heartbeat(owner, WORK_LEASE)?;
        *last = Some(now);
        Ok(())
    }

    fn verify_local_media(
        &self,
        source: &PinnedMedia,
        owner: &TaskFence,
        last: &mut Option<Instant>,
        allow_minor: bool,
    ) -> TaskResult<(LocalMediaEvidence, bool)> {
        let tools = self
            .resources
            .media_tools()
            .map_err(|reason| fault(ErrorCode::CapabilityUnavailable, reason.code(), false))?;
        let _root = DirectoryGuard::open(&self.directories.scratch)
            .map_err(|_| storage_error("liveclip_local_import_scratch_unavailable"))?;
        let scratch = tempfile::Builder::new()
            .prefix("local-verify-")
            .tempdir_in(&self.directories.scratch)
            .map_err(|_| storage_error("liveclip_local_import_scratch_unavailable"))?;
        let outcome = (|| {
            let scope = WriterScope::initialize(scratch.path(), *uuid::Uuid::new_v4().as_bytes())
                .map_err(|_| ownership::unverified())?;
            let mut guard = ownership::acquire(&scope)?;
            let mut session = guard
                .begin_writer_session(ownership::writer_identity(owner), None)
                .map_err(|_| ownership::unverified())?;
            let outcome = (|| {
                let mut probe = command(&tools.ffprobe);
                probe.args([
                    "-v", "error", "-protocol_whitelist", "file", "-format_whitelist", LOCAL_FORMATS,
                    "-show_entries", "format=format_name,duration,start_time:stream=index,codec_type,codec_name,width,height,start_pts,time_base,nb_frames,duration:stream_disposition=attached_pic",
                    "-of", "json",
                ]).arg(&source.path);
                let mut control = || self.local_import_control(owner, last);
                let output = run_command(
                    &mut session,
                    &mut probe,
                    Duration::from_secs(20),
                    PROBE_ERROR,
                    &mut control,
                )?;
                if !output.status.success()
                    || !output.stderr.is_empty()
                    || output.stdout.len() > PROBE_LIMIT
                {
                    return Err(invalid(PROBE_ERROR));
                }
                let evidence = parse_probe(&output.stdout)?;
                let mut decode = command(&tools.ffmpeg);
                // Strict imports stop immediately. A user-requested retry must
                // reach EOF before judging the actual frame count and diagnostics.
                // A decode failure, missing frame or unknown log still fails.
                if allow_minor {
                    decode.args(["-max_error_rate", "0"]);
                } else {
                    decode.arg("-xerror");
                }
                decode
                    .args([
                        "-v",
                        "repeat+error",
                        "-nostdin",
                        "-nostats",
                        "-stats_period",
                        "3600",
                        "-progress",
                        "pipe:1",
                        "-protocol_whitelist",
                        "file",
                        "-format_whitelist",
                        LOCAL_FORMATS,
                        "-i",
                    ])
                    .arg(&source.path)
                    .args(["-map", "0:V:0"]);
                // Normal imports still use one pass. On an opted-in retry, a long audio
                // track must not mask a truncated picture in the final progress record.
                if !allow_minor {
                    decode.args(["-map", "0:a:0?"]);
                }
                // Preserve source timestamps rather than round VFR frames to a nominal FPS.
                decode.args([
                    "-fps_mode:v",
                    "passthrough",
                    "-enc_time_base:v",
                    "demux",
                    "-f",
                    "null",
                    "-",
                ]);
                let output = run_command(
                    &mut session,
                    &mut decode,
                    // The full decode scales with recording length. Keep the old short
                    // clip floor, while still polling cancellation and the worker lease.
                    decode_timeout(evidence.duration_ms),
                    DECODE_ERROR,
                    &mut control,
                )?;
                let minor = validate_decode(
                    &evidence,
                    output.status.success(),
                    &output.stdout,
                    &output.stderr,
                    allow_minor,
                )?;
                if (allow_minor || minor)
                    && evidence.streams.as_array().is_some_and(|tracks| {
                        tracks.iter().any(|track| track["codec_type"] == "audio")
                    })
                {
                    let mut audio = command(&tools.ffmpeg);
                    audio
                        .args([
                            "-v",
                            "error",
                            "-xerror",
                            "-nostdin",
                            "-protocol_whitelist",
                            "file",
                            "-format_whitelist",
                            LOCAL_FORMATS,
                            "-i",
                        ])
                        .arg(&source.path)
                        .args(["-map", "0:a:0", "-f", "null", "-"]);
                    let checked = run_command(
                        &mut session,
                        &mut audio,
                        decode_timeout(evidence.duration_ms),
                        DECODE_ERROR,
                        &mut control,
                    )?;
                    if !checked.status.success() || !checked.stderr.is_empty() {
                        return Err(invalid(DECODE_ERROR));
                    }
                }
                Ok((evidence, minor))
            })();
            session.finish().map_err(|_| ownership::unverified())?;
            outcome
        })();
        if outcome
            .as_ref()
            .is_err_and(|error| error.code == ErrorCode::WriterUnverified)
        {
            let _retained = scratch.keep();
        } else {
            scratch
                .close()
                .map_err(|_| storage_error("liveclip_local_import_scratch_cleanup_failed"))?;
        }
        outcome
    }
}

fn publish_link(
    source: PinnedMedia,
    format: LocalMediaFormat,
    reopen: impl FnOnce() -> TaskResult<PinnedMedia>,
) -> TaskResult<(PinnedMedia, FileGuard)> {
    let parent = source
        .path
        .parent()
        .ok_or_else(|| invalid("liveclip_local_import_path_unverified"))?;
    let name = format.sealed_name();
    let destination = parent.join(name);
    match FileGuard::open(&destination) {
        Ok(final_file) => return same_object(source, final_file),
        Err(StorageError::Os { source, .. }) if source.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(invalid("liveclip_local_import_destination_unverified")),
    }
    let parent = parent.to_owned();
    // Creation uses L3's exclusive writer/flush/no-replace helper. A read-only
    // FileGuard cannot be kept across the NTFS link creation call.
    drop(source);
    let mut writer = HeldRecordingFile::open(&parent, OsStr::new(SOURCE_FILE))
        .map_err(|_| invalid("liveclip_local_import_source_reopen_failed"))?;
    if !writer
        .flush_and_link(OsStr::new(name))
        .map_err(|_| storage_error("liveclip_local_import_link_failed"))?
    {
        return Err(occupied_destination());
    }
    drop(writer);
    // Recheck the registered FileId and bytes after reacquiring read guards,
    // then keep both read guards across the SQLite seal transaction.
    let source = reopen()?;
    let final_file = FileGuard::open(&destination)
        .map_err(|_| invalid("liveclip_local_import_destination_unverified"))?;
    same_object(source, final_file)
}

fn same_object(source: PinnedMedia, final_file: FileGuard) -> TaskResult<(PinnedMedia, FileGuard)> {
    if !source.guard.same_file(&final_file) {
        return Err(occupied_destination());
    }
    Ok((source, final_file))
}

fn occupied_destination() -> TaskError {
    fault(
        ErrorCode::PublicationConflict,
        "liveclip_local_import_destination_occupied",
        false,
    )
}

fn command(tool: &Path) -> Command {
    let mut cmd = Command::new(tool);
    cmd.env_clear()
        .current_dir(tool.parent().expect("verified absolute executable"));
    cmd
}

fn run_command(
    session: &mut WriterSession<'_>,
    command: &mut Command,
    timeout: Duration,
    failure: &'static str,
    control: &mut impl FnMut() -> TaskResult<()>,
) -> TaskResult<Output> {
    let mut rejected = None;
    let result = session.run_checked(command, timeout, || {
        control().map_err(|error| {
            rejected = Some(error);
            io::Error::other("local import interrupted")
        })
    });
    result.map_err(|error| {
        rejected.unwrap_or_else(|| {
            if error.kind() == io::ErrorKind::TimedOut {
                fault(
                    ErrorCode::Interrupted,
                    "liveclip_local_import_command_timeout",
                    true,
                )
            } else {
                invalid(failure)
            }
        })
    })
}

fn decode_timeout(duration_ms: u64) -> Duration {
    Duration::from_secs(duration_ms.div_ceil(1000).clamp(300, 86_400))
}

fn video_track(track: &Value) -> bool {
    track["codec_type"] == "video" && track["disposition"]["attached_pic"] != 1
}

/// FFmpeg's error log is kept private. A zero exit with unknown diagnostics is
/// still a failure, including for a retry that explicitly permits minor defects.
fn validate_decode(
    evidence: &LocalMediaEvidence,
    success: bool,
    progress: &[u8],
    stderr: &[u8],
    allow_minor: bool,
) -> TaskResult<bool> {
    let failed = || invalid(DECODE_ERROR);
    if !success || progress.len() > PROBE_LIMIT || stderr.len() > 12 * 1024 {
        return Err(failed());
    }
    let report = std::str::from_utf8(progress).map_err(|_| failed())?;
    let last = report
        .rsplit("progress=continue")
        .next()
        .ok_or_else(failed)?;
    let number = |prefix: &str| {
        last.lines()
            .find_map(|line| line.strip_prefix(prefix))?
            .trim()
            .parse::<u64>()
            .ok()
    };
    let frames = number("frame=").filter(|n| *n > 0).ok_or_else(failed)?;
    if last.lines().next_back() != Some("progress=end") {
        return Err(failed());
    }
    let video = evidence
        .streams
        .as_array()
        .and_then(|tracks| tracks.iter().find(|track| video_track(track)))
        .ok_or_else(failed)?;
    let end_us = number("out_time_us=").ok_or_else(failed)?;
    let expected_us = evidence.duration_ms.saturating_mul(1000);
    // Non-zero container origins can extend format.duration beyond the picture
    // duration. A clean decode still needs to cover the actual video timeline.
    let picture_us = video["duration"]
        .as_str()
        .and_then(timestamp_us)
        .and_then(|us| u64::try_from(us).ok())
        .filter(|us| *us > 0)
        .unwrap_or(expected_us);
    if end_us < picture_us - 250_000.min(picture_us / 20) {
        return Err(failed());
    }
    if allow_minor
        && (number("dup_frames=") != Some(0)
            || number("drop_frames=") != Some(0)
            || video["nb_frames"]
                .as_str()
                .is_some_and(|n| n != "N/A" && n.parse::<u64>() != Ok(frames))
            || end_us.abs_diff(picture_us) > 250_000.min(picture_us / 20))
    {
        return Err(failed());
    }
    if stderr.is_empty() {
        return Ok(false);
    }

    // For a damaged stream, check the container's declared frame count when
    // available. Allow at most 250 ms of muxing skew and 5% of a short clip.
    if video["codec_name"] != "h264"
        || end_us.abs_diff(expected_us) > 250_000.min(expected_us / 20)
        || number("dup_frames=") != Some(0)
        || number("drop_frames=") != Some(0)
        || video["nb_frames"]
            .as_str()
            .is_some_and(|n| n != "N/A" && n.parse::<u64>() != Ok(frames))
    {
        return Err(failed());
    }

    // Some live encoders flush reordered frames on stop. The null muxer reports
    // this even with a successful strict decode. No frame loss, decoder message,
    // unknown frame count, large skew or mid-stream discontinuity is accepted.
    let lines = std::str::from_utf8(stderr).map_err(|_| failed())?;
    if evidence.format == LocalMediaFormat::Mp4
        && video["nb_frames"].as_str().and_then(|n| n.parse().ok()) == Some(frames)
        && end_us.abs_diff(picture_us) <= 250_000.min(picture_us / 20)
        && stop_reorder(lines, video, expected_us)
    {
        return Ok(true);
    }
    // 'repeat+error' prevents identical messages from being collapsed. Validate
    // every byte of every line; never infer "minor" from a substring match.
    static MB: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^\[h264 @ (?:0x)?[0-9a-fA-F]{1,16}\] error while decoding MB ([0-9]{1,5}) ([0-9]{1,5}), bytestream -[1-9][0-9]{0,9}$")
            .expect("constant H.264 diagnostic pattern")
    });
    if stderr.len() > 512 || !lines.ends_with('\n') || !(1..=3).contains(&lines.lines().count()) {
        return Err(failed());
    }
    let width = video["width"].as_u64().ok_or_else(failed)?;
    let height = video["height"].as_u64().ok_or_else(failed)?;
    for line in lines.lines() {
        let found = MB.captures(line).ok_or_else(failed)?;
        let x = found[1].parse::<u64>().map_err(|_| failed())?;
        let y = found[2].parse::<u64>().map_err(|_| failed())?;
        if x >= width.div_ceil(16) || y >= height.div_ceil(16) {
            return Err(failed());
        }
    }
    if !allow_minor {
        return Err(invalid(DECODE_WARNINGS));
    }
    Ok(true)
}

fn stop_reorder(lines: &str, video: &Value, end_us: u64) -> bool {
    static DTS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^\[null @ (?:0x)?[0-9a-fA-F]{1,16}\] Application provided invalid, non monotonically increasing dts to muxer in stream 0: ([0-9]{1,16}) >= ([0-9]{1,16})$")
            .expect("null muxer DTS message")
    });
    let Some(scale) = video["time_base"]
        .as_str()
        .and_then(|s| s.strip_prefix("1/"))
        .and_then(|d| d.parse::<u32>().ok())
        .filter(|d| *d > 0)
    else {
        return false;
    };
    if end_us < 5_000_000 || !lines.ends_with('\n') || !(1..=64).contains(&lines.lines().count()) {
        return false;
    }
    let us = |s: &str| {
        s.parse::<u128>()
            .ok()
            .map(|v| v * 1_000_000 / u128::from(scale))
    };
    let end = u128::from(end_us);
    lines.lines().all(|line| {
        let Some(found) = DTS.captures(line) else {
            return false;
        };
        let Some((prev, next)) = us(&found[1]).zip(us(&found[2])) else {
            return false;
        };
        prev >= next && prev - next <= 100_000 && next >= end - 2_000_000 && prev <= end + 250_000
    })
}

#[test]
fn drop_decode_budgets_scale_with_long_recordings() {
    assert_eq!(decode_timeout(6_080).as_secs(), 300);
    assert_eq!(decode_timeout(7_200_000).as_secs(), 7_200);
    assert_eq!(decode_timeout(u64::MAX).as_secs(), 86_400);
}

fn parse_probe(bytes: &[u8]) -> TaskResult<LocalMediaEvidence> {
    let unreadable = || invalid(PROBE_ERROR);
    let mut value: Value = serde_json::from_slice(bytes).map_err(|_| unreadable())?;
    let format = match value["format"]["format_name"]
        .as_str()
        .ok_or_else(unreadable)?
        .split(',')
        .next()
    {
        Some("mov" | "mp4") => LocalMediaFormat::Mp4,
        Some("mpegts") => LocalMediaFormat::Ts,
        _ => return Err(unreadable()),
    };
    let duration_ms = value["format"]["duration"]
        .as_str()
        .and_then(|text| text.parse::<f64>().ok())
        .map(|seconds| (seconds * 1000.0).round())
        .filter(|duration| (1.0..=9_007_199_254_740_991.0).contains(duration))
        .ok_or_else(unreadable)? as u64;
    let start = value["format"]["start_time"]
        .as_str()
        .and_then(timestamp_us);
    let streams = value["streams"].take();
    let tracks = streams.as_array().ok_or_else(unreadable)?;
    if !tracks.iter().any(video_track) {
        return Err(unreadable());
    }
    Ok(LocalMediaEvidence {
        format,
        duration_ms,
        origin: exact_origin(tracks, start),
        streams,
    })
}

fn exact_origin(tracks: &[Value], start: Option<i128>) -> Option<ContainerOrigin> {
    let start = start?;
    tracks
        .iter()
        .filter_map(|track| {
            let (num, den) = track["time_base"].as_str()?.split_once('/')?;
            let origin = ContainerOrigin {
                stream_index: u32::try_from(track["index"].as_u64()?).ok()?,
                pts: track["start_pts"].as_i64()?,
                numerator: num.parse().ok()?,
                denominator: den.parse().ok()?,
            };
            if origin.numerator == 0 || origin.denominator == 0 {
                return None;
            }
            let scaled = i128::from(origin.pts) * i128::from(origin.numerator) * 1_000_000;
            let den = i128::from(origin.denominator);
            let rounded = (scaled.abs() + den / 2) / den * scaled.signum();
            (rounded == start && origin.checked_milliseconds().is_some()).then_some(origin)
        })
        .min_by_key(|origin| origin.stream_index)
}

fn timestamp_us(value: &str) -> Option<i128> {
    let (negative, magnitude) = value
        .strip_prefix('-')
        .map_or((false, value), |digits| (true, digits));
    let (whole, fraction) = magnitude.split_once('.')?;
    if whole.is_empty()
        || fraction.is_empty()
        || fraction.len() > 6
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let integral = whole.parse::<i64>().ok()?;
    let micros = fraction.parse::<i128>().ok()? * 10_i128.pow(6 - fraction.len() as u32);
    let value = i128::from(integral) * 1_000_000 + micros;
    Some(if negative { -value } else { value })
}

fn invalid(message: &'static str) -> TaskError {
    fault(ErrorCode::VerificationFailed, message, false)
}

#[cfg(test)]
mod decode_tests {
    use super::*;
    use serde_json::json;

    const WARNING: &str =
        "[h264 @ 0000013222327cc0] error while decoding MB 19 39, bytestream -10\n";
    const COMPLETE: &str =
        "frame=250\nout_time_us=10000000\ndup_frames=0\ndrop_frames=0\nprogress=end\n";

    fn evidence() -> LocalMediaEvidence {
        LocalMediaEvidence {
            format: LocalMediaFormat::Mp4,
            duration_ms: 10_000,
            streams: json!([{"codec_type":"video","codec_name":"h264","width":720,
                "height":1280,"duration":"10.000000","nb_frames":"250"}]),
            origin: None,
        }
    }

    #[test]
    fn complete_tail_reorder_only_can_be_imported_without_reencoding() {
        let mut input = evidence();
        input.streams[0]["time_base"] = json!("1/90000");
        let warning = "[null @ 0000022191e9eb40] Application provided invalid, non monotonically increasing dts to muxer in stream 0: 899123 >= 896123\n";
        let accepts = |log: &str| {
            validate_decode(&input, true, COMPLETE.as_bytes(), log.as_bytes(), false).is_ok()
        };
        assert!(accepts(&warning.repeat(33)));
        assert!(!accepts(&warning.repeat(65)));
        assert!(!accepts(&warning.replace("896123", "874000")));
        assert!(!accepts(
            &warning.replace("899123 >= 896123", "10000 >= 9999")
        ));
        assert!(!accepts(&format!("{warning}{WARNING}")));
        assert!(!accepts(&warning.replace("stream 0", "stream 1")));
        input.streams[0]["nb_frames"] = json!("251");
        assert!(
            validate_decode(&input, true, COMPLETE.as_bytes(), warning.as_bytes(), true).is_err()
        );
    }

    #[test]
    fn clean_is_unmarked_and_only_explicit_retry_can_accept_known_warnings() {
        let input = evidence();
        for opted_in in [false, true] {
            assert!(!validate_decode(&input, true, COMPLETE.as_bytes(), b"", opted_in).unwrap());
        }
        for n in 1..=3 {
            let warnings = WARNING.repeat(n).replace('\n', "\r\n");
            let check = |consent| {
                validate_decode(
                    &input,
                    true,
                    COMPLETE.as_bytes(),
                    warnings.as_bytes(),
                    consent,
                )
            };
            assert_eq!(check(false).unwrap_err().message, DECODE_WARNINGS);
            assert!(check(true).unwrap());
        }
    }

    #[test]
    fn explicit_retry_still_rejects_unknown_repeated_or_invalid_diagnostics() {
        let input = evidence();
        for bad in [
            WARNING.repeat(4),
            format!("{WARNING}Last message repeated 3 times\n"),
            format!("{WARNING}Invalid NAL unit\n"),
            WARNING.replace("-10", "0"),
            WARNING.replace("19 39", "99 39"),
            WARNING.replace("h264", "hevc"),
            WARNING.trim_end().into(),
        ] {
            assert_eq!(
                validate_decode(&input, true, COMPLETE.as_bytes(), bad.as_bytes(), true)
                    .unwrap_err()
                    .message,
                DECODE_ERROR
            );
        }
        let mut other = input;
        other.streams[0]["codec_name"] = json!("hevc");
        assert!(
            validate_decode(&other, true, COMPLETE.as_bytes(), WARNING.as_bytes(), true).is_err()
        );
    }

    #[test]
    fn explicit_retry_requires_success_and_complete_picture_progress() {
        let input = evidence();
        let check = |ok, report: &str| {
            validate_decode(&input, ok, report.as_bytes(), WARNING.as_bytes(), true)
        };
        assert!(check(false, COMPLETE).is_err());
        for bad in [
            COMPLETE.replace("end", "continue"),
            COMPLETE.replace("frame=250", "frame=0"),
            COMPLETE.replace("frame=250", "frame=249"),
            COMPLETE.replace("drop_frames=0", "drop_frames=1"),
            COMPLETE.replace("10000000", "9749999"),
            COMPLETE.replace("10000000", "N/A"),
            format!("{}progress=end\n", COMPLETE.replace("end", "continue")),
        ] {
            assert_eq!(check(true, &bad).unwrap_err().message, DECODE_ERROR);
        }
        assert!(check(true, &COMPLETE.replace("10000000", "9862000")).unwrap());
        let partial = COMPLETE.replace("10000000", "7000000");
        assert!(validate_decode(&input, true, partial.as_bytes(), b"", false).is_err());
        let mut offset = input;
        offset.duration_ms = 15_000;
        assert!(!validate_decode(&offset, true, COMPLETE.as_bytes(), b"", false).unwrap());
    }

    #[test]
    fn audio_or_cover_art_alone_cannot_be_a_recording() {
        let raw = json!({
            "format":{"format_name":"mov","duration":"10.0"},
            "streams":[{"codec_type":"audio"},{"codec_type":"video","disposition":{"attached_pic":1}}]
        });
        assert_eq!(
            parse_probe(&serde_json::to_vec(&raw).unwrap())
                .unwrap_err()
                .message,
            PROBE_ERROR
        );
    }
}
