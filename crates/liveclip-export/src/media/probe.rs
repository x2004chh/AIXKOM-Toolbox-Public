use crate::timeline::{Cut, bad_cut, source_tick, ticks_to_us};
use crate::work::{RunResult, Work, remove_scratch, storage};
use crate::{ErrorCode, ExportMedia, GapEvidence, MediaOrigin, TaskError, TaskResult, error};
use serde_json::Value;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

pub const LOCAL_FORMATS: &str = "mov,mpegts,matroska,webm";
pub const LONG_PHASE: Duration = Duration::from_secs(4 * 60 * 60);

#[derive(Debug, Clone, Copy)]
pub struct Track {
    pub index: u32,
    pub numerator: u32,
    pub denominator: u32,
}

impl Track {
    pub fn from_json(stream: &Value) -> Option<Self> {
        let index = number(&stream["index"])?;
        let (num, den) = stream["time_base"].as_str()?.split_once('/')?;
        let numerator = num.parse().ok()?;
        let denominator = den.parse().ok()?;
        if numerator == 0 || denominator == 0 {
            return None;
        }
        Some(Self {
            index,
            numerator,
            denominator,
        })
    }

    pub fn us(self, pts: i64) -> TaskResult<i64> {
        ticks_to_us(pts, self.numerator, self.denominator)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Frame {
    pub pts: i64,
    pub duration: Option<i64>,
    pub samples: Option<u64>,
}

pub struct Source {
    pub video: Track,
    pub audio: Option<(Track, u32)>,
    pub video_frames: Vec<Frame>,
    pub audio_frames: Vec<Frame>,
    pub width: u32,
    pub height: u32,
}

pub fn number<T: std::str::FromStr>(value: &Value) -> Option<T> {
    value
        .as_str()
        .map(str::parse)
        .unwrap_or_else(|| value.to_string().parse())
        .ok()
}

pub fn streams(info: &Value) -> TaskResult<&[Value]> {
    info["streams"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| bad_media("missing media streams"))
}

pub fn bad_media(reason: &str) -> TaskError {
    error(ErrorCode::VerificationFailed, reason)
}

fn decimal_us(text: &str) -> Option<i64> {
    let (integer, fraction) = text.split_once('.')?;
    if fraction.len() > 6 || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let extra: i64 = fraction.parse().ok()?;
    let whole = integer.parse::<i64>().ok()?.checked_mul(1_000_000)?;
    let scaled = extra * 10_i64.pow(6 - fraction.len() as u32);
    whole.checked_add(if integer.starts_with('-') {
        -scaled
    } else {
        scaled
    })
}

pub fn info(executable: &Path, input: &Path, work: &mut Work<'_>) -> RunResult<Value> {
    let mut command = Command::new(executable);
    command
        .args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            LOCAL_FORMATS,
            "-show_format",
            "-show_streams",
            "-of",
            "json",
        ])
        .arg(input);
    let out = work.run(
        &mut command,
        "media metadata probe",
        Duration::from_secs(30),
    )?;
    if !out.stderr.is_empty() {
        return Err(bad_media("media metadata probe reported errors").into());
    }
    serde_json::from_slice(&out.stdout)
        .map_err(|_| bad_media("invalid media probe response").into())
}

pub fn frames(
    executable: &Path,
    input: &Path,
    report: &Path,
    video_index: u32,
    audio_index: Option<u32>,
    work: &mut Work<'_>,
) -> RunResult<(Vec<Frame>, Vec<Frame>)> {
    remove_scratch(report)?;
    let mut command = Command::new(executable);
    command
        .args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            LOCAL_FORMATS,
            "-show_frames",
            "-show_entries",
            "frame=stream_index,best_effort_timestamp,duration,nb_samples",
            "-of",
            "compact=p=0",
        ])
        .arg("-o")
        .arg(report)
        .arg(input);
    let output = work.run(&mut command, "media frame probe", LONG_PHASE)?;
    if !output.stderr.is_empty() {
        return Err(bad_media("media frame probe reported decoding errors").into());
    }
    let mut video = Vec::new();
    let mut audio = Vec::new();
    {
        let reader = BufReader::new(File::open(report).map_err(storage)?);
        for line in reader.lines() {
            let line = line.map_err(storage)?;
            work.tick()?;
            let mut stream = None;
            let mut pts = None;
            let mut duration = None;
            let mut samples = None;
            for (key, item) in line.split('|').filter_map(|field| field.split_once('=')) {
                match key {
                    "stream_index" => stream = item.parse::<u32>().ok(),
                    "best_effort_timestamp" => pts = item.parse::<i64>().ok(),
                    "duration" => duration = item.parse::<i64>().ok().filter(|n| *n > 0),
                    "nb_samples" => samples = item.parse::<u64>().ok().filter(|n| *n > 0),
                    _ => {}
                }
            }
            let list = if stream == Some(video_index) {
                &mut video
            } else if stream.is_some() && stream == audio_index {
                &mut audio
            } else {
                continue;
            };
            list.push(Frame {
                pts: pts.ok_or_else(|| bad_media("selected frame has no timestamp"))?,
                duration,
                samples,
            });
        }
    }
    remove_scratch(report)?;
    Ok((video, audio))
}

