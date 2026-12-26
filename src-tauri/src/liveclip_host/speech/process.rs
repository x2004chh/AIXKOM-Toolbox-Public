use super::{LANGUAGE, MAX_WINDOW_MS, RATE, SealedContainer, gpu, invalid, pts, resource_error};
use crate::liveclip_host::{
    fault, ownership,
    resources::{ArtifactKind, ResourceIssue, Resources},
    storage_error,
};
use liveclip_service::{
    AsrInput, AsrWindow, ContainerOrigin, ErrorCode, JobControl, SpeechPort, TaskError, TaskFence,
    TaskResult, TimeSpan, TranscriptSegment, WindowOutput,
};
use media_process::{DirectoryGuard, FileGuard, WriterScope, WriterSession};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

const PCM_LIMIT: u64 = MAX_WINDOW_MS * RATE * 2 / 1000;
pub(super) const JSON_LIMIT: u64 = 8 * 1024 * 1024;
const SEGMENT_LIMIT: usize = 65_536;
const PROBE_LIMIT: usize = 256 * 1024;
// A 48 kHz live replay uses about 4.7 MiB of compact packet timestamps
// per hour. Keep a finite cap even when the container duration is invalid.
pub(super) fn packet_budget(duration: Option<&str>) -> (u64, Duration) {
    let hours = duration
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s > 0.0)
        .map_or(0, |s| (s / 3600.0).ceil().min(12.0) as u64);
    (
        (hours * 8).max(32) * 1024 * 1024,
        Duration::from_secs((hours * 20).max(60)),
    )
}
const PROBE_TIME: Duration = Duration::from_secs(15);
const DECODE_TIME: Duration = Duration::from_secs(120);
const CONTROL_INTERVAL: Duration = Duration::from_secs(2);

/// A 604 s speech window took ~379 s on four threads and ~730 s on two (L11d).
/// Keep headroom for CPU fallback while rendering or recording at the same time.
/// This is a deadline only. Heartbeats and stop checks still run every two seconds.
pub(super) fn worker_time(samples: u64, threads: u8) -> Duration {
    let seconds = samples.min(PCM_LIMIT / 2).div_ceil(RATE);
    let inference = (seconds * 8).div_ceil(u64::from(threads.clamp(1, 4)));
    Duration::from_secs((120 + inference).max(180))
}

struct AudioTimeline {
    zero: i64,
    coverage: pts::Coverage,
    holes: Vec<TimeSpan>,
    aac_end_us: Option<u64>,
}

