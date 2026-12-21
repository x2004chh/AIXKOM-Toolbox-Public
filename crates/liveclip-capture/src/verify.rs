use crate::{CaptureWriterSession, error, staging::file_metadata, storage};
use liveclip_service::{
    CaptureSink, ClosedSegment, ContainerOrigin, ErrorCode, SegmentReceipt, TaskResult, TimeBase,
    VerifiedMedia,
};
use media_process::{Managed, Tools};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

pub(crate) fn media(
    tools: &Tools,
    path: &Path,
    id: String,
    heartbeat: &dyn Fn() -> TaskResult<()>,
    collect_packets: bool,
) -> TaskResult<(VerifiedMedia, Option<ContainerOrigin>, Option<i64>)> {
    media_with(tools, path, id, heartbeat, (None, collect_packets), run)
}

pub(crate) fn media_with_writer(
    tools: &Tools,
    path: &Path,
    id: String,
    heartbeat: &dyn Fn() -> TaskResult<()>,
    writer: &mut dyn CaptureWriterSession,
    collect_packets: bool,
) -> TaskResult<(VerifiedMedia, Option<ContainerOrigin>, Option<i64>)> {
    media_with(
        tools,
        path,
        id,
        heartbeat,
        (None, collect_packets),
        |command, heartbeat, timeout| {
            run_with(command, heartbeat, |command, check| {
                Ok(writer.run_command(command, timeout, check))
            })
        },
    )
}

pub(crate) fn media_from_held_file(
    tools: &Tools,
    path: &Path,
    id: String,
    file: &File,
) -> TaskResult<(VerifiedMedia, Option<ContainerOrigin>)> {
    media_with(tools, path, id, &|| Ok(()), (Some(file), false), run)
        .map(|(media, origin, _)| (media, origin))
}

fn media_with(
    tools: &Tools,
    path: &Path,
    id: String,
    heartbeat: &dyn Fn() -> TaskResult<()>,
    (held, collect_packets): (Option<&File>, bool),
    mut execute: impl FnMut(&mut Command, &dyn Fn() -> TaskResult<()>, Duration) -> TaskResult<Output>,
) -> TaskResult<(VerifiedMedia, Option<ContainerOrigin>, Option<i64>)> {
    if !tools.ffmpeg.is_absolute() || !tools.ffprobe.is_absolute() {
        return Err(error(
            ErrorCode::InvalidInput,
            "absolute media tool paths are required",
        ));
    }
    let file_bytes = match held {
        Some(file) => file.metadata().map_err(storage)?,
        None => file_metadata(path)?,
    }
    .len();
    let evidence = probe_with(tools, path, heartbeat, collect_packets, &mut execute)?;
    let streams = media_streams(&evidence)?;
    let duration_ms = evidence["format"]["duration"]
        .as_str()
        .and_then(|seconds| seconds.parse::<f64>().ok())
        .map(|seconds| (seconds * 1000.0).round())
        .filter(|millis| (1.0..=86_400_000.0).contains(millis))
        .ok_or_else(invalid_media)? as u64;
    let origin = container_origin(streams, &evidence["format"]);
    let last_pts = origin.and_then(|origin| {
        evidence["packets"]
            .as_array()?
            .iter()
            .filter(|packet| {
                packet["stream_index"].as_u64() == Some(u64::from(origin.stream_index))
            })
            .map(|packet| packet["pts"].as_i64())
            .try_fold(origin.pts, |last, pts| Some(last.max(pts?)))
            .filter(|last| *last > origin.pts)
    });
    let (first_pts, timebase) = origin.map_or((None, None), |origin| {
        (
            Some(origin.pts),
            Some(TimeBase {
                numerator: origin.numerator,
                denominator: origin.denominator,
            }),
        )
    });

    let mut decode = Command::new(&tools.ffmpeg);
    decode
        .args([
            "-v",
            "error",
            "-xerror",
            "-protocol_whitelist",
            "file",
            "-f",
            "mpegts",
            "-i",
        ])
        .arg(path)
        .args(["-map", "0:v?", "-map", "0:a?", "-f", "null", "-"]);
    execute(&mut decode, heartbeat, Duration::from_secs(120))?;
    let mut file = match held {
        Some(file) => file.try_clone(),
        None => File::open(path),
    }
    .map_err(storage)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0_u8; 1024 * 1024];
    let mut bytes = 0_u64;
    let mut pulse = Instant::now();
    loop {
        let read = file.read(&mut buffer).map_err(storage)?;
        if read == 0 {
            break;
        }
        bytes += read as u64;
        hash.update(&buffer[..read]);
        if pulse.elapsed() >= Duration::from_millis(250) {
            heartbeat()?;
            pulse = Instant::now();
        }
    }
    if bytes == 0 || bytes != file_bytes {
        return Err(invalid_media());
    }
    heartbeat()?;
    Ok((
        VerifiedMedia {
            media_id: id,
            sha256: format!("{:x}", hash.finalize()),
            file_bytes,
            duration_ms,
            streams: Value::Array(streams.to_vec()),
            first_pts,
            timebase,
            source_start_ms: None,
            source_time_basis: None,
        },
        origin,
        last_pts,
    ))
}