pub fn source(
    executable: &Path,
    media: &ExportMedia<'_>,
    basis: &MediaOrigin,
    report: &Path,
    work: &mut Work<'_>,
) -> RunResult<Source> {
    if work.fingerprint(&media.readonly_path)?
        != (media.media.sha256.clone(), media.media.file_bytes)
    {
        return Err(bad_media("readonly media fingerprint changed").into());
    }
    let details = info(executable, &media.readonly_path, work)?;
    let all = streams(&details)?;
    let establish = all
        .iter()
        .find(|stream| number(&stream["index"]) == Some(basis.stream_index))
        .and_then(|stream| Track::from_json(stream).zip(number::<i64>(&stream["start_pts"])));
    let format_start = details["format"]["start_time"]
        .as_str()
        .and_then(decimal_us);
    let declared = ticks_to_us(basis.pts, basis.numerator, basis.denominator)?;
    if !establish.is_some_and(|(track, pts)| {
        i128::from(pts) * i128::from(track.numerator) * i128::from(basis.denominator)
            == i128::from(basis.pts) * i128::from(basis.numerator) * i128::from(track.denominator)
    }) || !format_start.is_some_and(|pts| pts.abs_diff(declared) <= 1)
    {
        return Err(bad_media("sealed container clock could not be verified").into());
    }
    let video_stream = all
        .iter()
        .filter(|stream| {
            stream["codec_type"] == "video" && stream["disposition"]["attached_pic"] != 1
        })
        .min_by_key(|stream| number::<u32>(&stream["index"]).unwrap_or(u32::MAX))
        .ok_or_else(|| bad_media("source has no display video track"))?;
    let video =
        Track::from_json(video_stream).ok_or_else(|| bad_media("video timebase missing"))?;
    let audio = all
        .iter()
        .filter(|stream| stream["codec_type"] == "audio")
        .min_by_key(|stream| {
            (
                stream["disposition"]["default"] != 1,
                number::<u32>(&stream["index"]).unwrap_or(u32::MAX),
            )
        })
        .map(|stream| {
            Track::from_json(stream)
                .zip(number::<u32>(&stream["sample_rate"]).filter(|rate| *rate > 0))
                .ok_or_else(|| bad_media("audio timebase or sample rate missing"))
        })
        .transpose()?;
    let (width, height) = geometry(video_stream)?;
    let (video_frames, audio_frames) = frames(
        executable,
        &media.readonly_path,
        report,
        video.index,
        audio.map(|(track, _)| track.index),
        work,
    )?;
    Ok(Source {
        video,
        audio,
        video_frames,
        audio_frames,
        width,
        height,
    })
}