impl AudioTimeline {
    fn check_samples(&self, window: &AsrWindow, missing: u64) -> TaskResult<()> {
        if let Some(audio_end) = self.aac_end_us {
            // A tail allowance applies only to windows reaching that tail.
            // Allow one extra AAC edit-list trim, never missing middle audio.
            let tail = window
                .decode
                .end_ms
                .saturating_mul(1_000)
                .saturating_sub(audio_end);
            if tail > 1_000_000 || missing > (tail * RATE).div_ceil(1_000_000) + RATE / 40 {
                return Err(pts::unproven());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn aac_tail_allowance_never_hides_a_missing_middle_window() {
    let origin = ContainerOrigin {
        stream_index: 0,
        pts: 0,
        numerator: 1,
        denominator: 1000,
    };
    let report = b"pts=0|duration=1799683\n";
    let mut coverage = pts::coverage(report, origin, "1/1000", Some(0)).unwrap();
    assert_eq!(coverage.extend_aac_tail(1_800_000).unwrap(), 317_000);
    let timeline = AudioTimeline {
        zero: 0,
        coverage,
        holes: vec![],
        aac_end_us: Some(1_799_683_000),
    };
    let windows = super::windows(1_800_000).unwrap();
    assert!(timeline.check_samples(&windows[0], RATE / 40).is_ok());
    assert!(timeline.check_samples(&windows[0], RATE / 20).is_err());
    assert!(
        timeline
            .check_samples(windows.last().unwrap(), RATE * 317 / 1000)
            .is_ok()
    );
    assert!(
        timeline
            .check_samples(windows.last().unwrap(), RATE / 2)
            .is_err()
    );
}

pub(super) struct SpeechAdapter<'a> {
    ffmpeg: &'a Path,
    ffprobe: &'a Path,
    scratch: &'a Path,
    owner: &'a TaskFence,
    origin: ContainerOrigin,
    container: SealedContainer,
    stop: &'a (dyn Fn() -> TaskResult<()> + Sync),
    source: Mutex<Option<(PathBuf, FileGuard)>>,
    // This adapter holds one pinned source for one task. Only scan its packets once.
    timeline: OnceLock<TaskResult<Option<AudioTimeline>>>,
    pub(super) previous: Vec<(
        u64,
        &'a liveclip_service::LiveclipStore,
        liveclip_service::SpeechTrackInput,
    )>,
    engine: Inference<'a>,
}

impl<'a> SpeechAdapter<'a> {
    pub(super) fn new(
        resources: &'a Resources,
        scratch: &'a Path,
        owner: &'a TaskFence,
        origin: ContainerOrigin,
        container: SealedContainer,
        threads: u8,
        stop: &'a (dyn Fn() -> TaskResult<()> + Sync),
    ) -> TaskResult<Self> {
        let path = |artifact| {
            resources
                .path(artifact)
                .map_err(|reason| resource_error(ResourceIssue { artifact, reason }))
        };
        Ok(Self {
            ffmpeg: path(ArtifactKind::Ffmpeg)?,
            ffprobe: path(ArtifactKind::Ffprobe)?,
            engine: Inference::new(resources, threads, stop)?,
            scratch,
            owner,
            origin,
            container,
            stop,
            source: Mutex::default(),
            timeline: OnceLock::new(),
            previous: Vec::new(),
        })
    }

    #[cfg(test)]
    pub(super) fn fixture(&mut self, fixture: FixtureWorker) {
        self.engine.accelerator = None;
        self.engine.fixture = Some(fixture);
    }
    fn transcribe(
        &self,
        directory: &Path,
        source: &Path,
        window: &AsrWindow,
        control: &dyn JobControl,
    ) -> TaskResult<WindowOutput> {
        let scope = WriterScope::initialize(directory, *uuid::Uuid::new_v4().as_bytes())
            .map_err(|_| ownership::unverified())?;
        let mut guard = ownership::acquire(&scope)?;
        let mut session = guard
            .begin_writer_session(ownership::writer_identity(self.owner), None)
            .map_err(|_| ownership::unverified())?;
        let result = self.decode_and_infer(&mut session, directory, source, window, control);
        session.finish().map_err(|_| ownership::unverified())?;
        result
    }

    fn probe_timeline(
        &self,
        session: &mut WriterSession<'_>,
        directory: &Path,
        source: &Path,
        control: &dyn JobControl,
    ) -> TaskResult<Option<AudioTimeline>> {
        let ffprobe = self.ffprobe;
        #[cfg(test)]
        let ffprobe = self
            .engine
            .fixture
            .as_ref()
            .map_or(ffprobe, |fixture| fixture.tools.ffprobe.as_path());
        let mut probe = command(ffprobe);
        probe
            .args([
                "-v",
                "error",
                "-protocol_whitelist",
                "file",
                "-format_whitelist",
                self.container.demuxer(),
                "-show_entries",
                "format=start_time,duration:stream=index,codec_type,codec_name,profile,sample_rate,start_pts,time_base",
                "-of",
                "json",
            ])
            .arg(source);
        let output = self
            .engine
            .run_command(session, &mut probe, control, PROBE_TIME, None)?;
        if !output.status.success() || output.stdout.len() > PROBE_LIMIT {
            return Err(invalid_output("liveclip_speech_probe_failed"));
        }
        let metadata: Probe = serde_json::from_slice(&output.stdout)
            .map_err(|_| invalid_output("liveclip_speech_probe_invalid"))?;
        let zero = metadata.zero_samples(self.origin)?;
        let Some(audio) = metadata
            .streams
            .iter()
            .find(|stream| stream.codec_type == "audio")
        else {
            return Ok(None);
        };
        let audio_timebase = audio.time_base.as_deref().ok_or_else(pts::unproven)?;
        let (packet_limit, packet_time) = packet_budget(metadata.format.duration.as_deref());
        let packet_report = directory.join("audio-packets.txt");
        let mut packets = command(ffprobe);
        packets
            .args([
                "-v",
                "error",
                "-protocol_whitelist",
                "file",
                "-format_whitelist",
                self.container.demuxer(),
                "-select_streams",
                "a:0",
                "-show_packets",
                "-show_entries",
                "packet=pts,duration",
                "-of",
                "compact=p=0",
                "-o",
            ])
            .arg(&packet_report)
            .arg(source);
        let out = self.engine.run_command(
            session,
            &mut packets,
            control,
            packet_time,
            Some((&packet_report, packet_limit, "asr_range_unproven")),
        )?;
        if !out.status.success() || !out.stderr.is_empty() {
            return Err(pts::unproven());
        }
        let report = FileGuard::open(&packet_report).map_err(|_| pts::unproven())?;
        let report = read_bounded(&report, packet_limit, "asr_range_unproven")?;
        let mp4 = self.container == SealedContainer::ImportMp4;
        let declared_start = if mp4 { audio.start_pts } else { None };
        let mut coverage = pts::coverage(&report, self.origin, audio_timebase, declared_start)?;
        let mut holes = Vec::new();
        let mut aac_end_us = None;
        let aac = mp4
            && audio.codec_name.as_deref() == Some("aac")
            && audio.profile.as_deref() == Some("LC");
        if aac {
            let rate = audio
                .sample_rate
                .as_deref()
                .and_then(|v| v.parse::<u32>().ok())
                .filter(|r| audio_timebase == format!("1/{r}"))
                .ok_or_else(pts::unproven)?;
            let movie_ms = metadata
                .format
                .duration
                .as_deref()
                .and_then(|s| s.parse::<f64>().ok())
                .map(|n| (n * 1000.).round())
                .filter(|n| n.is_finite() && *n > 0.)
                .ok_or_else(pts::unproven)? as u64;
            holes = pts::aac_adjustments(&report, rate, self.origin, movie_ms)?;
            let tail_us = coverage.extend_aac_tail(movie_ms)?;
            let end = movie_ms
                .checked_mul(1_000)
                .and_then(|t| t.checked_sub(tail_us))
                .ok_or_else(pts::unproven)?;
            if tail_us > 250_000 {
                let missing = holes.iter().map(|g| g.end_ms - g.start_ms).sum::<u64>();
                if holes.len() >= 64 || missing * 1000 + tail_us > movie_ms.min(2_000_000) {
                    return Err(pts::unproven());
                }
                holes.push(TimeSpan {
                    start_ms: end / 1000,
                    end_ms: movie_ms,
                });
            }
            aac_end_us = Some(end);
        } else if mp4 {
            pts::uniform(&report)?;
        }
        Ok(Some(AudioTimeline {
            zero,
            coverage,
            holes,
            aac_end_us,
        }))
    }

    fn decode_and_infer(
        &self,
        session: &mut WriterSession<'_>,
        directory: &Path,
        source: &Path,
        window: &AsrWindow,
        control: &dyn JobControl,
    ) -> TaskResult<WindowOutput> {
        let timeline = self
            .timeline
            .get_or_init(|| self.probe_timeline(session, directory, source, control))
            .as_ref()
            .map_err(Clone::clone)?;
        let Some(timeline) = timeline else {
            return Ok(WindowOutput::NoAudio);
        };
        timeline.coverage.verify(window)?;
        let zero = timeline.zero;
        let ffmpeg = self.ffmpeg;
        #[cfg(test)]
        let ffmpeg = self
            .engine
            .fixture
            .as_ref()
            .map_or(ffmpeg, |fixture| fixture.tools.ffmpeg.as_path());
        let limit = window_bytes(window)?;
        let sample = |ms: u64| {
            i64::try_from(u128::from(ms) * u128::from(RATE / 1000))
                .ok()
                .and_then(|offset| zero.checked_add(offset))
                .ok_or_else(|| invalid_output("liveclip_speech_origin_invalid"))
        };
        let start = sample(window.decode.start_ms)?;
        let end = sample(window.decode.end_ms)?;
        let mut filter = format!(
            "aresample={RATE},atrim=start_pts={start}:end_pts={end},asetpts=PTS-({start}),aresample={RATE}:async=1:first_pts=0"
        );
        let seek_ts=self.container.demuxer()=="mpegts" && window.decode.start_ms>10000;
        if seek_ts {
            // Refuse late seeks. Otherwise first_pts would silently pad missing speech.
            filter=filter.replacen(",atrim=", &format!(",aselect='if(isnan(prev_selected_pts),lte(pts,{start}),1)',atrim="),1);
        }
        if timeline.aac_end_us.is_some() {
            // Retain the wall clock across tiny duplicated packets and short
            // silences. Do not add samples after the last audio packet.
            filter.push_str(&format!(
                ":min_hard_comp=0.001,atrim=end_sample={}",
                limit / 2
            ));
        }
        let pcm_path = directory.join("decoded.pcm");
        let mut decode = command(ffmpeg);
        decode.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-xerror",
            "-nostdin",
            "-n",
            "-copyts",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            self.container.demuxer(),
        ]);
        if seek_ts {
            decode.args(["-ss",&format!("{}ms", window.decode.start_ms-10000)]);
        } else if timeline.aac_end_us.is_some() && window.decode.start_ms > 5000 {
            // Seek with preroll, then trim in the original clock (-copyts).
            // Avoid decoding the whole preceding programme in every window.
            decode.args(["-ss", &format!("{}ms", window.decode.start_ms - 5000)]);
        }
        decode
            .arg("-i")
            .arg(source)
            .args([
                "-map",
                "0:a:0",
                "-ac",
                "1",
                "-ar",
                "16000",
                "-af",
                &filter,
                "-c:a",
                "pcm_s16le",
                "-f",
                "s16le",
                "-fs",
                &(limit + 1).to_string(),
            ])
            .arg(&pcm_path);
        let output = self.engine.run_command(
            session,
            &mut decode,
            control,
            DECODE_TIME,
            Some((&pcm_path, limit, "liveclip_speech_pcm_limit")),
        )?;
        if !output.status.success() {
            return Err(invalid_output("liveclip_speech_decode_failed"));
        }
        let pcm = FileGuard::open(&pcm_path)
            .map_err(|_| invalid_output("liveclip_speech_pcm_invalid"))?;
        let bytes = read_bounded(&pcm, limit, "liveclip_speech_pcm_limit")?;
        if seek_ts && bytes.len() as u64 != limit {return Err(pts::unproven());}
        timeline.check_samples(window, (limit - bytes.len() as u64) / 2)?;
        if !bytes.len().is_multiple_of(2) {
            return Err(invalid_output("liveclip_speech_pcm_invalid"));
        }
        if bytes.iter().all(|&byte| byte == 0) {
            return Ok(mask_gaps(
                WindowOutput::Segments {
                    segments: Vec::new(),
                    engine_result: json!({"silence": true, "samples": bytes.len() / 2}),
                },
                timeline,
                window,
            ));
        }
        let pcm_sha256 = format!("{:x}", Sha256::digest(&bytes));
        let samples = bytes.len() / 2;

        let mut cached = None;
        let mut reviewed = false;
        for (version, store, prior) in &self.previous {
            let saved = store.compatible_speech_window(prior, window.number)?;
            cached =
                saved.and_then(|row| from_checkpoint(row, window, samples, &pcm_sha256, *version));
            if cached.is_some() {
                reviewed = *version == 4;
                break;
            }
        }
        let raw = match cached {
            Some(existing) => existing,
            None => self.engine.infer(
                session,
                control,
                directory,
                window,
                &pcm_path,
                &bytes,
                &pcm_sha256,
            )?,
        };
        let mut listen = |sequence: usize, scope: &AsrWindow, sub: &[u8]| {
            use std::io::Write;
            control.heartbeat()?;
            (self.stop)()?;
            let dir = directory.join(format!("listen-{sequence}"));
            fs::create_dir(&dir)
                .map_err(|_| storage_error("liveclip_speech_scratch_create_failed"))?;
            let _held = DirectoryGuard::open(&dir)
                .map_err(|_| storage_error("liveclip_speech_scratch_unavailable"))?;
            let path = dir.join("decoded.pcm");
            fs::File::create_new(&path)
                .and_then(|mut f| f.write_all(sub))
                .map_err(|_| storage_error("liveclip_speech_scratch_create_failed"))?;
            let hash = format!("{:x}", Sha256::digest(sub));
            match self
                .engine
                .infer(session, control, &dir, scope, &path, sub, &hash)?
            {
                WindowOutput::Segments { segments, .. } => Ok(segments),
                WindowOutput::NoAudio => Ok(Vec::new()),
            }
        };
        let checked = if reviewed {
            raw
        } else {
            super::recheck::repair(raw, window, &bytes, &mut listen)?
        };
        let masked = mask_gaps(checked, timeline, window);
        let verified =
            super::coverage::recover(masked, window, &bytes, |seq, w, b| listen(100 + seq, w, b))?;
        Ok(mask_gaps(verified, timeline, window))
    }
}

struct Inference<'a> {
    worker: &'a Path,
    model: &'a Path,
    threads: u8,
    stop: &'a (dyn Fn() -> TaskResult<()> + Sync),
    accelerator: Option<PathBuf>,
    fallback: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    fixture: Option<FixtureWorker>,
}
impl<'a> Inference<'a> {
    fn new(
        resources: &'a Resources,
        threads: u8,
        stop: &'a (dyn Fn() -> TaskResult<()> + Sync),
    ) -> TaskResult<Self> {
        let path = |artifact| {
            resources
                .path(artifact)
                .map_err(|reason| resource_error(ResourceIssue { artifact, reason }))
        };
        let worker = path(ArtifactKind::SpeechWorker)?;
        Ok(Self {
            worker,
            model: path(ArtifactKind::SpeechModel)?,
            threads,
            stop,
            accelerator: gpu::verified(worker),
            fallback: false.into(),
            #[cfg(test)]
            fixture: None,
        })
    }
    #[allow(clippy::too_many_arguments)]
    fn infer(
        &self,
        session: &mut WriterSession<'_>,
        control: &dyn JobControl,
        directory: &Path,
        window: &AsrWindow,
        pcm_path: &Path,
        bytes: &[u8],
        pcm_sha256: &str,
    ) -> TaskResult<WindowOutput> {
        let _slot = crate::inference_queue::acquire(|| {
            control.heartbeat()?;
            (self.stop)()
        })?;
        let result_path = directory.join("worker.json");
        let samples = bytes.len() / 2;
        if let Some(exe) = self.accelerator.as_ref()
            && !self.fallback.load(std::sync::atomic::Ordering::Acquire)
        {
            let cap = worker_time(samples as u64, 4).min(Duration::from_secs(480));
            if let Some(data) =
                super::resident::infer(exe, self.model, bytes, self.threads, cap, || {
                    control.heartbeat()?;
                    (self.stop)()
                })?
                && let Ok(output) =
                    parse_bound(&data, window, samples, self.threads, pcm_sha256, "Cuda")
            {
                return Ok(output);
            }
            super::resident::release();
            self.fallback
                .store(true, std::sync::atomic::Ordering::Release);
            return Err(invalid_output("liveclip_speech_retry_cpu"));
        }
        worker_status(self.invoke_worker(session, control, pcm_path, &result_path, samples)?)?;
        let document = FileGuard::open(&result_path)
            .map_err(|_| invalid_output("liveclip_speech_json_unverified"))?;
        let bytes_json = read_bounded(&document, JSON_LIMIT, "liveclip_speech_json_limit")?;
        parse_result(&bytes_json, window, samples, self.threads, pcm_sha256)
    }