pub(crate) fn probe_origin(tools: &Tools, path: &Path) -> TaskResult<Option<ContainerOrigin>> {
    file_metadata(path)?;
    let evidence = probe(tools, path, &|| Ok(()))?;
    Ok(container_origin(
        media_streams(&evidence)?,
        &evidence["format"],
    ))
}

fn probe(tools: &Tools, path: &Path, heartbeat: &dyn Fn() -> TaskResult<()>) -> TaskResult<Value> {
    probe_with(tools, path, heartbeat, false, run)
}

fn probe_with(
    tools: &Tools,
    path: &Path,
    heartbeat: &dyn Fn() -> TaskResult<()>,
    collect_packets: bool,
    mut execute: impl FnMut(&mut Command, &dyn Fn() -> TaskResult<()>, Duration) -> TaskResult<Output>,
) -> TaskResult<Value> {
    if !tools.ffprobe.is_absolute() {
        return Err(error(
            ErrorCode::InvalidInput,
            "absolute media tool paths are required",
        ));
    }
    let mut probe = Command::new(&tools.ffprobe);
    probe.args([
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-f",
        "mpegts",
        "-show_format",
        "-show_streams",
    ]);
    if collect_packets {
        probe.args([
            "-show_packets",
            "-show_entries",
            "packet=stream_index,pts:stream:format",
        ]);
    }
    probe.args(["-of", "json"]).arg(path);
    let timeout = if collect_packets { 120 } else { 15 };
    let output = execute(&mut probe, heartbeat, Duration::from_secs(timeout))?;
    serde_json::from_slice(&output.stdout).map_err(|_| invalid_media())
}

fn media_streams(evidence: &Value) -> TaskResult<&[Value]> {
    evidence["streams"]
        .as_array()
        .filter(|streams| {
            streams
                .iter()
                .any(|stream| matches!(stream["codec_type"].as_str(), Some("video" | "audio")))
        })
        .map(Vec::as_slice)
        .ok_or_else(invalid_media)
}

pub(crate) fn seal(
    sink: &dyn CaptureSink,
    segment: &ClosedSegment,
    origin: Option<ContainerOrigin>,
) -> TaskResult<SegmentReceipt> {
    match origin {
        Some(origin) => sink.seal_segment_with_origin(segment, origin),
        None => sink.seal_segment_classified(segment),
    }
}

fn container_origin(streams: &[Value], format: &Value) -> Option<ContainerOrigin> {
    let reported_us = timestamp_us(format["start_time"].as_str()?)?;
    // ffprobe's MPEG-TS stream start_pts is an exact demuxer timestamp. The
    // format start is reported in AV_TIME_BASE units, independently of frame rate.
    let origin = streams.iter().filter_map(stream_origin).min_by(|a, b| {
        let a_scaled = i128::from(a.pts) * i128::from(a.numerator) * i128::from(b.denominator);
        let b_scaled = i128::from(b.pts) * i128::from(b.numerator) * i128::from(a.denominator);
        a_scaled
            .cmp(&b_scaled)
            .then(a.stream_index.cmp(&b.stream_index))
    })?;
    let scaled = i128::from(origin.pts) * i128::from(origin.numerator) * 1_000_000;
    let denominator = i128::from(origin.denominator);
    let rounded_us = (scaled.abs() + denominator / 2) / denominator * scaled.signum();
    // Reject a start which cannot be attributed to a stream with exact timing.
    // A rounded start from another stream without exact ticks is insufficient.
    if rounded_us != reported_us
        || streams.iter().any(|stream| {
            stream_origin(stream).is_none()
                && stream["start_time"]
                    .as_str()
                    .and_then(timestamp_us)
                    .is_some_and(|start| start <= reported_us)
        })
    {
        return None;
    }
    origin.checked_milliseconds()?;
    Some(origin)
}

fn stream_origin(stream: &Value) -> Option<ContainerOrigin> {
    let (numerator, denominator) = stream["time_base"].as_str()?.split_once('/')?;
    let origin = ContainerOrigin {
        stream_index: stream["index"].as_u64()?.try_into().ok()?,
        pts: stream["start_pts"].as_i64()?,
        numerator: numerator.parse().ok()?,
        denominator: denominator.parse().ok()?,
    };
    (origin.numerator != 0 && origin.denominator != 0).then_some(origin)
}

fn timestamp_us(value: &str) -> Option<i128> {
    let (sign, value) = value
        .strip_prefix('-')
        .map_or((1, value), |value| (-1, value));
    let (whole, fraction) = value.split_once('.')?;
    if whole.is_empty()
        || fraction.is_empty()
        || fraction.len() > 6
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let seconds: i64 = whole.parse().ok()?;
    let fraction_us = fraction.parse::<i128>().ok()? * 10_i128.pow(6 - fraction.len() as u32);
    Some(sign * (i128::from(seconds) * 1_000_000 + fraction_us))
}