fn geometry(stream: &Value) -> TaskResult<(u32, u32)> {
    let raw_width = number::<u32>(&stream["width"]).filter(|n| *n > 0);
    let height = number::<u32>(&stream["height"]).filter(|n| *n > 0);
    let (raw_width, height) = raw_width
        .zip(height)
        .ok_or_else(|| bad_media("invalid source dimensions"))?;
    let sar = stream["sample_aspect_ratio"]
        .as_str()
        .and_then(|s| s.split_once(':'))
        .and_then(|(a, b)| a.parse::<u32>().ok().zip(b.parse::<u32>().ok()))
        .filter(|(a, b)| *a > 0 && *b > 0)
        .unwrap_or((1, 1));
    let width = u32::try_from((u64::from(raw_width) * u64::from(sar.0)).div_ceil(u64::from(sar.1)))
        .map_err(|_| bad_media("invalid source display dimensions"))?;
    let rotation = stream["side_data_list"]
        .as_array()
        .and_then(|data| data.iter().find_map(|row| number::<i64>(&row["rotation"])))
        .unwrap_or(0)
        .rem_euclid(360);
    let (width, height) = match rotation {
        0 | 180 => (width, height),
        90 | 270 => (height, width),
        _ => return Err(bad_media("unsupported source rotation")),
    };
    if width > 8192 || height > 8192 {
        return Err(bad_media("source display dimensions exceed encoder limits"));
    }
    Ok((width.next_multiple_of(2), height.next_multiple_of(2)))
}

pub struct Bounds {
    pub video_start: i64,
    pub video_end: i64,
    pub start_us: i64,
    pub relative_pts: Vec<i64>,
    pub first_frame_offset_us: i64,
    pub audio: Option<AudioBounds>,
}

pub struct AudioBounds {
    pub track: Track,
    pub rate: u32,
    pub start_sample: i64,
    pub end_sample: i64,
    pub offset_us: i64,
}

pub fn bounds(
    index: usize,
    cut: &Cut<'_>,
    source: &Source,
    work: &mut Work<'_>,
) -> RunResult<Bounds> {
    let range = &cut.segment.source;
    if !gap_allows(&cut.source.gaps, range.start_ms, range.end_ms) {
        return Err(bad_cut(
            index,
            "recorded gap intersects the cut or gap ownership is unresolved",
        )
        .into());
    }
    let origin = cut.origin;
    let start_us = ticks_to_us(origin.pts, origin.numerator, origin.denominator)?
        .checked_add(
            i64::try_from(range.start_ms)
                .unwrap_or(i64::MAX)
                .saturating_mul(1000),
        )
        .ok_or_else(|| bad_cut(index, "source clock overflow"))?;
    let duration_us = i64::try_from(cut.duration_ms())
        .unwrap_or(i64::MAX)
        .saturating_mul(1000);
    let end_us = start_us
        .checked_add(duration_us)
        .ok_or_else(|| bad_cut(index, "source clock overflow"))?;
    if start_us.unsigned_abs() > (1_u64 << 52) || end_us.unsigned_abs() > (1_u64 << 52) {
        return Err(bad_cut(index, "source clock exceeds accurate filter range").into());
    }
    let video_start = source_tick(
        origin,
        range.start_ms,
        source.video.numerator,
        source.video.denominator,
    )?;
    let video_end = source_tick(
        origin,
        range.end_ms,
        source.video.numerator,
        source.video.denominator,
    )?;

    let mut relative_pts = Vec::new();
    let mut previous = None::<(i64, i64)>;
    for &frame in &source.video_frames {
        work.tick()?;
        let pts = source.video.us(frame.pts)?;
        let duration = frame
            .duration
            .map(|value| source.video.us(value))
            .transpose()?
            .unwrap_or(0);
        if let Some((prior, prior_duration)) = previous {
            let low = prior.min(pts);
            let high = prior.max(pts);
            if low < end_us
                && high >= start_us
                && (pts <= prior
                    || pts.saturating_sub(prior) > prior_duration.saturating_add(50_000))
            {
                return Err(bad_cut(index, "video PTS discontinuity in selected interval").into());
            }
        }
        previous = Some((pts, duration));
        if frame.pts >= video_start && frame.pts < video_end {
            relative_pts.push(pts - start_us);
        }
    }
    let first_frame_offset_us = *relative_pts
        .first()
        .ok_or_else(|| bad_cut(index, "interval has no display frame"))?;
    if first_frame_offset_us > 40_000 {
        return Err(bad_cut(
            index,
            "first display frame is too far from the approved cut",
        )
        .into());
    }
    let last = relative_pts.last().copied().unwrap_or_default();
    let tail_frame = source
        .video_frames
        .iter()
        .rev()
        .find(|frame| frame.pts >= video_start && frame.pts < video_end);
    let tail_duration = tail_frame
        .and_then(|frame| frame.duration)
        .map(|value| source.video.us(value))
        .transpose()?
        .unwrap_or(0);
    if duration_us - last > tail_duration + 50_000 {
        return Err(bad_cut(index, "video coverage ends before the approved out-point").into());
    }
    relative_pts[0] = 0;
    if relative_pts.windows(2).any(|pts| pts[0] >= pts[1]) {
        return Err(bad_cut(index, "video clock collapses at output timescale").into());
    }
    let audio = match source.audio {
        None => None,
        Some((track, rate)) => {
            audio_bounds(index, cut, source, track, rate, (start_us, end_us), work)?
        }
    };
    Ok(Bounds {
        video_start,
        video_end,
        start_us,
        relative_pts,
        first_frame_offset_us,
        audio,
    })
}

