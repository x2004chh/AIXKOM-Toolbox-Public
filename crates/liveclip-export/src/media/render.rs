use super::probe::{self, LOCAL_FORMATS, LONG_PHASE, Source, Track, bad_media, number, streams};
use crate::timeline::{Aspect, Cut, SAMPLE_RATE, Timeline, bad_cut};
use crate::work::{Interruption, RunResult, Work, create_file, remove_scratch, storage, sync_file};
use crate::{ErrorCode, TaskResult, error};
use media_process::Tools;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Layout {
    width: u32,
    height: u32,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Chunk {
    pub evidence: Value,
    video_name: String,
    pcm_name: String,
    video_fingerprint: (String, u64),
    pcm_fingerprint: (String, u64),
    relative_pts: Vec<i64>,
    duration_ms: u64,
    layout: Layout,
    tools: Value,
}

pub struct Renderer<'a> {
    tools: &'a Tools,
    scratch: &'a Path,
    aspect: Aspect,
}

impl<'a> Renderer<'a> {
    pub fn new(tools: &'a Tools, scratch: &'a Path, aspect: Aspect) -> Self {
        Self {
            tools,
            scratch,
            aspect,
        }
    }

    pub fn version(&self, work: &mut Work<'_>) -> RunResult<Value> {
        let mut versions = Vec::new();
        for executable in [&self.tools.ffmpeg, &self.tools.ffprobe] {
            let out = work.run(
                Command::new(executable).arg("-version"),
                "media tool version",
                Duration::from_secs(15),
            )?;
            let text = std::str::from_utf8(&out.stdout)
                .map_err(|_| bad_media("invalid media tool version"))?;
            let version = text
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(2))
                .filter(|value| !value.is_empty() && value.len() < 100)
                .ok_or_else(|| bad_media("missing media tool version"))?;
            versions.push(json!({"version": version, "sha256": work.fingerprint(executable)?.0}));
        }
        Ok(json!({"ffmpeg": versions[0], "ffprobe": versions[1]}))
    }

    pub fn inspect_sources(
        &mut self,
        timeline: &Timeline<'_>,
        work: &mut Work<'_>,
    ) -> RunResult<BTreeMap<String, Source>> {
        let mut sources = BTreeMap::new();
        let report = self.scratch.join("source-frames.txt");
        for (index, cut) in timeline.cuts.iter().enumerate() {
            let id = &cut.source.media.media_id;
            if !sources.contains_key(id) {
                let inspected =
                    probe::source(&self.tools.ffprobe, cut.source, cut.origin, &report, work);
                let source = match inspected {
                    Err(Interruption::Failure(problem))
                        if problem.code == ErrorCode::VerificationFailed =>
                    {
                        return Err(bad_cut(index, &problem.message).into());
                    }
                    result => result?,
                };
                sources.insert(id.clone(), source);
            }
        }
        Ok(sources)
    }

    pub fn layout(
        &self,
        timeline: &Timeline<'_>,
        sources: &BTreeMap<String, Source>,
    ) -> TaskResult<Layout> {
        match self.aspect {
            Aspect::Portrait => Ok(Layout {
                width: 1080,
                height: 1920,
            }),
            Aspect::Original => {
                let source = sources
                    .get(&timeline.cuts[0].source.media.media_id)
                    .ok_or_else(|| bad_media("missing export layout source"))?;
                Ok(Layout {
                    width: source.width,
                    height: source.height,
                })
            }
        }
    }

    pub fn segment(
        &self,
        index: usize,
        cut: &Cut<'_>,
        source: &Source,
        layout: Layout,
        tools: &Value,
        work: &mut Work<'_>,
    ) -> RunResult<Chunk> {
        let bounds = probe::bounds(index, cut, source, work)?;
        let video_name = format!("segment-{index:06}.mp4");
        let pcm_name = format!("segment-{index:06}.pcm");
        let marker = self.scratch.join(format!("segment-{index:06}.json"));
        let video_path = self.scratch.join(&video_name);
        let pcm_path = self.scratch.join(&pcm_name);
        let audio_mode = match (&bounds.audio, source.audio) {
            (Some(_), _) => "original",
            (None, Some(_)) => "silence_no_samples",
            (None, None) => "silence_no_track",
        };
        let evidence = json!({
            "segment": index + 1, "media_id": cut.segment.media_id, "sha256": cut.segment.media_sha256,
            "source": cut.segment.source, "video_track": source.video.index,
            "video_timebase": [source.video.numerator, source.video.denominator],
            "first_frame_offset_us": bounds.first_frame_offset_us,
            "retained_video_frames": bounds.relative_pts.len(), "audio_mode": audio_mode,
            "audio_track": source.audio.map(|(track,_)| track.index),
            "audio_timebase": source.audio.map(|(track,_)| [track.numerator,track.denominator]),
            "audio_offset_us": bounds.audio.as_ref().map(|audio| audio.offset_us), "audio_samples": cut.samples(),
        });
        if work.can_reuse(index) {
            let available = read_chunk(&marker)?;
            if let Some(chunk) = available
                && chunk.video_name == video_name
                && chunk.pcm_name == pcm_name
                && chunk.evidence == evidence
                && chunk.layout == layout
                && chunk.duration_ms == cut.duration_ms()
                && &chunk.tools == tools
                && chunk.relative_pts == bounds.relative_pts
                && fingerprint_matches(work, &video_path, &chunk.video_fingerprint)?
                && fingerprint_matches(work, &pcm_path, &chunk.pcm_fingerprint)?
            {
                return Ok(chunk);
            }
            work.rewind(index)?;
        }
        for path in [&marker, &video_path, &pcm_path] {
            remove_scratch(path)?;
        }
        let filter = format!(
            "trim=start_pts={}:end_pts={},settb=1/1000000,setpts=if(eq(N\\,0)\\,0\\,PTS-({})),scale={}:{}:force_original_aspect_ratio=decrease:force_divisible_by=2:reset_sar=1,pad={}:{}:(ow-iw)/2:(oh-ih)/2,setsar=1,format=yuv420p",
            bounds.video_start,
            bounds.video_end,
            bounds.start_us,
            layout.width,
            layout.height,
            layout.width,
            layout.height,
        );
        let mut video = self.ffmpeg(work);
        local_input(&mut video, &cut.source.readonly_path);
        video
            .args([
                "-map",
                &format!("0:{}", source.video.index),
                "-an",
                "-sn",
                "-dn",
                "-vf",
                &filter,
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-crf",
                "20",
                "-profile:v",
                "high",
                "-maxrate",
                "16M",
                "-bufsize",
                "32M",
                "-threads:v",
                "2",
                "-bf",
                "0",
                "-fps_mode",
                "passthrough",
                "-enc_time_base",
                "1:1000000",
                "-video_track_timescale",
                "1000000",
                "-map_metadata",
                "-1",
                "-map_chapters",
                "-1",
                "-f",
                "mp4",
            ])
            .arg(&video_path);
        run_clean(work, &mut video, "export segment video encoding")?;
        sync_file(&video_path)?;
        let details = probe::info(&self.tools.ffprobe, &video_path, work)?;
        verify_video_stream(single_stream(&details, "video")?, layout)?;

        if let Some(audio) = bounds.audio {
            let filter = format!(
                "asettb=1/{},atrim=start_pts={}:end_pts={},asetpts=PTS-({}),aresample=48000:async=1:first_pts=0,apad,atrim=end_sample={}",
                audio.rate,
                audio.start_sample,
                audio.end_sample,
                audio.start_sample,
                cut.samples()
            );
            let mut command = self.ffmpeg(work);
            local_input(&mut command, &cut.source.readonly_path);
            command
                .args([
                    "-map",
                    &format!("0:{}", audio.track.index),
                    "-vn",
                    "-sn",
                    "-dn",
                    "-af",
                    &filter,
                    "-c:a",
                    "pcm_s16le",
                    "-ar",
                    "48000",
                    "-ac",
                    "2",
                    "-f",
                    "s16le",
                ])
                .arg(&pcm_path);
            run_clean(work, &mut command, "export segment audio encoding")?;
        } else {
            let silence = create_file(&pcm_path)?;
            let sized = silence.set_len(cut.samples() * 4).map_err(storage);
            // The ordinary path retains its existing reopen and sync below.
            if work.has_controlled_host_writes() {
                let synced = work.sync_host_file(&silence, sized.is_ok());
                sized.and(synced)?;
            } else {
                sized?;
            }
        }
        sync_file(&pcm_path)?;
        let pcm_fingerprint = work.fingerprint(&pcm_path)?;
        if pcm_fingerprint.1 != cut.samples() * 4 {
            return Err(bad_cut(index, "PCM length differs from the approved sample count").into());
        }
        let chunk = Chunk {
            evidence,
            video_name,
            pcm_name,
            pcm_fingerprint,
            relative_pts: bounds.relative_pts,
            duration_ms: cut.duration_ms(),
            layout,
            tools: tools.clone(),
            video_fingerprint: work.fingerprint(&video_path)?,
        };
        let serialized = serde_json::to_vec(&chunk)
            .map_err(|_| bad_media("could not encode checkpoint evidence"))?;
        work.write_host_file(&marker, &serialized)?;
        Ok(chunk)
    }

    fn ffmpeg(&self, work: &Work<'_>) -> Command {
        let mut command = Command::new(&self.tools.ffmpeg);
        command.arg("-hide_banner");
        if !work.interactive_stdin() {
            command.arg("-nostdin");
        }
        command.args(["-n", "-v", "error", "-xerror", "-filter_threads", "1"]);
        command
    }

    pub fn assemble(
        &self,
        chunks: &[Chunk],
        layout: Layout,
        duration_ms: u64,
        destination: &Path,
        work: &mut Work<'_>,
    ) -> RunResult<Value> {
        let list = self.scratch.join("assemble.ffconcat");
        // The concat demuxer resolves each relative `file` entry against the path it was given
        // for the list and cannot do that from a verbatim (`\\?\`) one, which is what the host
        // hands out. Only the list argument is renamed; the list itself is written as is.
        let list_argument = if cfg!(windows) {
            concat_list_argument(&list)?
        } else {
            list.clone()
        };
        let pcm = self.scratch.join("assemble.pcm");
        let report = self.scratch.join("output-frames.txt");
        for path in [&list, &pcm, &report] {
            remove_scratch(path)?;
        }
        let mut concat = String::from("ffconcat version 1.0\n");
        let mut audio = create_file(&pcm)?;
        let mut pts = Vec::new();
        let mut offset = 0_i64;
        let assembled = (|| -> RunResult<()> {
            for chunk in chunks {
                writeln!(
                    concat,
                    "file {}\nduration {}.{:03}",
                    chunk.video_name,
                    chunk.duration_ms / 1000,
                    chunk.duration_ms % 1000
                )
                .map_err(|_| bad_media("could not build export concat list"))?;
                work.append(&mut audio, &self.scratch.join(&chunk.pcm_name))?;
                for at in &chunk.relative_pts {
                    pts.push(offset + at);
                    work.tick()?;
                }
                offset += i64::try_from(chunk.duration_ms)
                    .map_err(|_| bad_media("export duration overflow"))?
                    * 1000;
            }
            Ok(())
        })();
        let synced = work.sync_host_file(&audio, assembled.is_ok());
        assembled?;
        synced?;
        if audio.metadata().map_err(storage)?.len() != duration_ms * (SAMPLE_RATE / 1000) * 4 {
            return Err(bad_media("joined PCM length differs from the timeline").into());
        }
        drop(audio);
        work.write_host_file(&list, concat.as_bytes())?;
        let last = pts
            .last()
            .ok_or_else(|| bad_media("missing rendered video frames"))?;
        let mux_duration = offset - last;
        let bsf = format!(
            "setts=duration=if(eq(N\\,{})\\,{}\\,DURATION):time_base=1/1000000:prescale=1",
            pts.len() - 1,
            mux_duration
        );
        let mut command = self.ffmpeg(work);
        command
            .args([
                "-f",
                "concat",
                "-safe",
                "1",
                "-protocol_whitelist",
                "file",
                "-i",
            ])
            .arg(&list_argument)
            .args([
                "-f",
                "s16le",
                "-ar",
                "48000",
                "-ac",
                "2",
                "-protocol_whitelist",
                "file",
                "-i",
            ])
            .arg(&pcm)
            .args([
                "-map",
                "0:v:0",
                "-map",
                "1:a:0",
                "-c:v",
                "copy",
                "-bsf:v",
                &bsf,
                "-c:a",
                "aac",
                "-b:a",
                "192k",
                "-video_track_timescale",
                "1000000",
                "-use_editlist",
                "1",
                "-movflags",
                "+faststart",
                "-map_metadata",
                "-1",
                "-map_chapters",
                "-1",
                "-f",
                "mp4",
            ])
            .arg(destination);
        run_clean(work, &mut command, "export video and audio mux")?;
        let verification = self.verify(destination, &report, layout, duration_ms, &pts, work)?;
        for path in [&list, &pcm] {
            remove_scratch(path)?;
        }
        Ok(verification)
    }

    fn verify(
        &self,
        destination: &Path,
        report: &Path,
        layout: Layout,
        duration_ms: u64,
        expected: &[i64],
        work: &mut Work<'_>,
    ) -> RunResult<Value> {
        let info = probe::info(&self.tools.ffprobe, destination, work)?;
        let tracks = streams(&info)?;
        if tracks.len() != 2
            || !info["format"]["format_name"]
                .as_str()
                .is_some_and(|names| names.split(',').any(|name| name == "mp4"))
        {
            return Err(bad_media("export MP4 has unexpected container or streams").into());
        }
        let video_json = single_stream(&info, "video")?;
        let audio_json = single_stream(&info, "audio")?;
        let video = verify_video_stream(video_json, layout)?;
        let audio =
            Track::from_json(audio_json).ok_or_else(|| bad_media("export AAC clock missing"))?;
        let total =
            i64::try_from(duration_ms).map_err(|_| bad_media("export duration overflow"))? * 1000;
        if audio_json["codec_name"] != "aac"
            || audio_json["sample_rate"] != "48000"
            || audio_json["channels"] != 2
        {
            return Err(bad_media("export MP4 audio is not 48 kHz stereo AAC").into());
        }
        let video_duration = verify_duration(video_json, video, total, 1)?;
        let audio_duration = verify_duration(audio_json, audio, total, 21)?;
        let (video_frames, audio_frames) = probe::frames(
            &self.tools.ffprobe,
            destination,
            report,
            video.index,
            Some(audio.index),
            work,
        )?;
        if video_frames.len() != expected.len() {
            return Err(bad_media("decoded export frame count differs from the cut map").into());
        }
        for (frame, &at) in video_frames.iter().zip(expected) {
            if video.us(frame.pts)?.abs_diff(at) > 1 {
                return Err(bad_media("decoded export video PTS differs from the cut map").into());
            }
        }
        let audio_first = audio_frames
            .first()
            .ok_or_else(|| bad_media("export AAC did not decode"))?;
        let audio_last = audio_frames
            .last()
            .ok_or_else(|| bad_media("export AAC did not decode"))?;
        if audio.us(audio_first.pts)?.abs_diff(0) > 21 || audio.us(audio_last.pts)? >= total {
            return Err(bad_media("decoded AAC timeline differs from the approved span").into());
        }
        let mut decoded_end = 0_i64;
        for frame in &audio_frames {
            work.tick()?;
            let at = audio.us(frame.pts)?;
            let count = frame
                .samples
                .and_then(|samples| i64::try_from(samples).ok())
                .filter(|samples| (1..=1024).contains(samples))
                .ok_or_else(|| bad_media("invalid decoded AAC sample count"))?;
            if at.abs_diff(decoded_end) > 21 {
                return Err(bad_media("decoded AAC has a timestamp discontinuity").into());
            }
            decoded_end = at + crate::timeline::ticks_to_us(count, 1, 48_000)?;
        }
        if decoded_end < total - 21 || decoded_end > total + 21_334 {
            return Err(bad_media("decoded AAC does not cover the approved duration").into());
        }
        let mut decode = self.ffmpeg(work);
        local_input(&mut decode, destination);
        decode.args([
            "-map",
            &format!("0:{}", video.index),
            "-map",
            &format!("0:{}", audio.index),
            "-fps_mode",
            "passthrough",
            "-enc_time_base:v",
            "1:1000000",
            "-f",
            "null",
            "-",
        ]);
        run_clean(work, &mut decode, "complete export decode")?;
        Ok(json!({
            "container": "mp4", "video_codec": "h264", "audio_codec": "aac",
            "width": layout.width, "height": layout.height, "sample_rate": SAMPLE_RATE,
            "audio_channels": 2, "duration_ms": duration_ms, "video_duration_us": video_duration,
            "audio_duration_us": audio_duration, "decoded_video_frames": video_frames.len(),
            "decoded_audio_frames": audio_frames.len(), "full_decode": true,
        }))
    }
}