    fn invoke_worker(
        &self,
        session: &mut WriterSession<'_>,
        control: &dyn JobControl,
        pcm: &Path,
        output: &Path,
        samples: usize,
    ) -> TaskResult<Output> {
        let mut worker = command(self.worker);
        let time = worker_time(samples as u64, self.threads);
        #[cfg(test)]
        let time = self.fixture.as_ref().map_or(time, |fixture| fixture.time);
        #[cfg(test)]
        if let Some(fixture) = &self.fixture {
            worker
                .args([
                    "--exact",
                    "liveclip_host::speech::tests::worker_child_fixture",
                ])
                .env("AIXKOM_SPEECH_FIXTURE_MODE", fixture.mode)
                .env("AIXKOM_SPEECH_FIXTURE_READY", &fixture.ready)
                .env("AIXKOM_SPEECH_FIXTURE_OUTPUT", output)
                .env("AIXKOM_SPEECH_FIXTURE_PCM", pcm)
                .env("AIXKOM_SPEECH_FIXTURE_THREADS", self.threads.to_string());
        } else {
            self.worker_args(&mut worker, pcm, output);
        }
        #[cfg(not(test))]
        self.worker_args(&mut worker, pcm, output);
        self.run_command(
            session,
            &mut worker,
            control,
            time,
            Some((output, JSON_LIMIT, "liveclip_speech_json_limit")),
        )
    }