fn run(
    command: &mut Command,
    heartbeat: &dyn Fn() -> TaskResult<()>,
    timeout: Duration,
) -> TaskResult<Output> {
    run_with(command, heartbeat, |command, check| {
        Ok(Managed::spawn(command)
            .map_err(|_| {
                error(
                    ErrorCode::CapabilityUnavailable,
                    "media tool failed to start in its Job",
                )
            })?
            .finish_checked(timeout, check))
    })
}

fn run_with(
    command: &mut Command,
    heartbeat: &dyn Fn() -> TaskResult<()>,
    exec: impl FnOnce(
        &mut Command,
        &mut dyn FnMut() -> io::Result<()>,
    ) -> TaskResult<io::Result<Output>>,
) -> TaskResult<Output> {
    heartbeat()?;
    let mut pulse = Instant::now();
    let mut failure = None;
    let output = exec(command, &mut || {
        if pulse.elapsed() >= Duration::from_millis(250) {
            pulse = Instant::now();
            if let Err(problem) = heartbeat() {
                failure = Some(problem);
                return Err(io::Error::other("capture lease unavailable"));
            }
        }
        Ok(())
    })?;
    if let Some(problem) = failure {
        return Err(problem);
    }
    output
        .ok()
        .filter(|output| output.status.success())
        .ok_or_else(invalid_media)
}

fn invalid_media() -> liveclip_service::TaskError {
    error(
        ErrorCode::VerificationFailed,
        "closed capture segment failed media verification",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use liveclip_service::{Checkpoint, CheckpointDecision, GapObservation, JobControl, StopMode};
    use serde_json::json;

    struct ClassifiedOnly;
    impl JobControl for ClassifiedOnly {
        fn heartbeat(&self) -> TaskResult<()> {
            Ok(())
        }
        fn checkpoint(&self, _: &Checkpoint) -> TaskResult<CheckpointDecision> {
            unreachable!()
        }
    }
    impl CaptureSink for ClassifiedOnly {
        fn stop_mode(&self) -> TaskResult<Option<StopMode>> {
            unreachable!()
        }
        fn mark_write(&self) -> TaskResult<()> {
            unreachable!()
        }
        fn report_gap(&self, _: &GapObservation) -> TaskResult<()> {
            unreachable!()
        }
        fn seal_segment(&self, _: &ClosedSegment) -> TaskResult<SegmentReceipt> {
            panic!("unclassified seal used")
        }
        fn seal_segment_with_origin(
            &self,
            _: &ClosedSegment,
            _: ContainerOrigin,
        ) -> TaskResult<SegmentReceipt> {
            panic!("origin must remain unknown")
        }
        fn seal_segment_classified(&self, segment: &ClosedSegment) -> TaskResult<SegmentReceipt> {
            assert!(segment.media.first_pts.is_none() && segment.media.timebase.is_none());
            Ok(SegmentReceipt {
                media_id: segment.media.media_id.clone(),
                downstream: Vec::new(),
            })
        }
    }

    #[test]
    fn unattributable_start_is_sealed_without_origin() {
        let streams = json!([
            {"index": 0, "start_pts": 270000, "time_base": "1/90000"},
            {"index": 1, "start_time": "2.000000", "time_base": "1/90000"}
        ]);
        let origin = container_origin(
            streams.as_array().unwrap(),
            &json!({"start_time": "2.000000"}),
        );
        assert!(origin.is_none());
        let receipt = seal(
            &ClassifiedOnly,
            &ClosedSegment {
                segment: 0,
                staged_relative_path: "fixture.ready.ts".into(),
                destination_relative_path: "fixture.ts".into(),
                media: VerifiedMedia {
                    media_id: "test-segment".into(),
                    sha256: "fixture".into(),
                    file_bytes: 188,
                    duration_ms: 500,
                    streams,
                    first_pts: None,
                    timebase: None,
                    source_start_ms: None,
                    source_time_basis: None,
                },
            },
            origin,
        )
        .unwrap();
        assert_eq!(receipt.media_id, "test-segment");
    }

    #[test]
    fn origin_compares_exact_rationals_and_accepts_a_negative_fractional_second() {
        let evidence = json!([
            {"index": 2, "start_pts": -250, "time_base": "1/1000"},
            {"index": 1, "start_pts": -11, "time_base": "1/40"}
        ]);
        let streams = evidence.as_array().unwrap();
        assert_eq!(
            container_origin(streams, &json!({"start_time": "-0.275000"})),
            Some(ContainerOrigin {
                stream_index: 1,
                pts: -11,
                numerator: 1,
                denominator: 40
            })
        );
        assert!(container_origin(streams, &json!({"start_time": "-0.250000"})).is_none());
        assert!(container_origin(streams, &json!({})).is_none());
    }
}