const VERBATIM: &str = r"\\?\";
const VERBATIM_UNC: &str = r"\\?\UNC\";
/// Win32 device names a plain path segment must not carry, with or without an extension.
const RESERVED_NAMES: [&str; 30] = [
    "CON",
    "PRN",
    "AUX",
    "NUL",
    "CONIN$",
    "CONOUT$",
    "COM1",
    "COM2",
    "COM3",
    "COM4",
    "COM5",
    "COM6",
    "COM7",
    "COM8",
    "COM9",
    "COM\u{b9}",
    "COM\u{b2}",
    "COM\u{b3}",
    "LPT1",
    "LPT2",
    "LPT3",
    "LPT4",
    "LPT5",
    "LPT6",
    "LPT7",
    "LPT8",
    "LPT9",
    "LPT\u{b9}",
    "LPT\u{b2}",
    "LPT\u{b3}",
];

fn unnamed<T>() -> TaskResult<T> {
    Err(error(
        ErrorCode::StorageUnavailable,
        "export scratch path cannot be named to the media tool",
    ))
}

/// The concat list argument for a scratch list path. A verbatim drive (`\\?\X:\…`) or UNC
/// (`\\?\UNC\srv\share\…`) path becomes its plain Win32 form, which FFmpeg extends again
/// itself when it opens a long path; a plain absolute path passes as is. Anything else is
/// refused: other verbatim forms, relative paths, and paths that Win32 normalization would
/// change once the prefix is gone.
fn concat_list_argument(path: &Path) -> TaskResult<PathBuf> {
    let Some(text) = path.to_str() else {
        return unnamed();
    };
    let plain = if let Some(rest) = text.strip_prefix(VERBATIM_UNC) {
        stable_segments(rest, 2)?;
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(VERBATIM) {
        let Some(tail) = drive_tail(rest) else {
            return unnamed();
        };
        stable_segments(tail, 1)?;
        rest.to_owned()
    } else if drive_tail(text).is_some() || plain_unc(text) {
        return Ok(path.to_path_buf());
    } else {
        return unnamed();
    };
    let restored = match plain.strip_prefix(r"\\") {
        Some(rest) => format!("{VERBATIM_UNC}{rest}"),
        None => format!("{VERBATIM}{plain}"),
    };
    if restored != text {
        return unnamed();
    }
    Ok(PathBuf::from(plain))
}

/// The part after `X:\` of a drive-absolute path with at least one segment.
fn drive_tail(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    (bytes.len() > 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\')
        .then(|| &text[3..])
}

/// `\\server\share…`, but not the `\\.\` or `\\?\` namespaces.
fn plain_unc(text: &str) -> bool {
    text.strip_prefix(r"\\").is_some_and(|rest| {
        let mut parts = rest.split('\\');
        matches!((parts.next(), parts.next()), (Some(server), Some(share))
            if !server.is_empty() && !share.is_empty() && server != "." && server != "?")
    })
}

/// Every segment keeps its meaning once Win32 normalization applies to it.
fn stable_segments(tail: &str, minimum: usize) -> TaskResult<()> {
    let mut count = 0;
    for segment in tail.split('\\') {
        count += 1;
        let stem = segment
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end_matches(' ');
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.ends_with(['.', ' '])
            || segment.contains(['/', '?', '*'])
            || RESERVED_NAMES
                .iter()
                .any(|name| stem.eq_ignore_ascii_case(name))
        {
            return unnamed();
        }
    }
    if count < minimum {
        return unnamed();
    }
    Ok(())
}

fn local_input(command: &mut Command, path: &Path) {
    command
        .args([
            "-copyts",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            LOCAL_FORMATS,
            "-i",
        ])
        .arg(path);
}

fn run_clean(work: &mut Work<'_>, command: &mut Command, phase: &str) -> RunResult<()> {
    let output = work.run(command, phase, LONG_PHASE)?;
    if !output.stderr.is_empty() {
        return Err(bad_media(&format!("{phase} reported media errors")).into());
    }
    Ok(())
}

fn single_stream<'a>(info: &'a Value, kind: &str) -> TaskResult<&'a Value> {
    let mut matches = streams(info)?
        .iter()
        .filter(|stream| stream["codec_type"] == kind);
    let stream = matches
        .next()
        .ok_or_else(|| bad_media("export stream missing"))?;
    if matches.next().is_some() {
        return Err(bad_media("export has duplicate streams"));
    }
    Ok(stream)
}