    fn worker_args(&self, worker: &mut Command, pcm: &Path, output: &Path) {
        worker
            .arg(self.model)
            .arg(pcm)
            .arg(output)
            .arg(LANGUAGE)
            .arg(self.threads.to_string());
    }

    fn run_command(
        &self,
        session: &mut WriterSession<'_>,
        cmd: &mut Command,
        control: &dyn JobControl,
        duration: Duration,
        file_limit: Option<(&Path, u64, &'static str)>,
    ) -> TaskResult<Output> {
        self.run_input(session, cmd, control, duration, file_limit, &[])
    }

    fn run_input(
        &self,
        session: &mut WriterSession<'_>,
        cmd: &mut Command,
        control: &dyn JobControl,
        duration: Duration,
        file_limit: Option<(&Path, u64, &'static str)>,
        input: &[u8],
    ) -> TaskResult<Output> {
        let mut next = Instant::now();
        let mut rejected = None;
        let result = session.run_checked_input(cmd, duration, input, || {
            let checked = (|| {
                if let Some((path, max, code)) = file_limit {
                    match fs::symlink_metadata(path) {
                        Ok(metadata) if metadata.len() > max => return Err(invalid_output(code)),
                        Ok(_) => {}
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(_) => return Err(storage_error("liveclip_speech_scratch_read_failed")),
                    }
                }
                if Instant::now() >= next {
                    control.heartbeat()?;
                    (self.stop)()?;
                    next = Instant::now() + CONTROL_INTERVAL;
                }
                Ok(())
            })();
            checked.map_err(|error| {
                rejected = Some(error);
                io::Error::other("speech command interrupted")
            })
        });
        result.map_err(|error| {
            rejected.unwrap_or_else(|| {
                if error.kind() == io::ErrorKind::TimedOut {
                    fault(
                        ErrorCode::Interrupted,
                        "liveclip_speech_command_timeout",
                        true,
                    )
                } else {
                    invalid_output("liveclip_speech_command_failed")
                }
            })
        })
    }
}

impl SpeechPort for SpeechAdapter<'_> {
    fn transcribe_window(
        &self,
        input: &AsrInput,
        path: &Path,
        window: &AsrWindow,
        control: &dyn JobControl,
    ) -> TaskResult<WindowOutput> {
        window_bytes(window)?;
        if window.decode.end_ms > input.media.duration_ms {
            return Err(invalid("liveclip_speech_window_exceeds_media"));
        }
        // The demuxer was chosen from the store record; the file handed over must be that file.
        if let Some(name) = self.container.sealed_name()
            && path.file_name().and_then(|file| file.to_str()) != Some(name)
        {
            return Err(invalid_output("liveclip_speech_source_unverified"));
        }
        let mut held = self
            .source
            .lock()
            .map_err(|_| invalid_output("liveclip_speech_source_unverified"))?;
        if let Some((pinned_path, _)) = &*held {
            if pinned_path != path {
                return Err(invalid_output("liveclip_speech_source_unverified"));
            }
        } else {
            let source = FileGuard::open(path)
                .map_err(|_| invalid_output("liveclip_speech_source_unverified"))?;
            verify_source(&source, input, control, self.stop)?;
            *held = Some((path.into(), source));
        }
        drop(held);
        let _root = DirectoryGuard::open(self.scratch)
            .map_err(|_| storage_error("liveclip_speech_scratch_unavailable"))?;
        for attempt in 0..2 {
            let scratch = tempfile::Builder::new()
                .prefix("speech-")
                .tempdir_in(self.scratch)
                .map_err(|_| storage_error("liveclip_speech_scratch_create_failed"))?;
            let outcome = self.transcribe(scratch.path(), path, window, control);
            if outcome
                .as_ref()
                .is_err_and(|error| error.code == ErrorCode::WriterUnverified)
            {
                let _retained = scratch.keep();
            } else {
                scratch
                    .close()
                    .map_err(|_| storage_error("liveclip_speech_scratch_cleanup_failed"))?;
            }
            if attempt == 0
                && outcome
                    .as_ref()
                    .is_err_and(|e| e.message == "liveclip_speech_retry_cpu")
            {
                control.heartbeat()?;
                (self.stop)()?;
                continue;
            }
            return outcome;
        }
        Err(invalid_output("liveclip_speech_worker_failed"))
    }
}

fn from_checkpoint(
    row: liveclip_service::SpeechWindowResult,
    window: &AsrWindow,
    samples: usize,
    pcm_sha256: &str,
    version: u64,
) -> Option<WindowOutput> {
    if !matches!(version, 3 | 4) {
        return None;
    }
    let mut meta = row.engine_result;
    if meta["pcm_sha256"].as_str()? != pcm_sha256
        || meta["samples"].as_u64()? != samples as u64
        || meta["abi_version"] != 1
        || !matches!(meta["backend"].as_str()?, "Cuda" | "Cpu")
        || row.segments.len() > SEGMENT_LIMIT
        || !meta["raw_ticks"].is_array()
    {
        return None;
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut segments = Vec::with_capacity(row.segments.len());
    let prefix = format!("{}:", window.number);
    for v in row.segments {
        let mut cue: TranscriptSegment = serde_json::from_value(v).ok()?;
        let id = cue.segment_id.strip_prefix(&prefix)?;
        let (a, b) = (cue.time.start_ms, cue.time.end_ms);
        if !(id.starts_with("worker-") || version == 4 && id.starts_with("listen-"))
            || id[7..].parse::<usize>().is_err()
            || !seen.insert(id.to_owned())
            || cue.text.trim().is_empty()
            || cue.text.len() > 16_384
            || a >= b
            || a < window.decode.start_ms
            || b > window.decode.end_ms
            || !(window.core.start_ms..window.core.end_ms).contains(&(a + (b - a) / 2))
        {
            return None;
        }
        cue.segment_id = id.into();
        segments.push(cue);
    }
    meta["reused_decode_version"] = json!(version);
    Some(WindowOutput::Segments {
        segments,
        engine_result: meta,
    })
}

fn mask_gaps(mut out: WindowOutput, timeline: &AudioTimeline, window: &AsrWindow) -> WindowOutput {
    if let WindowOutput::Segments {
        segments,
        engine_result,
    } = &mut out
    {
        let gaps: Vec<_> = timeline
            .holes
            .iter()
            .filter(|g| g.end_ms > window.decode.start_ms && g.start_ms < window.decode.end_ms)
            .collect();
        if !gaps.is_empty() {
            segments.retain(|cue| {
                !gaps
                    .iter()
                    .any(|g| cue.time.start_ms < g.end_ms && cue.time.end_ms > g.start_ms)
            });
            engine_result["audio_gaps"] = json!(gaps);
        }
    }
    out
}

fn command(tool: &Path) -> Command {
    let mut cmd = Command::new(tool);
    cmd.env_clear()
        .current_dir(tool.parent().expect("verified absolute executable"));
    cmd
}

fn verify_source(
    source: &FileGuard,
    input: &AsrInput,
    control: &dyn JobControl,
    stop: &dyn Fn() -> TaskResult<()>,
) -> TaskResult<()> {
    let mismatch = || invalid_output("liveclip_speech_source_fingerprint");
    if source.file().metadata().map_err(|_| mismatch())?.len() != input.media.file_bytes {
        return Err(mismatch());
    }
    let mut hash = Sha256::new();
    let mut bytes = [0; 64 * 1024];
    let mut file = source.file();
    let mut pulse = Instant::now();
    loop {
        let count = file.read(&mut bytes).map_err(|_| mismatch())?;
        if count == 0 {
            break;
        }
        hash.update(&bytes[..count]);
        if pulse.elapsed() >= CONTROL_INTERVAL {
            control.heartbeat()?;
            stop()?;
            pulse = Instant::now();
        }
    }
    if !format!("{:x}", hash.finalize()).eq_ignore_ascii_case(&input.media.sha256) {
        return Err(mismatch());
    }
    Ok(())
}

#[derive(Deserialize)]
struct Probe {
    streams: Vec<ProbeStream>,
    format: ProbeFormat,
}
#[derive(Deserialize)]
struct ProbeStream {
    index: u32,
    codec_type: String,
    codec_name: Option<String>,
    profile: Option<String>,
    sample_rate: Option<String>,
    start_pts: Option<i64>,
    time_base: Option<String>,
}
#[derive(Deserialize)]
struct ProbeFormat {
    start_time: Option<String>,
    duration: Option<String>,
}

impl Probe {
    fn zero_samples(&self, origin: ContainerOrigin) -> TaskResult<i64> {
        let bad = || invalid_output("liveclip_speech_origin_unverified");
        let reported = self
            .format
            .start_time
            .as_deref()
            .and_then(decimal_samples)
            .ok_or_else(bad)?;
        let rational = format!("{}/{}", origin.numerator, origin.denominator);
        if origin.numerator == 0
            || origin.denominator == 0
            || !self.streams.iter().any(|stream| {
                stream.index == origin.stream_index
                    && stream.start_pts == Some(origin.pts)
                    && stream.time_base.as_deref() == Some(rational.as_str())
            })
        {
            return Err(bad());
        }
        let ticks = i128::from(origin.pts) * i128::from(origin.numerator) * i128::from(RATE);
        let samples =
            i64::try_from(ticks.div_euclid(i128::from(origin.denominator))).map_err(|_| bad())?;
        if samples.abs_diff(reported) > 1 {
            return Err(bad());
        }
        Ok(samples)
    }
}

fn decimal_samples(value: &str) -> Option<i64> {
    let (negative, magnitude) = value
        .strip_prefix('-')
        .map_or((false, value), |digits| (true, digits));
    let (seconds, fraction) = magnitude.split_once('.').unwrap_or((magnitude, ""));
    if !seconds.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let fractional = if fraction.is_empty() {
        0
    } else {
        let remaining = 6_u32.checked_sub(u32::try_from(fraction.len()).ok()?)?;
        fraction.parse::<i128>().ok()? * 10_i128.pow(remaining)
    };
    let micros = seconds
        .parse::<i128>()
        .ok()?
        .checked_mul(1_000_000)?
        .checked_add(fractional)?;
    let signed = if negative { -micros } else { micros };
    i64::try_from(signed.checked_mul(i128::from(RATE))?.div_euclid(1_000_000)).ok()
}

pub(super) fn window_bytes(window: &AsrWindow) -> TaskResult<u64> {
    window
        .decode
        .end_ms
        .checked_sub(window.decode.start_ms)
        .filter(|&length| length > 0 && length <= MAX_WINDOW_MS)
        .filter(|_| {
            window.decode.start_ms <= window.core.start_ms
                && window.core.start_ms < window.core.end_ms
                && window.core.end_ms <= window.decode.end_ms
        })
        .map(|length| length * RATE * 2 / 1000)
        .filter(|&limit| limit <= PCM_LIMIT)
        .ok_or_else(|| invalid("liveclip_speech_window_limit"))
}

pub(super) fn read_bounded(
    file: &FileGuard,
    limit: u64,
    reason: &'static str,
) -> TaskResult<Vec<u8>> {
    let failed = || storage_error("liveclip_speech_scratch_read_failed");
    if file.file().metadata().map_err(|_| failed())?.len() > limit {
        return Err(invalid_output(reason));
    }
    let mut bytes = Vec::new();
    file.file()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| failed())?;
    if bytes.len() as u64 > limit {
        return Err(invalid_output(reason));
    }
    Ok(bytes)
}

fn worker_status(output: Output) -> TaskResult<()> {
    if output.status.success() {
        return Ok(());
    }
    let (code, message) = match output.status.code() {
        Some(10) => (
            ErrorCode::CapabilityUnavailable,
            "liveclip_speech_cpu_unsupported",
        ),
        Some(11) => (
            ErrorCode::CapabilityUnavailable,
            "liveclip_speech_model_missing",
        ),
        Some(12) => (
            ErrorCode::CapabilityUnavailable,
            "liveclip_speech_model_integrity",
        ),
        Some(13) => (
            ErrorCode::CapabilityUnavailable,
            "liveclip_speech_model_format",
        ),
        Some(14) => (ErrorCode::VerificationFailed, "liveclip_speech_pcm_invalid"),
        Some(16) => (
            ErrorCode::StorageUnavailable,
            "liveclip_speech_worker_output_failed",
        ),
        _ => (
            ErrorCode::VerificationFailed,
            "liveclip_speech_worker_failed",
        ),
    };
    Err(fault(code, message, false))
}

#[derive(Deserialize)]
struct WorkerOutput {
    abi_version: u32,
    language: String,
    sample_rate_hz: u64,
    samples: usize,
    threads: u8,
    segments: Vec<WorkerSegment>,
}
#[derive(Deserialize)]
struct WorkerSegment {
    start_tick: u64,
    end_tick: u64,
    text: String,
}

pub(super) fn parse_result(
    bytes: &[u8],
    window: &AsrWindow,
    samples: usize,
    threads: u8,
    pcm_sha256: &str,
) -> TaskResult<WindowOutput> {
    parse_bound(bytes, window, samples, threads, pcm_sha256, "Cpu")
}

fn parse_bound(
    bytes: &[u8],
    window: &AsrWindow,
    samples: usize,
    threads: u8,
    pcm_sha256: &str,
    backend: &str,
) -> TaskResult<WindowOutput> {
    if bytes.len() as u64 > JSON_LIMIT {
        return Err(invalid_output("liveclip_speech_json_limit"));
    }
    let output: WorkerOutput = serde_json::from_slice(bytes)
        .map_err(|_| invalid_output("liveclip_speech_json_invalid"))?;
    if output.abi_version != 1
        || output.language != LANGUAGE
        || output.sample_rate_hz != RATE
        || samples == 0
        || output.samples != samples
        || output.threads != threads
    {
        return Err(invalid_output("liveclip_speech_json_binding_invalid"));
    }
    convert(output.segments, window, samples, pcm_sha256, backend)
}

fn convert(
    cues: Vec<WorkerSegment>,
    window: &AsrWindow,
    samples: usize,
    pcm_sha256: &str,
    backend: &str,
) -> TaskResult<WindowOutput> {
    if cues.len() > SEGMENT_LIMIT {
        return Err(invalid_output("liveclip_speech_segment_limit"));
    }
    let pcm_end = (samples as u64 * 1000 / RATE).min(window.decode.end_ms - window.decode.start_ms);
    let mut segments = Vec::with_capacity(cues.len());
    let mut raw_ticks = Vec::with_capacity(cues.len());
    for (number, raw) in cues.into_iter().enumerate() {
        let tick = |value: u64| {
            value
                .checked_mul(10)
                .ok_or_else(|| invalid_output("liveclip_speech_segment_time_invalid"))
        };
        let start = tick(raw.start_tick)?;
        let end = tick(raw.end_tick)?.min(pcm_end);
        if raw.end_tick < raw.start_tick {
            return Err(invalid_output("liveclip_speech_segment_time_invalid"));
        }
        let id = format!("worker-{number}");
        raw_ticks.push(json!([id, raw.start_tick, raw.end_tick]));
        if start >= end || raw.text.trim().is_empty() {
            continue;
        }
        segments.push(TranscriptSegment {
            segment_id: id.clone(),
            raw_segment_ids: vec![id],
            text: raw.text,
            time: TimeSpan {
                start_ms: window.decode.start_ms + start,
                end_ms: window.decode.start_ms + end,
            },
        });
    }
    Ok(WindowOutput::Segments {
        segments,
        engine_result: json!({"abi_version": 1, "backend":backend, "samples": samples, "pcm_sha256": pcm_sha256, "raw_ticks": raw_ticks}),
    })
}

fn invalid_output(message: &'static str) -> TaskError {
    fault(ErrorCode::VerificationFailed, message, false)
}

#[cfg(test)]
#[test]
fn old_window_must_match_audio_fingerprint_and_time_before_reuse() {
    use liveclip_service::SpeechWindowResult;
    let window = super::windows(1_200_000).unwrap()[1].clone();
    let old = SpeechWindowResult {
        segments: vec![
            json!({"segment_id":"1:worker-7","time":{"start_ms":620000,"end_ms":621000},"text":"羊毛","raw_segment_ids":["worker-7"]}),
        ],
        engine_result: json!({"abi_version":1,"backend":"Cuda","samples":9632000,"pcm_sha256":"verified","raw_ticks":[]}),
    };
    let WindowOutput::Segments { segments, .. } =
        from_checkpoint(old.clone(), &window, 9632000, "verified", 3).unwrap()
    else {
        panic!()
    };
    assert_eq!(segments[0].segment_id, "worker-7");
    assert!(from_checkpoint(old.clone(), &window, 9632000, "changed", 3).is_none());
    assert!(from_checkpoint(old.clone(), &window, 9631999, "verified", 4).is_none());
    let mut revised = old.clone();
    revised.segments[0]["segment_id"] = json!("1:listen-0");
    assert!(from_checkpoint(revised.clone(), &window, 9632000, "verified", 4).is_some());
    assert!(from_checkpoint(revised, &window, 9632000, "verified", 3).is_none());
    let mut wrong = old.clone();
    wrong.segments[0]["segment_id"] = json!("0:worker-7");
    assert!(from_checkpoint(wrong, &window, 9632000, "verified", 4).is_none());
    let mut wrong = old;
    wrong.segments[0]["time"]["start_ms"] = json!(1000);
    assert!(from_checkpoint(wrong, &window, 9632000, "verified", 3).is_none());
}

#[cfg(test)]
pub(super) struct FixtureWorker {
    pub tools: media_process::Tools,
    pub mode: &'static str,
    pub ready: std::path::PathBuf,
    pub time: Duration,
}

// The publish library accepts MOV and WebM in addition to the editor's sealed
// formats. Decode directly from the selected file; never create a second import.
struct PublishControl;
impl JobControl for PublishControl {
    fn heartbeat(&self) -> TaskResult<()> {
        Ok(())
    }
    fn checkpoint(
        &self,
        _: &liveclip_service::Checkpoint,
    ) -> TaskResult<liveclip_service::CheckpointDecision> {
        Ok(liveclip_service::CheckpointDecision::Continue)
    }
}
fn publish_resources() -> TaskResult<&'static Resources> {
    use crate::liveclip_host::resources::ResourceManifest;
    static RES: OnceLock<Resources> = OnceLock::new();
    let exe = std::env::current_exe().map_err(|_| invalid("speech_install_missing"))?;
    let root = exe
        .parent()
        .ok_or_else(|| invalid("speech_install_missing"))?;
    let res = RES.get_or_init(|| Resources::verify(root, &ResourceManifest::release()));
    res.prepare_speech(true).map_err(resource_error)?;
    Ok(res)
}