fn audio_bounds(
    index: usize,
    cut: &Cut<'_>,
    source: &Source,
    track: Track,
    rate: u32,
    interval: (i64, i64),
    work: &mut Work<'_>,
) -> RunResult<Option<AudioBounds>> {
    let (start_us, end_us) = interval;
    let mut coverage = None::<(i64, i64)>;
    let mut last = None::<(i64, i64)>;
    for &frame in &source.audio_frames {
        work.tick()?;
        let at = track.us(frame.pts)?;
        let count = frame
            .samples
            .ok_or_else(|| bad_cut(index, "audio frame has no sample count"))?;
        let len = ticks_to_us(
            i64::try_from(count).map_err(|_| bad_cut(index, "invalid audio frame size"))?,
            1,
            rate,
        )?;
        let until = at
            .checked_add(len)
            .ok_or_else(|| bad_cut(index, "audio clock overflow"))?;
        if let Some((previous_start, previous_end)) = last
            && previous_start.min(at) < end_us
            && previous_end.max(until) > start_us
            && (at <= previous_start || at.abs_diff(previous_end) > 2_000)
        {
            return Err(bad_cut(index, "audio PTS discontinuity in selected interval").into());
        }
        last = Some((at, until));
        if at < end_us && until > start_us {
            coverage = Some((coverage.map_or(at, |(first, _)| first), until));
        }
    }
    if source.audio_frames.is_empty() {
        return Err(bad_cut(index, "declared audio track could not be decoded").into());
    }
    let Some((first, last)) = coverage else {
        return Ok(None);
    };
    if first.saturating_sub(start_us) > 50_000 || end_us.saturating_sub(last) > 50_000 {
        return Err(bad_cut(index, "audio track is unexpectedly truncated").into());
    }
    let start_sample = source_tick(cut.origin, cut.segment.source.start_ms, 1, rate)?;
    let end_sample = source_tick(cut.origin, cut.segment.source.end_ms, 1, rate)?;
    Ok(Some(AudioBounds {
        track,
        rate,
        start_sample,
        end_sample,
        offset_us: first.saturating_sub(start_us).max(0),
    }))
}

fn gap_allows(evidence: &GapEvidence, start_ms: u64, end_ms: u64) -> bool {
    matches!(evidence, GapEvidence::Checked(gaps) if gaps.iter().all(|gap|
        gap.end_ms.is_none_or(|end| end >= gap.start_ms)
            && (gap.start_ms >= end_ms
                || gap.end_ms.is_some_and(|end| end <= start_ms || end == gap.start_ms))
    ))
}

#[cfg(test)]
mod gap_bound_tests {
    use super::*;

    #[test]
    fn half_open_cuts_can_touch_a_gap_but_cannot_cross_it() {
        let bounded = GapEvidence::Checked(vec![crate::SourceGap {
            start_ms: 100,
            end_ms: Some(200),
        }]);
        assert!(gap_allows(&bounded, 0, 100));
        assert!(gap_allows(&bounded, 200, 300));
        assert!(!gap_allows(&bounded, 0, 101));
        assert!(!gap_allows(&bounded, 199, 210));
        let open = GapEvidence::Checked(vec![crate::SourceGap {
            start_ms: 100,
            end_ms: None,
        }]);
        assert!(gap_allows(&open, 0, 100));
        assert!(!gap_allows(&open, 100, 101));
        assert!(!gap_allows(&GapEvidence::Unresolved, 0, 1));
    }
}