fn verify_video_stream(stream: &Value, layout: Layout) -> TaskResult<Track> {
    if stream["codec_name"] != "h264"
        || stream["pix_fmt"] != "yuv420p"
        || stream["width"] != layout.width
        || stream["height"] != layout.height
        || stream["sample_aspect_ratio"] != "1:1"
    {
        return Err(bad_media(
            "export H.264 format or display geometry differs from the plan",
        ));
    }
    Track::from_json(stream)
        .filter(|track| track.numerator == 1 && track.denominator == 1_000_000)
        .ok_or_else(|| bad_media("export video timebase is not one microsecond"))
}

fn verify_duration(stream: &Value, track: Track, total: i64, tolerance: u64) -> TaskResult<i64> {
    let start = number::<i64>(&stream["start_pts"])
        .ok_or_else(|| bad_media("export stream start missing"))?;
    let length = number::<i64>(&stream["duration_ts"])
        .ok_or_else(|| bad_media("export stream duration missing"))?;
    let duration = track.us(length)?;
    if track.us(start)?.abs_diff(0) > tolerance || duration.abs_diff(total) > tolerance {
        return Err(error(
            ErrorCode::VerificationFailed,
            format!(
                "export stream {} duration differs from the cut map ({duration} vs {total} us, start {start})",
                track.index
            ),
        ));
    }
    Ok(duration)
}