pub(crate) fn transcribe_publish(
    path: &Path,
    duration_ms: u64,
    scratch: &Path,
    resume: u64,
    mut status: impl FnMut(u64, u64, &str),
    mut checkpoint: impl FnMut(u64, String, &str) -> TaskResult<()>,
) -> TaskResult<()> {
    let resources = publish_resources()?;
    let ffmpeg = resources.path(ArtifactKind::Ffmpeg).map_err(|reason| {
        resource_error(ResourceIssue {
            artifact: ArtifactKind::Ffmpeg,
            reason,
        })
    })?;
    let engine = Inference::new(resources, 2, &|| Ok(()))?;
    let windows = super::windows(duration_ms)?;
    let total = windows.len() as u64;
    if resume > total {
        return Err(invalid("publish_window_mismatch"));
    }
    let fence = TaskFence {
        task_id: uuid::Uuid::new_v4().to_string(),
        owner_id: uuid::Uuid::new_v4().to_string(),
        generation: 1,
        fence: uuid::Uuid::new_v4().to_string(),
    };
    let _pin = FileGuard::open(path).map_err(|_| invalid("publish_file_busy"))?;
    for window in windows.iter().skip(resume as usize) {
        let n = window.number + 1;
        for attempt in 0..2 {
            let gpu = engine.accelerator.is_some()
                && !engine.fallback.load(std::sync::atomic::Ordering::Acquire);
            status(
                n,
                total,
                if gpu {
                    "GPU 优先"
                } else if attempt > 0 {
                    "GPU 不可用，转 CPU"
                } else {
                    "CPU"
                },
            );
            let dir = tempfile::Builder::new()
                .prefix("speech-")
                .tempdir_in(scratch)
                .map_err(|_| storage_error("liveclip_speech_scratch_create_failed"))?;
            let result = engine.publish_window(ffmpeg, path, dir.path(), window, &fence);
            if result
                .as_ref()
                .is_err_and(|e| e.code == ErrorCode::WriterUnverified)
            {
                let _retained = dir.keep();
            } else {
                dir.close()
                    .map_err(|_| storage_error("liveclip_speech_scratch_cleanup_failed"))?;
            }
            if attempt == 0
                && result
                    .as_ref()
                    .is_err_and(|e| e.message == "liveclip_speech_retry_cpu")
            {
                continue;
            }
            let WindowOutput::Segments {
                segments,
                engine_result,
            } = result?
            else {
                return Err(invalid("publish_missing_audio"));
            };
            // Consecutive decode ranges overlap. Attribute each cue to one core.
            let mut text = String::new();
            for seg in segments {
                let mid = seg.time.start_ms + (seg.time.end_ms - seg.time.start_ms) / 2;
                if (window.core.start_ms..window.core.end_ms).contains(&mid) {
                    text.push_str(seg.text.trim())
                }
            }
            checkpoint(n, text, engine_result["backend"].as_str().unwrap_or("静音"))?;
            break;
        }
    }
    Ok(())
}

impl Inference<'_> {
    fn publish_window(
        &self,
        ffmpeg: &Path,
        path: &Path,
        dir: &Path,
        w: &AsrWindow,
        fence: &TaskFence,
    ) -> TaskResult<WindowOutput> {
        let scope = WriterScope::initialize(dir, *uuid::Uuid::new_v4().as_bytes())
            .map_err(|_| ownership::unverified())?;
        let mut guard = ownership::acquire(&scope)?;
        let mut session = guard
            .begin_writer_session(ownership::writer_identity(fence), None)
            .map_err(|_| ownership::unverified())?;
        let result = (|| {
            let pcm = dir.join("audio.pcm");
            let limit = window_bytes(w)?;
            let mut decode = command(ffmpeg);
            decode
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-threads",
                    "1",
                    "-protocol_whitelist",
                    "file",
                    "-format_whitelist",
                    "mov,matroska,webm",
                    "-ss",
                    &format!("{}ms", w.decode.start_ms),
                    "-i",
                ])
                .arg(path)
                .args([
                    "-map",
                    "0:a:0",
                    "-vn",
                    "-t",
                    &format!("{}ms", w.decode.end_ms - w.decode.start_ms),
                    "-ac",
                    "1",
                    "-ar",
                    "16000",
                    "-f",
                    "s16le",
                ])
                .arg(&pcm);
            let out = self.run_command(
                &mut session,
                &mut decode,
                &PublishControl,
                DECODE_TIME,
                Some((&pcm, limit, "liveclip_speech_pcm_limit")),
            )?;
            if !out.status.success() {
                return Err(invalid_output("liveclip_speech_decode_failed"));
            }
            let audio =
                FileGuard::open(&pcm).map_err(|_| invalid_output("liveclip_speech_pcm_invalid"))?;
            let bytes = read_bounded(&audio, limit, "liveclip_speech_pcm_limit")?;
            if bytes.is_empty() || !bytes.len().is_multiple_of(2) {
                return Err(invalid_output("liveclip_speech_pcm_invalid"));
            }
            if bytes.iter().all(|&b| b == 0) {
                return Ok(WindowOutput::Segments {
                    segments: vec![],
                    engine_result: json!({"silence":true}),
                });
            }
            self.infer(
                &mut session,
                &PublishControl,
                dir,
                w,
                &pcm,
                &bytes,
                &format!("{:x}", Sha256::digest(&bytes)),
            )
        })();
        session.finish().map_err(|_| ownership::unverified())?;
        result
    }
}