fn read_chunk(path: &Path) -> TaskResult<Option<Chunk>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => {
            let bytes = fs::read(path).map_err(storage)?;
            Ok(serde_json::from_slice(&bytes).ok())
        }
        Ok(_) => Err(error(
            ErrorCode::PublicationConflict,
            "export checkpoint file is occupied",
        )),
        Err(problem) if problem.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(problem) => Err(storage(problem)),
    }
}

fn fingerprint_matches(
    work: &mut Work<'_>,
    path: &Path,
    expected: &(String, u64),
) -> RunResult<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(work.fingerprint(path)? == *expected),
        Ok(_) => Err(error(
            ErrorCode::PublicationConflict,
            "export checkpoint file is occupied",
        )
        .into()),
        Err(problem) if problem.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(problem) => Err(storage(problem).into()),
    }
}

#[cfg(test)]
mod concat_list_tests {
    use super::*;

    fn argument(text: &str) -> TaskResult<String> {
        concat_list_argument(Path::new(text)).map(|path| path.to_str().unwrap().to_owned())
    }

    fn refused(text: &str) {
        let refusal = argument(text).expect_err(text);
        assert_eq!(refusal.code, ErrorCode::StorageUnavailable, "{text}");
        assert_eq!(
            refusal.message, "export scratch path cannot be named to the media tool",
            "{text}"
        );
    }

    #[test]
    fn verbatim_drive_and_unc_paths_become_their_plain_form() {
        let cases = [
            (
                r"\\?\C:\数据 根\中文路径和空格 export\assemble.ffconcat",
                r"C:\数据 根\中文路径和空格 export\assemble.ffconcat",
            ),
            (
                r"\\?\e:\scratch\assemble.ffconcat",
                r"e:\scratch\assemble.ffconcat",
            ),
            (
                r"\\?\UNC\server\share\scratch\assemble.ffconcat",
                r"\\server\share\scratch\assemble.ffconcat",
            ),
        ];
        for (verbatim, plain) in cases {
            assert_eq!(argument(verbatim).unwrap(), plain);
        }
    }

    #[test]
    fn plain_absolute_paths_pass_unchanged() {
        for plain in [
            r"C:\Users\a\.tmpX1\scratch once\assemble.ffconcat",
            r"\\server\share\scratch\assemble.ffconcat",
        ] {
            assert_eq!(argument(plain).unwrap(), plain);
        }
    }

    #[test]
    fn other_verbatim_forms_and_relative_paths_are_refused() {
        for text in [
            r"\\?\Volume{0b7c1e2a-0000-0000-0000-100000000000}\scratch\assemble.ffconcat",
            r"\\?\GLOBALROOT\Device\HarddiskVolume3\scratch\assemble.ffconcat",
            r"\\?\unc\server\share\assemble.ffconcat",
            r"\\?\UNC\server",
            r"\\?\C:\",
            r"\\?\C:assemble.ffconcat",
            r"\\?\",
            "assemble.ffconcat",
            r"scratch\assemble.ffconcat",
            r"\scratch\assemble.ffconcat",
            r"C:scratch\assemble.ffconcat",
            r"\\.\C:\scratch\assemble.ffconcat",
            r"\\?\\server\share\assemble.ffconcat",
        ] {
            refused(text);
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_path_that_is_not_unicode_is_refused() {
        use std::os::windows::ffi::OsStringExt;
        let mut wide: Vec<u16> = r"\\?\C:\scratch\".encode_utf16().collect();
        wide.push(0xd800);
        let path = PathBuf::from(std::ffi::OsString::from_wide(&wide));
        let refusal = concat_list_argument(&path).unwrap_err();
        assert_eq!(refusal.code, ErrorCode::StorageUnavailable);
    }

    #[test]
    fn segments_that_win32_normalization_would_change_are_refused() {
        for text in [
            r"\\?\C:\scratch.\assemble.ffconcat",
            r"\\?\C:\scratch \assemble.ffconcat",
            r"\\?\C:\scratch\assemble.ffconcat.",
            r"\\?\C:\scratch\.\assemble.ffconcat",
            r"\\?\C:\scratch\..\assemble.ffconcat",
            r"\\?\C:\scratch/inner\assemble.ffconcat",
            r"\\?\C:\scratch\\assemble.ffconcat",
            r"\\?\C:\scratch\",
            r"\\?\C:\scr?tch\assemble.ffconcat",
            r"\\?\C:\scr*tch\assemble.ffconcat",
            r"\\?\UNC\server\share.\assemble.ffconcat",
            r"\\?\UNC\server\share\..\assemble.ffconcat",
            r"\\?\UNC\.\share\assemble.ffconcat",
        ] {
            refused(text);
        }
    }

    #[test]
    fn reserved_device_names_are_refused_in_any_case_and_with_extensions() {
        for name in [
            "CON",
            "prn",
            "Aux",
            "nul",
            "CONIN$",
            "conout$",
            "COM1",
            "com9",
            "LPT1",
            "lpt9",
            "COM\u{b9}",
            "lpt\u{b3}",
            "nul.txt",
            "Con.tar.gz",
            "CON .txt",
            "aux.",
        ] {
            refused(&format!(r"\\?\C:\scratch\{name}\assemble.ffconcat"));
            refused(&format!(r"\\?\UNC\server\share\{name}\assemble.ffconcat"));
        }
        refused(r"\\?\C:\scratch\nul.ffconcat");
        for name in [
            "CONSOLE",
            "COM10",
            "COM0",
            "LPT0",
            "nulls",
            "auxiliary.txt",
            "PRN1",
        ] {
            let verbatim = format!(r"\\?\C:\scratch\{name}\assemble.ffconcat");
            assert_eq!(argument(&verbatim).unwrap(), &verbatim[4..], "{name}");
        }
    }
}
