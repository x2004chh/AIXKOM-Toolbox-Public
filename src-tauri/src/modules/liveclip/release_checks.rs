//! L11a: the four release-enforced LiveClip self-test groups (`migration/l11/DESIGN.md` §3.2–§3.3).
//!
//! Evidence is collected first, then judged by pure functions so every branch is unit-tested with
//! injected evidence. A group verdict is `true`, `false`, or — only in a debug build — the string
//! `not_applicable`. Every non-true verdict carries a stable reason code.
//!
//! L11c-2b1: the resource group runs the bounded tool probe (FFmpeg `-version`/`-buildconf`, a 2 s
//! libx264+AAC encode, ffprobe JSON, worker ABI and 1 s inference) and the shutdown group drains an
//! isolated second host while a synthetic export is in progress. Every child runs through
//! `media_process::Managed` (Job, killed on drop) with a cleared environment and its own directory
//! as working directory. The pipeline (item 2, ruling A) runs on its own isolated host: synthetic
//! MP4 → local import → seal → worker transcription → rules → self-check approval → original and
//! 9:16 exports with SRT → ffprobe and full decode → reopened history.
//!
//! L11b-2: when the compiled pins declare the speech pair omitted (`RELEASE_OMITTED`, schema 2),
//! the resource group instead requires both speech artifacts to report `PinUnavailable`, `bin/` to
//! hold only the two media tools and `models/` to be absent or empty. No worker or model is run.
use crate::{
    handlers::Context,
    liveclip_desktop::{PreviewMediaRead, PreviewMediaResolution},
    liveclip_entry,
    liveclip_host::{
        HostPorts, LiveclipHost, LiveclipInstance, WallClock,
        legacy::LegacyRootEvidence,
        media_registry::NoExternalMedia,
        resources::{ArtifactKind, ResourceFailure, ResourceManifest},
    },
};
use liveclip_service::{
    CheckpointDecision, EventWake, ExportReceipt, ExportRunOutcome, ExportSubmission,
    LegacyCompatibility, LiveclipManagement, LiveclipService, MediaReferencePurpose, MediaView,
    PlanSegment, ReviewChange, ReviewDraft, ReviewPlan, ReviewService, ReviewUpdate,
    RevisionRequest, RulePackChange, SpeechRunOutcome, TaskKind, TaskService, TaskState,
    TaskSubmission, TimeSpan,
};
use media_process::{FileGuard, Managed};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read},
    num::NonZero,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

const ARTIFACTS: [ArtifactKind; 4] = [
    ArtifactKind::Ffmpeg,
    ArtifactKind::Ffprobe,
    ArtifactKind::SpeechWorker,
    ArtifactKind::SpeechModel,
];
/// Exact file names allowed in `runtime/liveclip/bin/` and `runtime/liveclip/models/whisper/`.
const BIN_ALLOWED: [&str; 3] = ["ffmpeg.exe", "ffprobe.exe", "liveclip-asr-worker.exe"];
const MODEL_ALLOWED: [&str; 1] = ["ggml-model.bin"];
/// L11b-2: the only omission schema 2 accepts, in KINDS order (mirrors `build.rs`).
const SPEECH_OMITTED: [&str; 2] = ["speech_worker", "speech_model"];
/// With speech omitted, `bin/` holds only the media tools and `models/` is absent or empty.
const BIN_ALLOWED_OMITTED: [&str; 2] = ["ffmpeg.exe", "ffprobe.exe"];
const WORKER_FILE: &str = "liveclip-asr-worker.exe";

/// Budgets come out of archive.py's 180 s total and together stay at the L11a sum of 165 s.
/// L11c-2b1 measured the tool probe, the loaded drain and the full pipeline (worst 21.1 s,
/// 9.1 s and 33.8 s, `migration/l11c-2b1/README.md`) and gave each about twice its worst run;
/// the legacy share is unchanged from L11a.
const RESOURCE_BUDGET: Duration = Duration::from_secs(50);
const LEGACY_BUDGET: Duration = Duration::from_secs(30);
const PIPELINE_BUDGET: Duration = Duration::from_secs(65);
const LOADED_DRAIN_BUDGET: Duration = Duration::from_secs(20);
/// The sum archive.py's 180 s self-test timeout was planned around in L11a.
const BUDGET_TOTAL: Duration = Duration::from_secs(165);
const _: () = assert!(
    RESOURCE_BUDGET.as_secs()
        + LEGACY_BUDGET.as_secs()
        + PIPELINE_BUDGET.as_secs()
        + LOADED_DRAIN_BUDGET.as_secs()
        == BUDGET_TOTAL.as_secs()
        && BUDGET_TOTAL.as_secs() <= 180
);
/// Internal deadlines end this much before their `bounded` limit, so children are stopped and
/// reclaimed by the probe itself rather than abandoned with a timed-out thread.
const DEADLINE_MARGIN: Duration = Duration::from_secs(3);

/// Per-step caps of the tool probe; each is further limited by the group deadline.
const TOOL_STEP_LIMIT: Duration = Duration::from_secs(15);
const ENCODE_STEP_LIMIT: Duration = Duration::from_secs(30);
const WORKER_STEP_LIMIT: Duration = Duration::from_secs(60);
/// The exact build recorded for the approved FFmpeg pins (`migration/r11/README.md:71`).
pub(super) const FFMPEG_VERSION: &str = "9.0.2-essentials_build-www.gyan.dev";
/// The short encode is 2 s; ffprobe must report it within ±100 ms (one video frame at 25 fps is
/// 40 ms, one AAC frame 21.3 ms, so ±100 ms covers muxer rounding but not a truncated file).
const PROBE_MEDIA_MS: u64 = 2_000;
const PROBE_DURATION_TOLERANCE_MS: u64 = 100;
/// 1 s of 16 kHz mono s16le silence.
const PROBE_PCM_SAMPLES: u64 = 16_000;
const WORKER_JSON_LIMIT: u64 = 8 * 1024 * 1024;
/// Probe steps in order. The omitted form (L11b-2) runs only the first four.
pub(super) const PROBE_STEPS: [&str; 5] = [
    "ffmpeg_version",
    "ffmpeg_buildconf",
    "ffmpeg_encode",
    "ffprobe",
    "worker",
];

/// L11a ruling 5 (DESIGN §3.3, §9 item 6): the release pipeline starts from synthetic audio/video
/// that the bundled FFmpeg generates (lavfi `testsrc` + `sine`) in the isolated root, and enters
/// through local import. There is deliberately no loopback-HLS and no recording stage: recording
/// is covered by the same-commit development build and the user's own live run, and the release
/// feature graph must not contain `loopback-fixture` (E1).
pub(super) const PIPELINE_STAGES: [&str; 8] = [
    "synthetic_media",
    "local_import",
    "seal",
    "transcribe",
    "rules",
    "approve",
    "publish",
    "verify_reopen",
];

/// `None` = not run, `Some(Ok(()))` = done, `Some(Err(code))` = failed with a stable code.
pub(super) type StageResult = Option<Result<(), &'static str>>;
type Stages = [StageResult; PIPELINE_STAGES.len()];
#[cfg(test)]
const NOT_RUN: Stages = [None; PIPELINE_STAGES.len()];

pub(super) const TIMEOUT: &str = "liveclip_self_check_timeout";
pub(super) const PANICKED: &str = "liveclip_self_check_panicked";
/// Pipeline stage codes (`migration/l11c-2b1/README.md`). The first failing stage decides.
pub(super) const PIPELINE_SETUP: &str = "liveclip_pipeline_setup_failed";
pub(super) const PIPELINE_MEDIA: &str = "liveclip_pipeline_media_failed";
pub(super) const PIPELINE_IMPORT: &str = "liveclip_pipeline_import_failed";
pub(super) const PIPELINE_SEAL: &str = "liveclip_pipeline_seal_unverified";
pub(super) const PIPELINE_TRANSCRIBE: &str = "liveclip_pipeline_transcribe_failed";
pub(super) const PIPELINE_TRANSCRIPT: &str = "liveclip_pipeline_transcript_invalid";
pub(super) const PIPELINE_RULES: &str = "liveclip_pipeline_rules_failed";
pub(super) const PIPELINE_APPROVE: &str = "liveclip_pipeline_approve_failed";
pub(super) const PIPELINE_PUBLISH: &str = "liveclip_pipeline_publish_failed";
pub(super) const PIPELINE_OUTPUT: &str = "liveclip_pipeline_output_invalid";
pub(super) const PIPELINE_SUBTITLES: &str = "liveclip_pipeline_srt_invalid";
pub(super) const PIPELINE_REOPEN: &str = "liveclip_pipeline_reopen_failed";
/// A stage without a result although every earlier stage was done.
pub(super) const PIPELINE_NOT_RUN: &str = "liveclip_pipeline_stage_not_run";

// Tool probe (resource group). A timed-out step is `Outcome::TimedOut`, never one of these.
/// The probe did not run because an earlier resource condition failed; never decisive.
pub(super) const PROBE_NOT_RUN: &str = "liveclip_tool_probe_not_run";
pub(super) const PROBE_INCOMPLETE: &str = "liveclip_tool_probe_incomplete";
pub(super) const PROBE_SCRATCH: &str = "liveclip_tool_probe_scratch_failed";
pub(super) const FFMPEG_START: &str = "liveclip_ffmpeg_start_failed";
pub(super) const VERSION_MISMATCH: &str = "liveclip_ffmpeg_version_mismatch";
pub(super) const BUILDCONF_MISMATCH: &str = "liveclip_ffmpeg_buildconf_mismatch";
pub(super) const ENCODE_FAILED: &str = "liveclip_ffmpeg_encode_failed";
pub(super) const FFPROBE_FAILED: &str = "liveclip_ffprobe_failed";
pub(super) const FFPROBE_INVALID: &str = "liveclip_ffprobe_output_invalid";
pub(super) const STREAMS_MISSING: &str = "liveclip_ffprobe_streams_missing";
pub(super) const PACKETS_MISSING: &str = "liveclip_ffprobe_packets_missing";
pub(super) const DURATION_MISMATCH: &str = "liveclip_ffprobe_duration_mismatch";
pub(super) const WORKER_START: &str = "liveclip_worker_start_failed";
/// Worker exit 10 (`process.rs:564`): the CPU lacks AVX2/FMA/F16C.
pub(super) const WORKER_CPU: &str = "liveclip_worker_cpu_unsupported";
/// Worker exits 11/12/13: model missing, integrity or format rejected.
pub(super) const WORKER_MODEL: &str = "liveclip_worker_model_rejected";
pub(super) const WORKER_INFERENCE: &str = "liveclip_worker_inference_failed";
pub(super) const WORKER_OUTPUT: &str = "liveclip_worker_output_invalid";
pub(super) const WORKER_ABI: &str = "liveclip_worker_abi_mismatch";
pub(super) const WORKER_BINDING: &str = "liveclip_worker_output_mismatch";

// Loaded drain (shutdown group). Waits past the group deadline are `Outcome::TimedOut`.
/// Resources did not pass, so no export can run; relaxed to `not_applicable` only in debug.
pub(super) const LOADED_RESOURCES: &str = "liveclip_loaded_drain_resources_unavailable";
pub(super) const LOADED_SETUP: &str = "liveclip_loaded_drain_setup_failed";
pub(super) const LOADED_HOST: &str = "liveclip_loaded_drain_host_unavailable";
pub(super) const LOADED_EXPORT: &str = "liveclip_loaded_drain_export_unavailable";
pub(super) const LOADED_MEDIA: &str = "liveclip_loaded_drain_media_failed";
pub(super) const LOADED_IMPORT: &str = "liveclip_loaded_drain_import_failed";
pub(super) const LOADED_REVIEW: &str = "liveclip_loaded_drain_review_failed";
pub(super) const LOADED_SUBMIT: &str = "liveclip_loaded_drain_submit_failed";
pub(super) const LOADED_CLAIM: &str = "liveclip_loaded_drain_claim_missing";
/// The export never reached a work-loop checkpoint before the drain, or the drain found no
/// occupied slot: the drain would not have been loaded.
pub(super) const LOADED_NOT_IN_PROGRESS: &str = "liveclip_loaded_drain_not_in_progress";
pub(super) const LOADED_FINISHED_EARLY: &str = "liveclip_loaded_drain_export_finished_early";
pub(super) const LOADED_NOT_SUSPENDED: &str = "liveclip_loaded_drain_not_suspended";
pub(super) const LOADED_INCOMPLETE: &str = "liveclip_loaded_drain_incomplete";
pub(super) const LOADED_CHECKPOINT: &str = "liveclip_loaded_drain_checkpoint_missing";
pub(super) const UNEXPECTED_FILE: &str = "liveclip_resource_unexpected_file";
pub(super) const LISTING_FAILED: &str = "liveclip_resource_listing_failed";
pub(super) const CPU_MISSING: &str = "liveclip_cpu_feature_missing";
pub(super) const STORE_UNREADABLE: &str = "liveclip_private_store_unreadable";
pub(super) const PIPELINE_RESOURCES: &str = "liveclip_pipeline_resources_unavailable";
pub(super) const DRAIN_INCOMPLETE: &str = "liveclip_drain_incomplete";
/// Omitted form: the declaration is not the speech pair, or a speech artifact did not report
/// `PinUnavailable` (it verified, or failed some other way).
pub(super) const OMISSION_MISMATCH: &str = "liveclip_resource_omission_mismatch";
/// Omitted form: a worker executable or anything under `models/` is present.
pub(super) const OMITTED_PRESENT: &str = "liveclip_resource_omitted_artifact_present";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Verdict {
    pub ok: Value,
    pub code: Option<&'static str>,
}

impl Verdict {
    fn pass() -> Self {
        Self {
            ok: json!(true),
            code: None,
        }
    }

    fn fail(code: &'static str) -> Self {
        Self {
            ok: json!(false),
            code: Some(code),
        }
    }

    /// Not provable in this build. Relaxed to `not_applicable` only in debug.
    fn unproven(debug: bool, code: &'static str) -> Self {
        Self {
            ok: if debug {
                json!("not_applicable")
            } else {
                json!(false)
            },
            code: Some(code),
        }
    }

    pub(super) fn passed(&self) -> bool {
        self.ok == true
    }
}

/// Result of one bounded probe. L11c-2b1 removed `Pending`: every group now collects real
/// evidence, so a missing result is a failure with its own code, and the only debug relaxation
/// left is the unchanged "resources not provable" rule in `judge_pipeline`/`judge_shutdown`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Passed,
    Failed(&'static str),
    TimedOut,
}

fn judge_outcome(outcome: Outcome) -> Verdict {
    match outcome {
        Outcome::Passed => Verdict::pass(),
        Outcome::Failed(code) => Verdict::fail(code),
        Outcome::TimedOut => Verdict::fail(TIMEOUT),
    }
}

/// Run `work` on its own thread. Past `limit` the caller gets a stable timeout code; a panic
/// is reported, not propagated. A timed-out thread is abandoned and the group fails closed.
pub(super) fn bounded<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, &'static str> {
    let (sender, receiver) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("liveclip-self-check".into())
        .spawn(move || {
            let _ = sender.send(work());
        })
        .map_err(|_| PANICKED)?;
    receiver.recv_timeout(limit).map_err(|error| match error {
        mpsc::RecvTimeoutError::Timeout => TIMEOUT,
        mpsc::RecvTimeoutError::Disconnected => PANICKED,
    })
}

/// Folds a bounded probe into an `Outcome`: a timeout stays distinguishable from a failure.
pub(super) fn bounded_outcome(result: Result<Outcome, &'static str>) -> Outcome {
    match result {
        Ok(outcome) => outcome,
        Err(TIMEOUT) => Outcome::TimedOut,
        Err(code) => Outcome::Failed(code),
    }
}

/// Stages run strictly in order, so the first stage that is not done decides the outcome. A
/// stage that hit the group deadline reports a timeout, distinct from a failure.
pub(super) fn pipeline_outcome(stages: &Stages) -> Outcome {
    for stage in stages {
        match stage {
            Some(Ok(())) => {}
            Some(Err(TIMEOUT)) => return Outcome::TimedOut,
            Some(Err(code)) => return Outcome::Failed(code),
            None => return Outcome::Failed(PIPELINE_NOT_RUN),
        }
    }
    Outcome::Passed
}

/// Evidence of one pipeline run. Only `stages` is judged; the rest is reported.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct PipelineRun {
    pub stages: Stages,
    pub ms: [Option<u64>; PIPELINE_STAGES.len()],
    pub transcript_segments: Option<usize>,
    pub rules_candidates: Option<usize>,
    /// `rules_candidate`, or `manual_selection` when the report had no candidate.
    pub selection: Option<&'static str>,
    pub srt_cues: Vec<usize>,
    /// Debug text of the first underlying error, for diagnosis only.
    pub detail: Option<String>,
}

impl PipelineRun {
    fn setup_failed() -> Self {
        let mut run = Self::default();
        run.stages[0] = Some(Err(PIPELINE_SETUP));
        run
    }

    /// Runs stage `index` unless the group deadline passed; records its result and wall time.
    fn step<T>(
        &mut self,
        index: usize,
        deadline: Instant,
        work: impl FnOnce(&mut Self) -> Result<T, &'static str>,
    ) -> Option<T> {
        let started = Instant::now();
        let result = if Instant::now() >= deadline {
            Err(TIMEOUT)
        } else {
            work(self)
        };
        self.ms[index] = Some(millis(started.elapsed()));
        self.stages[index] = Some(result.as_ref().map(|_| ()).map_err(|code| *code));
        result.ok()
    }

    fn fail(&mut self, code: &'static str, error: &impl std::fmt::Debug) -> &'static str {
        self.detail.get_or_insert_with(|| format!("{error:?}"));
        code
    }
}

fn pipeline_json(store_readable: bool, run: &Result<PipelineRun, &'static str>) -> Value {
    let (stages, ms, details) = match run {
        Ok(run) => (
            Value::Object(
                PIPELINE_STAGES
                    .iter()
                    .zip(&run.stages)
                    .map(|(name, stage)| {
                        let state = match stage {
                            None => "not_run",
                            Some(Ok(())) => "done",
                            Some(Err(code)) => *code,
                        };
                        ((*name).to_owned(), json!(state))
                    })
                    .collect(),
            ),
            Value::Object(
                PIPELINE_STAGES
                    .iter()
                    .zip(&run.ms)
                    .map(|(name, ms)| ((*name).to_owned(), json!(ms)))
                    .collect(),
            ),
            json!({
                "transcript_segments": run.transcript_segments,
                "rules_candidates": run.rules_candidates,
                "selection": run.selection,
                "srt_cues": run.srt_cues,
                "detail": run.detail,
            }),
        ),
        Err(code) => (json!({"collection": code}), Value::Null, Value::Null),
    };
    json!({
        "private_store_readable": store_readable,
        "source": "synthetic_ffmpeg_lavfi",
        "container": "mp4",
        "entry": "local_import",
        "loopback_hls": false,
        "outputs": PIPELINE_OUTPUTS.map(|(_, aspect, ..)| aspect),
        "stages": stages,
        "stage_ms": ms,
        "details": details,
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct CpuFeatures {
    pub avx2: bool,
    pub fma: bool,
    pub f16c: bool,
}

impl CpuFeatures {
    fn detect() -> Self {
        #[cfg(target_arch = "x86_64")]
        {
            Self {
                avx2: std::arch::is_x86_feature_detected!("avx2"),
                fma: std::arch::is_x86_feature_detected!("fma"),
                f16c: std::arch::is_x86_feature_detected!("f16c"),
            }
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            Self::default()
        }
    }

    fn complete(self) -> bool {
        self.avx2 && self.fma && self.f16c
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Listing {
    pub bin: Vec<String>,
    pub models: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ResourceEvidence {
    /// `aixkom_self_test::RELEASE_OMITTED`: empty, or (schema 2) the omitted kinds.
    pub omitted: &'static [&'static str],
    /// In `ARTIFACTS` order, after `Resources::verify` and `prepare_speech(true)`.
    pub artifacts: [Result<(), ResourceFailure>; 4],
    /// Collected only when all four artifacts verified. In the omitted form: when both media
    /// tools verified; `bin` lists `bin/`, `models` lists the top level of `models/`.
    pub listing: Option<Result<Listing, ()>>,
    pub cpu: CpuFeatures,
    /// FFmpeg `-version`/`-buildconf`, 2 s libx264+AAC encode, ffprobe, worker ABI and 1 s inference,
    /// folded by `probe_outcome`. `Failed(PROBE_NOT_RUN)` when an earlier condition already failed.
    pub probe: Outcome,
    /// The steps actually run, with their wall time, for the evidence JSON.
    pub probe_steps: Vec<ProbeStep>,
}

fn only_allowed(entries: &[String], allowed: &[&str]) -> bool {
    entries
        .iter()
        .all(|entry| allowed.iter().any(|name| name.eq_ignore_ascii_case(entry)))
}

pub(super) fn judge_resources(debug: bool, evidence: &ResourceEvidence) -> Verdict {
    if !evidence.omitted.is_empty() {
        return judge_omitted_resources(debug, evidence);
    }
    if evidence
        .artifacts
        .contains(&Err(ResourceFailure::PinUnavailable))
    {
        return Verdict::unproven(debug, ResourceFailure::PinUnavailable.code());
    }
    if let Some(Err(failure)) = evidence.artifacts.iter().find(|result| result.is_err()) {
        return Verdict::fail(failure.code());
    }
    let Some(Ok(listing)) = &evidence.listing else {
        return Verdict::fail(LISTING_FAILED);
    };
    if !only_allowed(&listing.bin, &BIN_ALLOWED) || !only_allowed(&listing.models, &MODEL_ALLOWED) {
        return Verdict::fail(UNEXPECTED_FILE);
    }
    if !evidence.cpu.complete() {
        return Verdict::fail(CPU_MISSING);
    }
    judge_outcome(evidence.probe)
}

/// L11b-2 omitted form. The speech pair must really be unavailable and leave no file behind;
/// the media tools and the (still pending) probe are judged exactly as in the full form.
fn judge_omitted_resources(debug: bool, evidence: &ResourceEvidence) -> Verdict {
    if evidence.omitted != SPEECH_OMITTED {
        return Verdict::fail(OMISSION_MISMATCH);
    }
    let (tools, speech) = evidence.artifacts.split_at(2);
    if tools.contains(&Err(ResourceFailure::PinUnavailable)) {
        return Verdict::unproven(debug, ResourceFailure::PinUnavailable.code());
    }
    if let Some(Err(failure)) = tools.iter().find(|result| result.is_err()) {
        return Verdict::fail(failure.code());
    }
    if speech
        .iter()
        .any(|result| *result != Err(ResourceFailure::PinUnavailable))
    {
        return Verdict::fail(OMISSION_MISMATCH);
    }
    let Some(Ok(listing)) = &evidence.listing else {
        return Verdict::fail(LISTING_FAILED);
    };
    if !listing.models.is_empty()
        || listing
            .bin
            .iter()
            .any(|entry| entry.eq_ignore_ascii_case(WORKER_FILE))
    {
        return Verdict::fail(OMITTED_PRESENT);
    }
    if !only_allowed(&listing.bin, &BIN_ALLOWED_OMITTED) {
        return Verdict::fail(UNEXPECTED_FILE);
    }
    if !evidence.cpu.complete() {
        return Verdict::fail(CPU_MISSING);
    }
    judge_outcome(evidence.probe)
}

pub(super) fn judge_legacy(evidence: &Result<LegacySummary, &'static str>) -> Verdict {
    // The legacy group uses only synthetic fixtures, so it is never relaxed, even in debug.
    match evidence {
        Ok(_) => Verdict::pass(),
        Err(code) => Verdict::fail(code),
    }
}

pub(super) fn judge_pipeline(
    debug: bool,
    resources: &Verdict,
    store_readable: bool,
    run: Outcome,
) -> Verdict {
    if !store_readable {
        return Verdict::fail(STORE_UNREADABLE);
    }
    if !resources.passed() {
        return Verdict::unproven(debug, PIPELINE_RESOURCES);
    }
    judge_outcome(run)
}

/// The empty drain is always provable. The loaded drain needs verified media tools for its export,
/// so with resources not passed it is unproven (relaxed only in debug), like the pipeline group.
pub(super) fn judge_shutdown(
    debug: bool,
    empty_drain: bool,
    resources: &Verdict,
    loaded_drain: Outcome,
) -> Verdict {
    if !empty_drain {
        return Verdict::fail(DRAIN_INCOMPLETE);
    }
    if !resources.passed() {
        return Verdict::unproven(debug, LOADED_RESOURCES);
    }
    judge_outcome(loaded_drain)
}

fn kind_name(kind: ArtifactKind) -> &'static str {
    match kind {
        ArtifactKind::Ffmpeg => "ffmpeg",
        ArtifactKind::Ffprobe => "ffprobe",
        ArtifactKind::SpeechWorker => "speech_worker",
        ArtifactKind::SpeechModel => "speech_model",
    }
}

fn names(directory: Option<&Path>) -> Result<Vec<String>, ()> {
    let directory = directory.ok_or(())?;
    std::fs::read_dir(directory)
        .map_err(|_| ())?
        .map(|entry| {
            entry
                .map_err(|_| ())
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
        })
        .collect()
}

/// Like `names`, but an absent directory is empty. Anything there that is not a plain directory
/// (a file, a link or junction) is reported as an entry, so it can never pass as "empty".
fn names_if_present(directory: Option<&Path>) -> Result<Vec<String>, ()> {
    let directory = directory.ok_or(())?;
    match std::fs::symlink_metadata(directory) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(_) => Err(()),
        Ok(metadata) if metadata.is_dir() => names(Some(directory)),
        Ok(_) => Ok(vec![
            directory
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
        ]),
    }
}

/// `scratch` is the isolated data root; the probe works in a fresh directory below it.
fn resource_evidence(
    host: &LiveclipInstance,
    debug: bool,
    scratch: &Path,
    deadline: Instant,
) -> ResourceEvidence {
    // `prepare_speech(true)` verifies pins only; it starts no worker. An absent (omitted) pin
    // records `PinUnavailable` without touching the disk. Each failure is read back below.
    let _ = host.speech().retry_resources();
    let resources = host.resources();
    let omitted = aixkom_self_test::RELEASE_OMITTED;
    let artifacts = ARTIFACTS.map(|kind| resources.path(kind).map(|_| ()));
    let parent = |kind| resources.path(kind).ok().and_then(Path::parent);
    let listing = if omitted.is_empty() {
        artifacts.iter().all(Result::is_ok).then(|| {
            Ok(Listing {
                bin: names(parent(ArtifactKind::SpeechWorker))?,
                models: names(parent(ArtifactKind::SpeechModel))?,
            })
        })
    } else {
        artifacts[..2].iter().all(Result::is_ok).then(|| {
            let bin = parent(ArtifactKind::Ffmpeg);
            let models = bin
                .and_then(Path::parent)
                .map(|liveclip| liveclip.join("models"));
            Ok(Listing {
                bin: names(bin)?,
                models: names_if_present(models.as_deref())?,
            })
        })
    };
    let mut evidence = ResourceEvidence {
        omitted,
        artifacts,
        listing,
        cpu: CpuFeatures::detect(),
        probe: Outcome::Passed,
        probe_steps: Vec::new(),
    };
    // Run the probe only when every other condition already passes, so it never executes an
    // unverified or unexpected file. The same judge decides, with the probe assumed to pass.
    let ready = judge_resources(debug, &evidence).passed();
    evidence.probe = Outcome::Failed(PROBE_NOT_RUN);
    if ready {
        let path = |kind| resources.path(kind).ok();
        let speech = if omitted.is_empty() {
            path(ArtifactKind::SpeechWorker).zip(path(ArtifactKind::SpeechModel))
        } else {
            None
        };
        if let (Some(ffmpeg), Some(ffprobe)) =
            (path(ArtifactKind::Ffmpeg), path(ArtifactKind::Ffprobe))
        {
            let tools = ProbeTools {
                ffmpeg,
                ffprobe,
                speech,
            };
            let expected = if omitted.is_empty() {
                &PROBE_STEPS[..]
            } else {
                &PROBE_STEPS[..4]
            };
            evidence.probe_steps = tool_probe(&tools, scratch, deadline);
            evidence.probe = probe_outcome(&evidence.probe_steps, expected);
        }
    }
    evidence
}

fn resource_json(evidence: &ResourceEvidence) -> Value {
    let artifacts: Map<String, Value> = ARTIFACTS
        .iter()
        .zip(&evidence.artifacts)
        .map(|(kind, result)| {
            let state = result.map_or_else(|failure| failure.code(), |()| "verified");
            (kind_name(*kind).to_owned(), json!(state))
        })
        .collect();
    let listing = match &evidence.listing {
        None => json!("not_checked"),
        Some(Err(())) => json!(LISTING_FAILED),
        Some(Ok(listing)) => json!({"bin": listing.bin, "models": listing.models}),
    };
    let mut value = json!({
        "artifacts": artifacts,
        "listing": listing,
        "cpu": {"avx2": evidence.cpu.avx2, "fma": evidence.cpu.fma, "f16c": evidence.cpu.f16c},
        "probe": {
            "outcome": outcome_json(evidence.probe),
            "steps": steps_json(&evidence.probe_steps),
        },
    });
    if !evidence.omitted.is_empty() {
        value["speech"] = json!("omitted");
        value["omitted"] = json!(evidence.omitted);
    }
    value
}

fn outcome_json(outcome: Outcome) -> Value {
    match outcome {
        Outcome::Passed => json!("done"),
        Outcome::Failed(code) => json!(code),
        Outcome::TimedOut => json!("timeout"),
    }
}

fn steps_json(steps: &[ProbeStep]) -> Value {
    steps
        .iter()
        .map(|step| json!({"step": step.name, "ms": step.ms, "state": outcome_json(step.outcome)}))
        .collect()
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// One bounded probe step and its wall time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ProbeStep {
    pub name: &'static str,
    pub ms: u64,
    pub outcome: Outcome,
}

/// The first step that did not pass decides (a timeout stays a timeout). Otherwise every expected
/// step must be present in order, so a short or reordered record can never pass.
pub(super) fn probe_outcome(steps: &[ProbeStep], expected: &[&str]) -> Outcome {
    if let Some(step) = steps.iter().find(|step| step.outcome != Outcome::Passed) {
        return step.outcome;
    }
    if steps.len() != expected.len()
        || steps
            .iter()
            .zip(expected)
            .any(|(step, name)| step.name != *name)
    {
        return Outcome::Failed(PROBE_INCOMPLETE);
    }
    Outcome::Passed
}

/// The first line must be exactly `ffmpeg version <FFMPEG_VERSION> ...`.
pub(super) fn check_version(stdout: &[u8]) -> Result<(), &'static str> {
    let text = std::str::from_utf8(stdout).map_err(|_| VERSION_MISMATCH)?;
    let mut words = text.lines().next().unwrap_or_default().split_whitespace();
    match (words.next(), words.next(), words.next()) {
        (Some("ffmpeg"), Some("version"), Some(version)) if version == FFMPEG_VERSION => Ok(()),
        _ => Err(VERSION_MISMATCH),
    }
}

/// Whole-token match after the `configuration:` header: GPL and libx264 on, nonfree off.
pub(super) fn check_buildconf(stdout: &[u8]) -> Result<(), &'static str> {
    let text = std::str::from_utf8(stdout).map_err(|_| BUILDCONF_MISMATCH)?;
    let mut tokens = text.split_whitespace();
    if !tokens.any(|token| token == "configuration:") {
        return Err(BUILDCONF_MISMATCH);
    }
    let flags: Vec<&str> = tokens.collect();
    let has = |flag: &str| flags.contains(&flag);
    if has("--enable-gpl") && has("--enable-libx264") && !has("--enable-nonfree") {
        Ok(())
    } else {
        Err(BUILDCONF_MISMATCH)
    }
}

/// ffprobe JSON of the short encode: an h264 video and an aac audio stream, packets for both, and
/// a format duration within `PROBE_DURATION_TOLERANCE_MS` of `PROBE_MEDIA_MS`.
pub(super) fn check_media_probe(stdout: &[u8]) -> Result<(), &'static str> {
    let value: Value = serde_json::from_slice(stdout).map_err(|_| FFPROBE_INVALID)?;
    let streams = value["streams"].as_array().ok_or(FFPROBE_INVALID)?;
    let index = |kind: &str, codec: &str| {
        streams
            .iter()
            .find(|stream| stream["codec_type"] == kind && stream["codec_name"] == codec)
            .and_then(|stream| stream["index"].as_u64())
    };
    let (Some(video), Some(audio)) = (index("video", "h264"), index("audio", "aac")) else {
        return Err(STREAMS_MISSING);
    };
    let packets = value["packets"].as_array().ok_or(PACKETS_MISSING)?;
    let count = |stream: u64| {
        packets
            .iter()
            .filter(|packet| packet["stream_index"].as_u64() == Some(stream))
            .count() as u64
    };
    let (video_packets, audio_packets) = (count(video), count(audio));
    if video_packets == 0 || audio_packets == 0 {
        return Err(PACKETS_MISSING);
    }
    let seconds = value["format"]["duration"]
        .as_str()
        .and_then(|text| text.parse::<f64>().ok())
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0 && *seconds < 86_400.0)
        .ok_or(FFPROBE_INVALID)?;
    let duration_ms = (seconds * 1000.0).round() as u64;
    if duration_ms.abs_diff(PROBE_MEDIA_MS) > PROBE_DURATION_TOLERANCE_MS {
        return Err(DURATION_MISMATCH);
    }
    Ok(())
}

/// Worker exit codes as in `liveclip_host/speech/process.rs:559–591`.
pub(super) fn worker_exit(code: Option<i32>) -> &'static str {
    match code {
        Some(10) => WORKER_CPU,
        Some(11..=13) => WORKER_MODEL,
        _ => WORKER_INFERENCE,
    }
}

/// Same binding fields `process.rs:621–629` enforces. Silence may yield any number of (possibly
/// hallucinated) segments; each must still have ordered integer ticks. Returns the segment count.
pub(super) fn check_worker_output(
    bytes: &[u8],
    samples: u64,
    threads: u64,
) -> Result<u64, &'static str> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| WORKER_OUTPUT)?;
    if value["abi_version"].as_u64() != Some(1) {
        return Err(WORKER_ABI);
    }
    if value["language"] != "zh"
        || value["sample_rate_hz"].as_u64() != Some(16_000)
        || value["samples"].as_u64() != Some(samples)
        || value["threads"].as_u64() != Some(threads)
    {
        return Err(WORKER_BINDING);
    }
    let segments = value["segments"].as_array().ok_or(WORKER_OUTPUT)?;
    let ordered = segments.iter().all(|segment| {
        matches!(
            (segment["start_tick"].as_u64(), segment["end_tick"].as_u64()),
            (Some(start), Some(end)) if start <= end
        )
    });
    if !ordered {
        return Err(WORKER_OUTPUT);
    }
    Ok(segments.len() as u64)
}

/// `clamp(CPU / 4, 1, 4)`, as the speech runtime (`migration/l10b-4/README.md:334`).
fn worker_threads() -> u8 {
    let cpu = thread::available_parallelism().map_or(1, NonZero::get);
    u8::try_from((cpu / 4).clamp(1, 4)).unwrap_or(1)
}

/// Managed start, as `speech/process.rs:412–417`: no inherited environment (so no PATH), and the
/// tool's own verified directory as working directory.
fn tool_command(tool: &Path) -> Command {
    let mut command = Command::new(tool);
    command.env_clear();
    if let Some(directory) = tool.parent() {
        command.current_dir(directory);
    }
    command
}

/// Runs one child in its own Job. The limit is capped by `deadline`; on timeout the handle is
/// dropped, which terminates the Job and waits for the tree, so nothing outlives the step.
fn run_managed(
    command: &mut Command,
    limit: Duration,
    deadline: Instant,
    start_failed: &'static str,
) -> Result<Output, Outcome> {
    let limit = limit.min(deadline.saturating_duration_since(Instant::now()));
    let child = Managed::spawn(command).map_err(|_| Outcome::Failed(start_failed))?;
    child.finish(limit).map_err(|error| {
        if error.kind() == io::ErrorKind::TimedOut {
            Outcome::TimedOut
        } else {
            Outcome::Failed(start_failed)
        }
    })
}

struct ProbeTools<'a> {
    ffmpeg: &'a Path,
    ffprobe: &'a Path,
    /// Worker and model; `None` in the omitted form.
    speech: Option<(&'a Path, &'a Path)>,
}

fn record(
    steps: &mut Vec<ProbeStep>,
    name: &'static str,
    work: impl FnOnce() -> Result<(), Outcome>,
) -> bool {
    let started = Instant::now();
    let outcome = work().err().unwrap_or(Outcome::Passed);
    steps.push(ProbeStep {
        name,
        ms: millis(started.elapsed()),
        outcome,
    });
    outcome == Outcome::Passed
}

fn ffmpeg_info(
    ffmpeg: &Path,
    flag: &str,
    deadline: Instant,
    check: fn(&[u8]) -> Result<(), &'static str>,
) -> Result<(), Outcome> {
    let mut command = tool_command(ffmpeg);
    command.args(["-hide_banner", flag]);
    let output = run_managed(&mut command, TOOL_STEP_LIMIT, deadline, FFMPEG_START)?;
    if !output.status.success() {
        return Err(Outcome::Failed(FFMPEG_START));
    }
    check(&output.stdout).map_err(Outcome::Failed)
}

/// The probe steps in `PROBE_STEPS` order, stopping at the first one that does not pass.
fn tool_probe(tools: &ProbeTools<'_>, scratch: &Path, deadline: Instant) -> Vec<ProbeStep> {
    let mut steps = Vec::new();
    let passed = record(&mut steps, PROBE_STEPS[0], || {
        ffmpeg_info(tools.ffmpeg, "-version", deadline, check_version)
    }) && record(&mut steps, PROBE_STEPS[1], || {
        ffmpeg_info(tools.ffmpeg, "-buildconf", deadline, check_buildconf)
    });
    if !passed {
        return steps;
    }
    let started = Instant::now();
    let Ok(work) = tempfile::Builder::new()
        .prefix("tool-probe-")
        .tempdir_in(scratch)
    else {
        steps.push(ProbeStep {
            name: "scratch",
            ms: millis(started.elapsed()),
            outcome: Outcome::Failed(PROBE_SCRATCH),
        });
        return steps;
    };
    let media = work.path().join("probe.mp4");
    let passed = record(&mut steps, PROBE_STEPS[2], || {
        let mut command = tool_command(tools.ffmpeg);
        command
            .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-n"])
            .args([
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=320x240:rate=25:duration=2",
            ])
            .args([
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=2",
            ])
            .args([
                "-map",
                "0:v:0",
                "-map",
                "1:a:0",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
            ])
            .args([
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-b:a",
                "64k",
                "-shortest",
            ])
            .args(["-movflags", "+faststart", "-f", "mp4"])
            .arg(&media);
        let output = run_managed(&mut command, ENCODE_STEP_LIMIT, deadline, ENCODE_FAILED)?;
        if !output.status.success() || !media.is_file() {
            return Err(Outcome::Failed(ENCODE_FAILED));
        }
        Ok(())
    }) && record(&mut steps, PROBE_STEPS[3], || {
        let mut command = tool_command(tools.ffprobe);
        command
            .args([
                "-v",
                "error",
                "-protocol_whitelist",
                "file",
                "-format_whitelist",
                "mov",
            ])
            .args([
                "-show_entries",
                "format=duration:stream=index,codec_type,codec_name:packet=stream_index",
            ])
            .args(["-of", "json"])
            .arg(&media);
        let output = run_managed(&mut command, TOOL_STEP_LIMIT, deadline, FFPROBE_FAILED)?;
        if !output.status.success() {
            return Err(Outcome::Failed(FFPROBE_FAILED));
        }
        check_media_probe(&output.stdout).map_err(Outcome::Failed)
    });
    if passed && let Some((worker, model)) = tools.speech {
        record(&mut steps, PROBE_STEPS[4], || {
            let threads = worker_threads();
            let pcm = work.path().join("silence.pcm");
            let result = work.path().join("worker.json");
            std::fs::write(&pcm, vec![0_u8; PROBE_PCM_SAMPLES as usize * 2])
                .map_err(|_| Outcome::Failed(PROBE_SCRATCH))?;
            let mut command = tool_command(worker);
            command
                .arg(model)
                .arg(&pcm)
                .arg(&result)
                .arg("zh")
                .arg(threads.to_string());
            let output = run_managed(&mut command, WORKER_STEP_LIMIT, deadline, WORKER_START)?;
            if !output.status.success() {
                return Err(Outcome::Failed(worker_exit(output.status.code())));
            }
            let mut bytes = Vec::new();
            std::fs::File::open(&result)
                .and_then(|file| file.take(WORKER_JSON_LIMIT + 1).read_to_end(&mut bytes))
                .map_err(|_| Outcome::Failed(WORKER_OUTPUT))?;
            if bytes.len() as u64 > WORKER_JSON_LIMIT {
                return Err(Outcome::Failed(WORKER_OUTPUT));
            }
            check_worker_output(&bytes, PROBE_PCM_SAMPLES, u64::from(threads))
                .map(|_| ())
                .map_err(Outcome::Failed)
        });
    }
    steps
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LegacySummary {
    pub state: String,
    pub records: u64,
    pub unresolved: u64,
}

/// Synthetic offline copy in the isolated data root: preview (unproven rejected), confirm, claim,
/// batch write, then re-read the durable batch. The fixture bytes must be unchanged throughout.
fn legacy_evidence(
    host: &LiveclipInstance,
    data_root: &Path,
) -> Result<LegacySummary, &'static str> {
    const SETUP: &str = "liveclip_legacy_fixture_setup_failed";
    const PREVIEW: &str = "liveclip_legacy_preview_failed";
    const CLAIM: &str = "liveclip_legacy_claim_missing";
    const REREAD: &str = "liveclip_legacy_reread_mismatch";
    let root = tempfile::tempdir_in(data_root).map_err(|_| SETUP)?;
    let videos = root.path().join("videos");
    std::fs::create_dir(&videos).map_err(|_| SETUP)?;
    let video = videos.join("fixture.ts");
    let fixture = b"isolated preview fixture";
    std::fs::write(&video, fixture).map_err(|_| SETUP)?;
    let directory = || media_process::DirectoryGuard::open(root.path()).map_err(|_| SETUP);
    let legacy = host.legacy();
    if legacy
        .preview(
            root.path().into(),
            directory()?,
            LegacyRootEvidence::Unproven,
        )
        .is_ok()
    {
        return Err("liveclip_legacy_unproven_root_accepted");
    }
    let ticket = legacy
        .preview(
            root.path().into(),
            directory()?,
            LegacyRootEvidence::UserConfirmedOfflineCopy,
        )
        .map_err(|_| PREVIEW)?;
    let indices: Vec<u32> = ticket
        .report
        .preview
        .records
        .iter()
        .enumerate()
        .filter(|(_, record)| {
            record.isolation_reason.is_none()
                && record.sanitized_payload.is_object()
                && matches!(
                    record.compatibility,
                    LegacyCompatibility::Imported | LegacyCompatibility::MissingReference
                )
        })
        .filter_map(|(index, _)| u32::try_from(index).ok())
        .collect();
    if indices.is_empty() {
        return Err(PREVIEW);
    }
    let receipt = legacy
        .confirm(
            &RevisionRequest {
                request_id: "l11a-self-test-legacy".into(),
                expected_revision: 0,
            },
            &ticket.reference,
            &indices,
        )
        .map_err(|_| "liveclip_legacy_confirm_failed")?;
    let round = host
        .scheduler()
        .dispatch_round(&[TaskKind::Import])
        .map_err(|_| CLAIM)?;
    let work = round
        .claims
        .into_iter()
        .filter_map(Result::ok)
        .find(|work| work.task.lease.identity.task_id == receipt.task_id)
        .ok_or(CLAIM)?;
    let progress = legacy.run(work).map_err(|_| "liveclip_legacy_run_failed")?;
    if !matches!(progress.batch.state.as_str(), "complete" | "partial") || progress.conflicts != 0 {
        return Err("liveclip_legacy_batch_unsettled");
    }
    let reread = host
        .service()
        .legacy_import_progress(&receipt.task_id)
        .map_err(|_| REREAD)?;
    if reread != progress {
        return Err(REREAD);
    }
    if std::fs::read(&video).map_err(|_| "liveclip_legacy_fixture_modified")? != fixture {
        return Err("liveclip_legacy_fixture_modified");
    }
    Ok(LegacySummary {
        state: progress.batch.state,
        records: progress.next_record,
        unresolved: progress.unresolved,
    })
}

/// Synthetic source for the loaded drain. Long enough that the export's render is still running
/// one checkpoint poll (1 s, `liveclip-export/src/work.rs:17`) after its first checkpoint.
const LOADED_SOURCE_VIDEO: &str = "testsrc2=size=1920x1080:rate=30:duration=40";
const LOADED_SOURCE_AUDIO: &str = "sine=frequency=440:sample_rate=48000:duration=40";
const LOADED_SEGMENT_MS: u64 = 38_000;
/// A one-cue SRT gives the review its required transcript; no transcription verdict depends on it.
const LOADED_SRT: &str = "1\n00:00:00,100 --> 00:00:01,100\nself-test\n";
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// How the claimed export ended after the drain began.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ExportEnd {
    Drained,
    OtherSuspension,
    Published,
    Failed,
    TimedOut,
}

/// `None` = still running at the deadline; `Some(None)` = the runner thread ended without a
/// result (panic).
pub(super) fn export_end(
    ended: Option<Option<&liveclip_service::TaskResult<ExportRunOutcome>>>,
) -> ExportEnd {
    match ended {
        None => ExportEnd::TimedOut,
        Some(Some(Ok(ExportRunOutcome::Suspended(CheckpointDecision::Drain)))) => {
            ExportEnd::Drained
        }
        Some(Some(Ok(ExportRunOutcome::Suspended(_)))) => ExportEnd::OtherSuspension,
        Some(Some(Ok(ExportRunOutcome::Published(_)))) => ExportEnd::Published,
        Some(Some(Err(_)) | None) => ExportEnd::Failed,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct DrainSnapshot {
    pub complete: bool,
    pub occupied_slots: usize,
    pub unverified: usize,
}

impl DrainSnapshot {
    fn of(progress: &crate::liveclip_host::drain::HostDrainProgress) -> Self {
        Self {
            complete: progress.complete,
            occupied_slots: progress.occupied_slots,
            unverified: progress.unverified,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LoadedDrainEvidence {
    /// Everything up to the claimed export and the wait for its first checkpoint. `Passed` when
    /// the export was seen in its work loop; `TimedOut` when that wait reached the deadline.
    pub setup: Outcome,
    /// `TaskView.checkpoint` was persisted before `begin_drain` (the store persists one at every
    /// export boundary, `liveclip-store/src/queue.rs:687`), so the drain met a running export.
    pub checkpoint_before_drain: bool,
    pub at_drain: Option<DrainSnapshot>,
    pub end: Option<ExportEnd>,
    /// Last drain progress read after the export ended; `None` if it could not be read.
    pub after: Option<DrainSnapshot>,
    /// The export task is `Paused` (a drain settles it as `WorkCompletion::Paused`,`n    /// `liveclip-service/src/export_execution.rs:442`) with a persisted checkpoint naming this export.
    pub paused_with_checkpoint: bool,
    pub setup_ms: u64,
    pub wait_ms: u64,
    pub drain_ms: u64,
}

impl LoadedDrainEvidence {
    fn failed(setup: Outcome, setup_ms: u64) -> Self {
        Self {
            setup,
            checkpoint_before_drain: false,
            at_drain: None,
            end: None,
            after: None,
            paused_with_checkpoint: false,
            setup_ms,
            wait_ms: 0,
            drain_ms: 0,
        }
    }
}

/// A loaded drain passes only when a running export was drained: it met a work-loop checkpoint
/// and an occupied slot, ended `Suspended(Drain)`, the host then drained completely with nothing
/// unverified (a held stage is the only proof of an empty Job and EOF pipes, `export.rs:97–100`),
/// and the task is paused with its checkpoint, resumable after the next start.
pub(super) fn judge_loaded_drain(evidence: &LoadedDrainEvidence) -> Outcome {
    if evidence.setup != Outcome::Passed {
        return evidence.setup;
    }
    if evidence.end == Some(ExportEnd::Published) {
        return Outcome::Failed(LOADED_FINISHED_EARLY);
    }
    let loaded = evidence
        .at_drain
        .is_some_and(|at| !at.complete && at.occupied_slots > 0);
    if !evidence.checkpoint_before_drain || !loaded {
        return Outcome::Failed(LOADED_NOT_IN_PROGRESS);
    }
    match evidence.end {
        None | Some(ExportEnd::TimedOut) => return Outcome::TimedOut,
        Some(ExportEnd::OtherSuspension | ExportEnd::Failed) => {
            return Outcome::Failed(LOADED_NOT_SUSPENDED);
        }
        Some(ExportEnd::Drained | ExportEnd::Published) => {}
    }
    match evidence.after {
        Some(after) if after.complete && after.unverified == 0 => {}
        // Still draining with nothing unverified at the deadline is a timeout, not a failure.
        Some(after) if !after.complete && after.unverified == 0 => return Outcome::TimedOut,
        _ => return Outcome::Failed(LOADED_INCOMPLETE),
    }
    if !evidence.paused_with_checkpoint {
        return Outcome::Failed(LOADED_CHECKPOINT);
    }
    Outcome::Passed
}

fn snapshot_json(snapshot: Option<DrainSnapshot>) -> Value {
    snapshot.map_or(Value::Null, |s| {
        json!({"complete": s.complete, "occupied_slots": s.occupied_slots, "unverified": s.unverified})
    })
}

fn loaded_json(evidence: &Option<Result<LoadedDrainEvidence, &'static str>>) -> Value {
    match evidence {
        None => json!("not_run"),
        Some(Err(code)) => json!({"collection": code}),
        Some(Ok(e)) => json!({
            "setup": outcome_json(e.setup),
            "checkpoint_before_drain": e.checkpoint_before_drain,
            "at_drain": snapshot_json(e.at_drain),
            "end": e.end.map(|end| format!("{end:?}")),
            "after": snapshot_json(e.after),
            "paused_with_checkpoint": e.paused_with_checkpoint,
            "setup_ms": e.setup_ms,
            "wait_ms": e.wait_ms,
            "drain_ms": e.drain_ms,
        }),
    }
}

struct QuietWake;

impl EventWake for QuietWake {
    fn wake(&self) {}
}

/// The production port set (`liveclip_entry.rs:478–490`) for the isolated drain host.
fn isolated_ports() -> HostPorts {
    HostPorts {
        clock: Arc::new(WallClock),
        wake: Arc::new(QuietWake),
        media_references: Arc::new(NoExternalMedia),
        #[cfg(test)]
        ownership: Arc::new(unused_ports::Unused),
        #[cfg(test)]
        export_directories: Arc::new(unused_ports::Unused),
        #[cfg(test)]
        capture_recovery: None,
    }
}

fn request(id: &str, expected_revision: u64) -> RevisionRequest {
    RevisionRequest {
        request_id: id.into(),
        expected_revision,
    }
}

/// Maps any error of a setup step to its stable code.
fn fail<E>(code: &'static str) -> impl Fn(E) -> Outcome {
    move |_| Outcome::Failed(code)
}

fn file_sha256(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0_u8; 1 << 20];
    loop {
        let count = file.read(&mut buffer).ok()?;
        if count == 0 {
            return Some(format!("{:x}", hash.finalize()));
        }
        hash.update(&buffer[..count]);
    }
}

/// Synthetic media → local import → project, SRT track, rules, approved review → authorized
/// isolated destination → submitted and claimed export. Only existing host and service entries.
fn prepare_loaded_export(
    host: &LiveclipInstance,
    root: &Path,
    published: &Path,
    deadline: Instant,
) -> Result<(String, crate::liveclip_host::scheduler::ClaimedWork), Outcome> {
    host.export()
        .and_then(|export| export.write_ready())
        .map_err(fail(LOADED_EXPORT))?;
    let tools = host
        .resources()
        .media_tools()
        .map_err(fail(LOADED_EXPORT))?;
    let source = root.join("source.ts");
    let mut command = tool_command(&tools.ffmpeg);
    command
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-n"])
        .args([
            "-f",
            "lavfi",
            "-i",
            LOADED_SOURCE_VIDEO,
            "-f",
            "lavfi",
            "-i",
            LOADED_SOURCE_AUDIO,
        ])
        .args([
            "-map",
            "0:v:0",
            "-map",
            "1:a:0",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
        ])
        .args([
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "96k",
            "-shortest",
            "-f",
            "mpegts",
        ])
        .arg(&source);
    let output = run_managed(&mut command, ENCODE_STEP_LIMIT, deadline, LOADED_MEDIA)?;
    if !output.status.success() {
        return Err(Outcome::Failed(LOADED_MEDIA));
    }
    let sha256 = file_sha256(&source).ok_or(Outcome::Failed(LOADED_MEDIA))?;
    let guard = FileGuard::open(&source).map_err(fail(LOADED_IMPORT))?;
    let reference = host
        .register_media_reference(guard, MediaReferencePurpose::LocalImport, "l11c-drain.ts")
        .map_err(fail(LOADED_IMPORT))?;
    let import = host
        .submit_local_import(&TaskSubmission {
            request_id: "l11c-drain-import".into(),
            kind: TaskKind::Import,
            input_version: 1,
            input: json!({"media_refs": [reference]}),
            max_attempts: 1,
        })
        .map_err(fail(LOADED_IMPORT))?;
    let work = host
        .scheduler()
        .dispatch_round(&[TaskKind::Import])
        .map_err(fail(LOADED_IMPORT))?
        .claims
        .into_iter()
        .filter_map(Result::ok)
        .find(|work| work.task.lease.identity.task_id == import.task_id)
        .ok_or(Outcome::Failed(LOADED_IMPORT))?;
    let progress = host.run_local_import(work).map_err(fail(LOADED_IMPORT))?;
    let media_id = progress
        .media_ids
        .first()
        .cloned()
        .ok_or(Outcome::Failed(LOADED_IMPORT))?;
    let service = host.service();
    let project = service
        .create_project(
            &request("l11c-drain-project", 0),
            "l11c-drain",
            std::slice::from_ref(&media_id),
        )
        .map_err(fail(LOADED_REVIEW))?;
    let transcript = service
        .import_srt_with_offset(&request("l11c-drain-srt", 0), &media_id, LOADED_SRT, 0)
        .map_err(fail(LOADED_REVIEW))?;
    let rules = service
        .write_rule_version(
            &request("l11c-drain-rules", 0),
            &RulePackChange::Create {
                display_name: "l11c-drain".into(),
                rules: json!({}),
            },
        )
        .map_err(fail(LOADED_REVIEW))?;
    let draft = service
        .create_draft(&ReviewDraft {
            task_id: import.task_id.clone(),
            project_id: project.project_id,
            media_id: media_id.clone(),
            transcript_id: transcript.transcript_id,
            rule_version_id: rules.rule_version_id,
            plan: ReviewPlan {
                version: 1,
                settings: json!({}),
                segments: vec![PlanSegment {
                    media_id,
                    media_sha256: sha256,
                    source: TimeSpan {
                        start_ms: 0,
                        end_ms: LOADED_SEGMENT_MS,
                    },
                }],
            },
            operator_id: "self-test".into(),
            evidence_segment_ids: vec![],
        })
        .map_err(fail(LOADED_REVIEW))?;
    let approved = service
        .revise(&ReviewUpdate {
            task_id: import.task_id,
            review_id: draft.review_id.clone(),
            expected_revision: draft.revision,
            operator_id: "self-test".into(),
            change: ReviewChange::Approve,
            evidence_segment_ids: vec![],
            reason: String::new(),
        })
        .map_err(fail(LOADED_REVIEW))?;
    let destination_key = host
        .export()
        .and_then(|export| {
            export
                .directories()
                .authorize_destination(published, "l11c-drain")
        })
        .map_err(fail(LOADED_SUBMIT))?;
    let export = service
        .submit_export(
            &request("l11c-drain-export", approved.revision),
            &ExportSubmission {
                review_id: draft.review_id,
                review_revision: approved.revision,
                destination_key,
            },
        )
        .map_err(fail(LOADED_SUBMIT))?;
    let pass = host
        .scheduler()
        .dispatch_round(&[TaskKind::Export])
        .map_err(fail(LOADED_CLAIM))?
        .export
        .ok_or(Outcome::Failed(LOADED_CLAIM))?;
    let (_, work) = pass.run().map_err(fail(LOADED_CLAIM))?;
    let work = work
        .filter(|work| work.task.lease.identity.task_id == export.task_id)
        .ok_or(Outcome::Failed(LOADED_CLAIM))?;
    Ok((export.task_id, work))
}

/// Drains a second, isolated host (own data root under `parent`, same install root and pins)
/// while its synthetic export runs, via `ExportRuntime::run` and `Scheduler::begin_drain`
/// (`migration/l10b-4/README.md:350–355`). The main instance keeps the empty drain.
fn loaded_drain_evidence(
    parent: &Path,
    install: PathBuf,
    manifest: ResourceManifest,
    deadline: Instant,
) -> LoadedDrainEvidence {
    let started = Instant::now();
    let failed =
        |code| LoadedDrainEvidence::failed(Outcome::Failed(code), millis(started.elapsed()));
    let Ok(root) = tempfile::Builder::new()
        .prefix("loaded-drain-")
        .tempdir_in(parent)
    else {
        return failed(LOADED_SETUP);
    };
    let (data, published) = (root.path().join("host"), root.path().join("published"));
    if std::fs::create_dir(&data)
        .and_then(|()| std::fs::create_dir(&published))
        .is_err()
    {
        return failed(LOADED_SETUP);
    }
    let Ok(host) =
        LiveclipHost::new(data, install, manifest, |_, _, _| Ok(isolated_ports())).enter()
    else {
        return failed(LOADED_HOST);
    };
    let (task_id, work) = match prepare_loaded_export(&host, root.path(), &published, deadline) {
        Ok(prepared) => prepared,
        Err(outcome) => return LoadedDrainEvidence::failed(outcome, millis(started.elapsed())),
    };
    let mut evidence = LoadedDrainEvidence::failed(Outcome::Passed, millis(started.elapsed()));
    let (sender, receiver) = mpsc::sync_channel(1);
    let runner = Arc::clone(&host);
    if thread::Builder::new()
        .name("liveclip-self-check-export".into())
        .spawn(move || {
            let _ = sender.send(runner.export().and_then(|export| export.run(work)));
        })
        .is_err()
    {
        return failed(PANICKED);
    }
    let waiting = Instant::now();
    let mut early = None;
    loop {
        match receiver.try_recv() {
            Ok(result) => {
                early = Some(Some(result));
                break;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                early = Some(None);
                break;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if host
            .service()
            .task(&task_id)
            .is_ok_and(|task| task.checkpoint.is_some())
        {
            evidence.checkpoint_before_drain = true;
            break;
        }
        if Instant::now() >= deadline {
            evidence.setup = Outcome::TimedOut;
            break;
        }
        thread::sleep(POLL_INTERVAL);
    }
    evidence.wait_ms = millis(waiting.elapsed());
    // Drain in every case, so a still-running export is stopped and reclaimed before returning.
    let draining = Instant::now();
    evidence.at_drain = host
        .scheduler()
        .begin_drain()
        .ok()
        .map(|progress| DrainSnapshot::of(&progress));
    let ended = early.or_else(|| {
        match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(result) => Some(Some(result)),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => Some(None),
        }
    });
    let end = export_end(ended.as_ref().map(Option::as_ref));
    evidence.end = Some(end);
    loop {
        evidence.after = host
            .scheduler()
            .drain_progress()
            .ok()
            .map(|progress| DrainSnapshot::of(&progress));
        let settled = evidence.after.is_none_or(|after| after.complete);
        if settled || end == ExportEnd::TimedOut || Instant::now() >= deadline {
            break;
        }
        thread::sleep(POLL_INTERVAL);
    }
    evidence.drain_ms = millis(draining.elapsed());
    let export_id = host
        .service()
        .export_receipt(&task_id)
        .map(|receipt| receipt.export_id);
    evidence.paused_with_checkpoint = host.service().task(&task_id).is_ok_and(|task| {
        task.state == TaskState::Paused
            && task.checkpoint.is_some_and(|checkpoint| {
                export_id
                    .as_ref()
                    .is_ok_and(|id| checkpoint.position["export_id"] == id.as_str())
            })
    });
    evidence
}

/// Pipeline source: 4 s of 640×360 video with a 440 Hz tone, muxed as MP4, the main local-import
/// path. A pure tone has no speech, so the transcript may be empty (see `check_transcript`).
const PIPELINE_SOURCE_VIDEO: &str = "testsrc2=size=640x360:rate=25:duration=4";
const PIPELINE_SOURCE_AUDIO: &str = "sine=frequency=440:sample_rate=48000:duration=4";
const PIPELINE_SOURCE_MS: u64 = 4_000;
/// Self-check selection when the rules report has no candidate; inside the sealed media.
const PIPELINE_SEGMENT_MS: (u64, u64) = (500, 3_500);
/// Sealed and rendered durations: one 25 fps frame is 40 ms, one AAC frame 21.3 ms; ±200 ms
/// covers keyframe-aligned cuts and muxer padding but not a truncated or missing segment.
const PIPELINE_DURATION_TOLERANCE_MS: u64 = 200;
/// Destination name, plan aspect and rendered frame size (`liveclip-export/src/media/render.rs:102`).
const PIPELINE_OUTPUTS: [(&str, &str, u64, u64); 2] = [
    ("l11c-original", "original", 640, 360),
    ("l11c-portrait", "9:16", 1080, 1920),
];

/// Worker transcript of the synthetic tone. The worker must have completed every window (the
/// track is `complete`), and every cue must lie on the sealed timeline in order. Text is not
/// judged and zero cues pass: a tone carries no speech.
pub(super) fn check_transcript(
    segments: Option<&Value>,
    duration_ms: u64,
) -> Result<usize, &'static str> {
    let cues = segments
        .and_then(Value::as_array)
        .ok_or(PIPELINE_TRANSCRIPT)?;
    let mut previous = 0;
    for cue in cues {
        let start = cue["time"]["start_ms"].as_u64();
        let end = cue["time"]["end_ms"].as_u64();
        match start.zip(end) {
            Some((start, end)) if start < end && end <= duration_ms && start >= previous => {
                previous = start;
            }
            _ => return Err(PIPELINE_TRANSCRIPT),
        }
    }
    Ok(cues.len())
}

/// ffprobe JSON of a published clip: an H.264 stream of the planned frame size, an AAC stream,
/// and a duration matching the approved segment.
pub(super) fn check_output_probe(
    stdout: &[u8],
    width: u64,
    height: u64,
    expected_ms: u64,
) -> Result<(), &'static str> {
    let value: Value = serde_json::from_slice(stdout).map_err(|_| PIPELINE_OUTPUT)?;
    let streams = value["streams"].as_array().ok_or(PIPELINE_OUTPUT)?;
    let video = streams.iter().any(|stream| {
        stream["codec_type"] == "video"
            && stream["codec_name"] == "h264"
            && stream["width"].as_u64() == Some(width)
            && stream["height"].as_u64() == Some(height)
    });
    let audio = streams
        .iter()
        .any(|stream| stream["codec_type"] == "audio" && stream["codec_name"] == "aac");
    let duration = value["format"]["duration"]
        .as_str()
        .and_then(|text| text.parse::<f64>().ok())
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
        .map(|seconds| (seconds * 1000.0).round() as u64);
    if !video
        || !audio
        || !duration.is_some_and(|ms| ms.abs_diff(expected_ms) <= PIPELINE_DURATION_TOLERANCE_MS)
    {
        return Err(PIPELINE_OUTPUT);
    }
    Ok(())
}

fn srt_time(value: &str) -> Option<u64> {
    let (clock, millis) = value.split_once(',')?;
    let mut parts = clock.split(':');
    let (hours, minutes, seconds) = (parts.next()?, parts.next()?, parts.next()?);
    let digits =
        |part: &str, len: usize| part.len() == len && part.bytes().all(|b| b.is_ascii_digit());
    if parts.next().is_some()
        || !digits(hours, 2)
        || !digits(minutes, 2)
        || !digits(seconds, 2)
        || !digits(millis, 3)
    {
        return None;
    }
    let (hours, minutes, seconds, millis): (u64, u64, u64, u64) = (
        hours.parse().ok()?,
        minutes.parse().ok()?,
        seconds.parse().ok()?,
        millis.parse().ok()?,
    );
    (minutes < 60 && seconds < 60)
        .then_some(((hours * 60 + minutes) * 60 + seconds) * 1000 + millis)
}

/// Structural SRT check. Cues are numbered from 1 without gaps, each has a
/// `HH:MM:SS,mmm --> HH:MM:SS,mmm` line with start < end ≤ `limit_ms`, non-decreasing starts and at
/// least one text line. An empty file is a legal zero-cue SRT (nothing recognised in the tone).
pub(super) fn check_srt(bytes: &[u8], limit_ms: u64) -> Result<usize, &'static str> {
    let text = std::str::from_utf8(bytes).map_err(|_| PIPELINE_SUBTITLES)?;
    let text = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n");
    let (mut count, mut previous) = (0, 0);
    for block in text
        .split("\n\n")
        .map(|block| block.trim_matches('\n'))
        .filter(|block| !block.is_empty())
    {
        let mut lines = block.lines();
        let index = lines
            .next()
            .and_then(|line| line.trim().parse::<usize>().ok());
        let span = lines.next().and_then(|line| {
            let (start, end) = line.trim().split_once(" --> ")?;
            Some((srt_time(start)?, srt_time(end)?))
        });
        let has_text = lines.any(|line| !line.trim().is_empty());
        match (index, span) {
            (Some(index), Some((start, end)))
                if index == count + 1
                    && start < end
                    && end <= limit_ms
                    && start >= previous
                    && has_text =>
            {
                count = index;
                previous = start;
            }
            _ => return Err(PIPELINE_SUBTITLES),
        }
    }
    Ok(count)
}

fn step_code(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Passed => PANICKED,
        Outcome::Failed(code) => code,
        Outcome::TimedOut => TIMEOUT,
    }
}

fn claim_task(
    host: &LiveclipInstance,
    kind: TaskKind,
    task_id: &str,
) -> Option<crate::liveclip_host::scheduler::ClaimedWork> {
    host.scheduler()
        .dispatch_round(&[kind])
        .ok()?
        .claims
        .into_iter()
        .filter_map(Result::ok)
        .find(|work| work.task.lease.identity.task_id == task_id)
}

/// The medium through the existing indexed page reader.
fn find_media(service: &LiveclipService, media_id: &str) -> Option<MediaView> {
    let mut after: Option<String> = None;
    loop {
        let page = service.media(128, after.as_deref()).ok()?;
        let last = page.last()?.media_id.clone();
        if let Some(found) = page.into_iter().find(|media| media.media_id == media_id) {
            return Some(found);
        }
        after = Some(last);
    }
}

/// ffprobe of the published clip, then a full decode of every stream with `-xerror`.
fn verify_clip(
    ffmpeg: &Path,
    ffprobe: &Path,
    clip: &Path,
    (width, height, expected_ms): (u64, u64, u64),
    deadline: Instant,
) -> Result<(), &'static str> {
    let mut probe = tool_command(ffprobe);
    probe
        .args(["-v", "error", "-show_entries"])
        .args([
            "format=duration:stream=codec_type,codec_name,width,height",
            "-of",
            "json",
        ])
        .arg(clip);
    let output =
        run_managed(&mut probe, TOOL_STEP_LIMIT, deadline, PIPELINE_OUTPUT).map_err(step_code)?;
    if !output.status.success() {
        return Err(PIPELINE_OUTPUT);
    }
    check_output_probe(&output.stdout, width, height, expected_ms)?;
    let mut decode = tool_command(ffmpeg);
    decode
        .args(["-hide_banner", "-v", "error", "-xerror", "-nostdin", "-i"])
        .arg(clip)
        .args(["-map", "0", "-f", "null", "-"]);
    let output = run_managed(&mut decode, ENCODE_STEP_LIMIT, deadline, PIPELINE_OUTPUT)
        .map_err(step_code)?;
    if !output.status.success() || !output.stderr.is_empty() {
        return Err(PIPELINE_OUTPUT);
    }
    Ok(())
}

/// Runs the pipeline on a host of its own (data root under `parent`, same install root and pins)
/// through existing host and service entries only, then reopens that data root.
fn pipeline_evidence(
    parent: &Path,
    install: &Path,
    manifest: impl Fn() -> ResourceManifest,
    deadline: Instant,
) -> PipelineRun {
    let mut run = PipelineRun::default();
    pipeline_steps(&mut run, parent, install, manifest, deadline);
    run
}

fn pipeline_steps(
    run: &mut PipelineRun,
    parent: &Path,
    install: &Path,
    manifest: impl Fn() -> ResourceManifest,
    deadline: Instant,
) -> Option<()> {
    let enter = |data: &Path| {
        LiveclipHost::new(data.into(), install.into(), manifest(), |_, _, _| {
            Ok(isolated_ports())
        })
        .enter()
    };
    // synthetic_media: isolated root and host, then the bundled FFmpeg writes the MP4 source.
    let (root, host, source, source_sha256) = run.step(0, deadline, |run| {
        let root = tempfile::Builder::new()
            .prefix("pipeline-")
            .tempdir_in(parent)
            .map_err(|error| run.fail(PIPELINE_SETUP, &error))?;
        for directory in ["host", "published"] {
            std::fs::create_dir(root.path().join(directory))
                .map_err(|error| run.fail(PIPELINE_SETUP, &error))?;
        }
        let host = enter(&root.path().join("host")).map_err(|_| PIPELINE_SETUP)?;
        let tools = host
            .resources()
            .media_tools()
            .map_err(|error| run.fail(PIPELINE_MEDIA, &error))?;
        let source = root.path().join("source.mp4");
        let mut command = tool_command(&tools.ffmpeg);
        command
            .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-n"])
            .args(["-f", "lavfi", "-i", PIPELINE_SOURCE_VIDEO])
            .args(["-f", "lavfi", "-i", PIPELINE_SOURCE_AUDIO])
            .args([
                "-map",
                "0:v:0",
                "-map",
                "1:a:0",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
            ])
            .args([
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-b:a",
                "96k",
                "-shortest",
            ])
            .args(["-f", "mp4"])
            .arg(&source);
        let output = run_managed(&mut command, ENCODE_STEP_LIMIT, deadline, PIPELINE_MEDIA)
            .map_err(step_code)?;
        if !output.status.success() {
            return Err(PIPELINE_MEDIA);
        }
        let sha256 = file_sha256(&source).ok_or(PIPELINE_MEDIA)?;
        Ok((root, host, source, sha256))
    })?;
    let data = root.path().join("host");
    let published = root.path().join("published");
    // local_import: native reference → Import task → host import run.
    let media_id = run.step(1, deadline, |run| {
        let guard = FileGuard::open(&source).map_err(|error| run.fail(PIPELINE_IMPORT, &error))?;
        let reference = host
            .register_media_reference(
                guard,
                MediaReferencePurpose::LocalImport,
                "l11c-pipeline.mp4",
            )
            .map_err(|error| run.fail(PIPELINE_IMPORT, &error))?;
        let ticket = host
            .submit_local_import(&TaskSubmission {
                request_id: "l11c-pipeline-import".into(),
                kind: TaskKind::Import,
                input_version: 1,
                input: json!({"media_refs": [reference]}),
                max_attempts: 1,
            })
            .map_err(|error| run.fail(PIPELINE_IMPORT, &error))?;
        let work = claim_task(&host, TaskKind::Import, &ticket.task_id).ok_or(PIPELINE_IMPORT)?;
        let progress = host
            .run_local_import(work)
            .map_err(|error| run.fail(PIPELINE_IMPORT, &error))?;
        progress.media_ids.first().cloned().ok_or(PIPELINE_IMPORT)
    })?;
    // seal: a sealed, non-recording medium with the source's bytes, previewable as that file.
    let (media_sha256, duration_ms) = run.step(2, deadline, |_| {
        let bytes = std::fs::metadata(&source).map_err(|_| PIPELINE_SEAL)?.len();
        let media = find_media(host.service(), &media_id).ok_or(PIPELINE_SEAL)?;
        let sha256 = media
            .sha256
            .filter(|hash| hash.eq_ignore_ascii_case(&source_sha256))
            .ok_or(PIPELINE_SEAL)?;
        let duration = media.duration_ms.ok_or(PIPELINE_SEAL)?;
        let preview = matches!(
            host.preview_reader(None).resolve(&media_id),
            Ok(PreviewMediaResolution::Ready(ref resolved))
                if resolved.fingerprint.sha256.eq_ignore_ascii_case(&sha256)
                    && resolved.fingerprint.file_bytes == bytes
        );
        let sealed = media.sealed
            && media.recording_id.is_none()
            && media.file_bytes == Some(bytes)
            && duration.abs_diff(PIPELINE_SOURCE_MS) <= PIPELINE_DURATION_TOLERANCE_MS;
        (sealed && preview)
            .then_some((sha256, duration))
            .ok_or(PIPELINE_SEAL)
    })?;
    // transcribe: the real worker and model through the speech runtime's own submit and run.
    let transcript_id = run.step(3, deadline, |run| {
        let speech = host.speech();
        let ticket = speech
            .submit(&TaskSubmission {
                request_id: "l11c-pipeline-speech".into(),
                kind: TaskKind::Transcribe,
                input_version: 1,
                input: json!({"media_id": media_id}),
                max_attempts: 1,
            })
            .map_err(|error| run.fail(PIPELINE_TRANSCRIBE, &error))?;
        let work =
            claim_task(&host, TaskKind::Transcribe, &ticket.task_id).ok_or(PIPELINE_TRANSCRIBE)?;
        let outcome = speech
            .run(work)
            .map_err(|error| run.fail(PIPELINE_TRANSCRIBE, &error))?;
        let transcript_id = match outcome {
            SpeechRunOutcome::Complete { transcript_id, .. } => transcript_id,
            other => return Err(run.fail(PIPELINE_TRANSCRIBE, &other)),
        };
        let track = host
            .service()
            .transcripts(&media_id)
            .map_err(|error| run.fail(PIPELINE_TRANSCRIPT, &error))?
            .into_iter()
            .find(|track| track.transcript_id == transcript_id && track.state == "complete")
            .ok_or(PIPELINE_TRANSCRIPT)?;
        run.transcript_segments = Some(check_transcript(track.segments.as_ref(), duration_ms)?);
        Ok(transcript_id)
    })?;
    // rules: one frozen rules report per output, on the worker transcript.
    let (project_id, rule_version_id, reports) = run.step(4, deadline, |run| {
        let service = host.service();
        let project = service
            .create_project(
                &request("l11c-pipeline-project", 0),
                "l11c-pipeline",
                std::slice::from_ref(&media_id),
            )
            .map_err(|error| run.fail(PIPELINE_RULES, &error))?;
        let pack: liveclip_rules::RulePack =
            serde_json::from_value(json!({"products": [{"id": "selfcheck", "name": "自检商品"}]}))
                .map_err(|error| run.fail(PIPELINE_RULES, &error))?;
        let canonical = pack
            .canonical()
            .map_err(|error| run.fail(PIPELINE_RULES, &error))?;
        let rules =
            serde_json::to_value(canonical).map_err(|error| run.fail(PIPELINE_RULES, &error))?;
        let version = service
            .write_rule_version(
                &request("l11c-pipeline-rules", 0),
                &RulePackChange::Create {
                    display_name: "l11c-pipeline".into(),
                    rules,
                },
            )
            .map_err(|error| run.fail(PIPELINE_RULES, &error))?;
        let mut reports = Vec::new();
        for (name, ..) in PIPELINE_OUTPUTS {
            let ticket = service
                .submit(&TaskSubmission {
                    request_id: format!("{name}-rules"),
                    kind: TaskKind::Rules,
                    input_version: 1,
                    input: json!({"media_id": media_id, "transcript_id": transcript_id,
                        "rule_version_id": version.rule_version_id}),
                    max_attempts: 1,
                })
                .map_err(|error| run.fail(PIPELINE_RULES, &error))?;
            let work = claim_task(&host, TaskKind::Rules, &ticket.task_id).ok_or(PIPELINE_RULES)?;
            let report = host
                .run_rules(work)
                .map_err(|error| run.fail(PIPELINE_RULES, &error))?;
            if report.transcript_revision_id != transcript_id
                || report.rule_version_id != version.rule_version_id
            {
                return Err(PIPELINE_RULES);
            }
            reports.push((ticket.task_id, report));
        }
        run.rules_candidates = reports.first().map(|(_, report)| report.candidates.len());
        Ok((project.project_id, version.rule_version_id, reports))
    })?;
    // approve: a draft from each report (its first candidate, else the self-check's manual
    // selection with no evidence, which `create_rules_draft` accepts), then an explicit approval.
    let approved = run.step(5, deadline, |run| {
        let mut approved = Vec::new();
        for ((name, aspect, ..), (task_id, report)) in PIPELINE_OUTPUTS.iter().zip(&reports) {
            let (source, evidence, selection) = match report.candidates.first() {
                Some(candidate) => (
                    candidate.time.clone(),
                    candidate.evidence_segment_ids.clone(),
                    "rules_candidate",
                ),
                None => (
                    TimeSpan {
                        start_ms: PIPELINE_SEGMENT_MS.0,
                        end_ms: PIPELINE_SEGMENT_MS.1,
                    },
                    Vec::new(),
                    "manual_selection",
                ),
            };
            run.selection = Some(selection);
            let length = source.end_ms.saturating_sub(source.start_ms);
            let draft = host
                .create_rules_draft(
                    &request(&format!("{name}-draft"), 0),
                    &ReviewDraft {
                        task_id: task_id.clone(),
                        project_id: project_id.clone(),
                        media_id: media_id.clone(),
                        transcript_id: transcript_id.clone(),
                        rule_version_id: rule_version_id.clone(),
                        plan: ReviewPlan {
                            version: 1,
                            settings: json!({"aspect": aspect, "subtitles": "srt"}),
                            segments: vec![PlanSegment {
                                media_id: media_id.clone(),
                                media_sha256: media_sha256.clone(),
                                source,
                            }],
                        },
                        operator_id: "self-test".into(),
                        evidence_segment_ids: evidence.clone(),
                    },
                )
                .map_err(|error| run.fail(PIPELINE_APPROVE, &error))?;
            let receipt = host
                .service()
                .revise(&ReviewUpdate {
                    task_id: task_id.clone(),
                    review_id: draft.review_id.clone(),
                    expected_revision: draft.revision,
                    operator_id: "self-test".into(),
                    change: ReviewChange::Approve,
                    evidence_segment_ids: evidence,
                    reason: String::new(),
                })
                .map_err(|error| run.fail(PIPELINE_APPROVE, &error))?;
            approved.push((draft.review_id, receipt.revision, length));
        }
        Ok(approved)
    })?;
    // publish: each approved review exported to its own authorized isolated destination.
    let receipts: Vec<ExportReceipt> = run.step(6, deadline, |run| {
        let export = host
            .export()
            .map_err(|error| run.fail(PIPELINE_PUBLISH, &error))?;
        let mut receipts = Vec::new();
        for ((name, ..), (review_id, revision, _)) in PIPELINE_OUTPUTS.iter().zip(&approved) {
            let destination_key = export
                .directories()
                .authorize_destination(&published, name)
                .map_err(|error| run.fail(PIPELINE_PUBLISH, &error))?;
            let ticket = host
                .service()
                .submit_export(
                    &request(&format!("{name}-export"), *revision),
                    &ExportSubmission {
                        review_id: review_id.clone(),
                        review_revision: *revision,
                        destination_key,
                    },
                )
                .map_err(|error| run.fail(PIPELINE_PUBLISH, &error))?;
            let pass = host
                .scheduler()
                .dispatch_round(&[TaskKind::Export])
                .map_err(|error| run.fail(PIPELINE_PUBLISH, &error))?
                .export
                .ok_or(PIPELINE_PUBLISH)?;
            let (_, work) = pass
                .run()
                .map_err(|error| run.fail(PIPELINE_PUBLISH, &error))?;
            let work = work
                .filter(|work| work.task.lease.identity.task_id == ticket.task_id)
                .ok_or(PIPELINE_PUBLISH)?;
            let outcome = export.run(work).map_err(|error| {
                // Diagnosis only: which output, and what the store recorded for it.
                let receipt = host.service().export_receipt(&ticket.task_id);
                let task = host.service().task(&ticket.task_id).map(|task| task.error);
                run.fail(PIPELINE_PUBLISH, &(name, error, receipt, task))
            })?;
            let ExportRunOutcome::Published(receipt) = outcome else {
                return Err(PIPELINE_PUBLISH);
            };
            if receipt.state != "published"
                || receipt.items.len() != 3
                || receipt.items.iter().any(|item| item.state != "published")
            {
                return Err(run.fail(PIPELINE_PUBLISH, &receipt));
            }
            receipts.push(receipt);
        }
        Ok(receipts)
    })?;
    // verify_reopen: every published file matches its receipt; clips pass ffprobe and a full
    // decode, SRTs are structurally valid; then the host is closed and its data root reopened.
    run.step(7, deadline, move |run| {
        let tools = host
            .resources()
            .media_tools()
            .map_err(|error| run.fail(PIPELINE_OUTPUT, &error))?;
        for (((name, _, width, height), (_, _, length)), receipt) in
            PIPELINE_OUTPUTS.iter().zip(&approved).zip(&receipts)
        {
            let directory = published.join(name);
            let mut cues = None;
            for item in &receipt.items {
                let path = directory.join(&item.relative_path);
                let bytes = std::fs::metadata(&path)
                    .map_err(|error| run.fail(PIPELINE_OUTPUT, &error))?
                    .len();
                let hashed = file_sha256(&path);
                if item.file_bytes != Some(bytes)
                    || !item.sha256.as_deref().is_some_and(|expected| {
                        hashed
                            .as_deref()
                            .is_some_and(|actual| actual.eq_ignore_ascii_case(expected))
                    })
                {
                    return Err(run.fail(PIPELINE_OUTPUT, item));
                }
                match item.kind.as_str() {
                    "video" => verify_clip(
                        &tools.ffmpeg,
                        &tools.ffprobe,
                        &path,
                        (*width, *height, *length),
                        deadline,
                    )?,
                    "subtitles" => {
                        let bytes = std::fs::read(&path)
                            .map_err(|error| run.fail(PIPELINE_SUBTITLES, &error))?;
                        cues = Some(check_srt(&bytes, *length)?);
                    }
                    _ => {}
                }
            }
            run.srt_cues.push(cues.ok_or(PIPELINE_SUBTITLES)?);
        }
        drop(host);
        let reopened = enter(&data).map_err(|_| PIPELINE_REOPEN)?;
        let service = reopened.service();
        let exports = service
            .exports()
            .map_err(|error| run.fail(PIPELINE_REOPEN, &error))?;
        let history = receipts.iter().all(|receipt| {
            exports
                .iter()
                .any(|stored| stored.export_id == receipt.export_id && stored.state == "published")
        });
        let track = service
            .transcripts(&media_id)
            .map_err(|error| run.fail(PIPELINE_REOPEN, &error))?
            .iter()
            .any(|track| track.transcript_id == transcript_id && track.state == "complete");
        let media = find_media(service, &media_id).is_some_and(|media| {
            media.sealed && media.sha256.as_deref() == Some(media_sha256.as_str())
        });
        (history && track && media)
            .then_some(())
            .ok_or(PIPELINE_REOPEN)
    })
}

fn group(verdict: &Verdict, evidence: Value) -> Value {
    json!({"ok": verdict.ok, "code": verdict.code, "evidence": evidence})
}

pub(super) fn run(context: &Context<'_>) -> Value {
    let Ok(host) = liveclip_entry::enter(context) else {
        return json!({"ok": false, "reason": "liveclip_entry_unavailable"});
    };
    let debug = cfg!(debug_assertions);
    let data_root: PathBuf = context.state.info.data_root.clone();
    let resource_evidence = bounded(RESOURCE_BUDGET, {
        let host = Arc::clone(&host);
        let root = data_root.clone();
        let deadline = Instant::now() + RESOURCE_BUDGET.saturating_sub(DEADLINE_MARGIN);
        move || resource_evidence(&host, debug, &root, deadline)
    });
    let resources = resource_evidence.as_ref().map_or_else(
        |code| Verdict::fail(code),
        |evidence| judge_resources(debug, evidence),
    );
    let legacy_evidence = bounded(LEGACY_BUDGET, {
        let host = Arc::clone(&host);
        let root = data_root.clone();
        move || legacy_evidence(&host, &root)
    })
    .and_then(|evidence| evidence);
    let legacy = judge_legacy(&legacy_evidence);
    let store_readable = host.service().snapshot().is_ok();
    // The pipeline needs verified tools, worker and model; it runs on its own isolated host.
    let stages = if resources.passed() && store_readable {
        bounded(PIPELINE_BUDGET, {
            let root = data_root.clone();
            let deadline = Instant::now() + PIPELINE_BUDGET.saturating_sub(DEADLINE_MARGIN);
            move || match install_root() {
                Some(install) => {
                    pipeline_evidence(&root, &install, ResourceManifest::release, deadline)
                }
                None => PipelineRun::setup_failed(),
            }
        })
    } else {
        Ok(PipelineRun::default())
    };
    let run = bounded_outcome(
        stages
            .as_ref()
            .map(|run| pipeline_outcome(&run.stages))
            .map_err(|code| *code),
    );
    let pipeline = judge_pipeline(debug, &resources, store_readable, run);
    // The loaded drain needs verified media tools; it runs on its own isolated host.
    let loaded_evidence = resources.passed().then(|| {
        bounded(LOADED_DRAIN_BUDGET, {
            let root = data_root.clone();
            let deadline = Instant::now() + LOADED_DRAIN_BUDGET.saturating_sub(DEADLINE_MARGIN);
            move || match install_root() {
                Some(install) => {
                    loaded_drain_evidence(&root, install, ResourceManifest::release(), deadline)
                }
                None => LoadedDrainEvidence::failed(Outcome::Failed(LOADED_HOST), 0),
            }
        })
    });
    let loaded = match &loaded_evidence {
        None => Outcome::Failed(LOADED_RESOURCES),
        Some(Ok(evidence)) => judge_loaded_drain(evidence),
        Some(Err(code)) => bounded_outcome(Err(*code)),
    };
    // Draining closes the scheduler gate, so it runs after every other group.
    let empty_drain = host.scheduler().begin_drain().is_ok()
        && host
            .scheduler()
            .drain_progress()
            .is_ok_and(|progress| progress.complete);
    let shutdown = judge_shutdown(debug, empty_drain, &resources, loaded);
    let verdicts: Map<String, Value> = aixkom_self_test::LIVECLIP_GROUPS
        .iter()
        .zip([&resources, &legacy, &pipeline, &shutdown])
        .map(|(name, verdict)| ((*name).to_owned(), verdict.ok.clone()))
        .collect();
    json!({
        "ok": aixkom_self_test::passed(&Value::Object(verdicts)),
        "liveclip_resources_ok": group(&resources, resource_evidence.as_ref().map_or_else(
            |code| json!({"collection": code}), resource_json)),
        "legacy_fixture_ok": group(&legacy, match &legacy_evidence {
            Ok(summary) => json!({"batch_state": summary.state, "records": summary.records,
                "unresolved": summary.unresolved}),
            Err(code) => json!({"failed_at": code}),
        }),
        "liveclip_pipeline_ok": group(&pipeline, pipeline_json(store_readable, &stages)),
        "liveclip_shutdown_ok": group(&shutdown, json!({
            "isolated_empty_drain": empty_drain,
            "loaded_drain": loaded_json(&loaded_evidence),
        })),
    })
}

/// The production install root (`liveclip_entry.rs:468–471`).
fn install_root() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()?
        .parent()
        .map(Path::to_path_buf)
}

#[cfg(test)]
mod unused_ports {
    //! Test builds of `HostPorts` carry two more ports, which the host only uses when a capture
    //! recovery fixture is installed (`liveclip_host/mod.rs:276–311`). The isolated drain host
    //! installs none, so these are never called; they refuse if they ever are.
    use liveclip_service::{
        CheckedExportItem, ErrorCode, ExportDirectoryPort, ExportPublication, FileFingerprint,
        TaskError, TaskResult, WriteScope, WriterGuard, WriterOwnershipPort,
    };
    use std::path::PathBuf;

    pub(super) struct Unused;

    fn refused<T>() -> TaskResult<T> {
        Err(TaskError {
            code: ErrorCode::CapabilityUnavailable,
            message: "liveclip_self_check_port_unused".into(),
            retryable: false,
            retry_at_ms: None,
        })
    }

    impl WriterOwnershipPort for Unused {
        fn acquire(&self, _: &WriteScope) -> TaskResult<Box<dyn WriterGuard>> {
            refused()
        }
    }

    impl ExportDirectoryPort for Unused {
        fn allocate_staging(&self, _: &str, _: &str) -> TaskResult<(String, PathBuf)> {
            refused()
        }
        fn verify_staging(&self, _: &str, _: &[CheckedExportItem]) -> TaskResult<FileFingerprint> {
            refused()
        }
        fn final_fingerprint(&self, _: &ExportPublication) -> TaskResult<Option<FileFingerprint>> {
            refused()
        }
        fn publish_no_replace(&self, _: &ExportPublication) -> TaskResult<()> {
            refused()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_CPU: CpuFeatures = CpuFeatures {
        avx2: true,
        fma: true,
        f16c: true,
    };

    fn complete() -> ResourceEvidence {
        ResourceEvidence {
            omitted: &[],
            artifacts: [Ok(()); 4],
            listing: Some(Ok(Listing {
                bin: BIN_ALLOWED.map(str::to_owned).to_vec(),
                models: MODEL_ALLOWED.map(str::to_owned).to_vec(),
            })),
            cpu: ALL_CPU,
            probe: Outcome::Passed,
            probe_steps: vec![],
        }
    }

    fn both(check: impl Fn(bool)) {
        check(true);
        check(false);
    }

    const UNAVAILABLE: Result<(), ResourceFailure> = Err(ResourceFailure::PinUnavailable);

    /// L11b-2 omitted form with every condition met (probe passing only for the sake of the test).
    fn omitted_complete() -> ResourceEvidence {
        ResourceEvidence {
            omitted: &SPEECH_OMITTED,
            artifacts: [Ok(()), Ok(()), UNAVAILABLE, UNAVAILABLE],
            listing: Some(Ok(Listing {
                bin: BIN_ALLOWED_OMITTED.map(str::to_owned).to_vec(),
                models: vec![],
            })),
            cpu: ALL_CPU,
            probe: Outcome::Passed,
            probe_steps: vec![],
        }
    }

    #[test]
    fn omitted_form_passes_only_with_both_speech_pins_unavailable_and_no_speech_files() {
        both(|debug| assert_eq!(judge_resources(debug, &omitted_complete()), Verdict::pass()));
        let mut upper = omitted_complete();
        upper.listing = Some(Ok(Listing {
            bin: vec!["FFMPEG.EXE".into(), "FFProbe.exe".into()],
            models: vec![],
        }));
        assert!(judge_resources(false, &upper).passed());
        // The full-form rules would reject this evidence: the two forms do not leak into each other.
        let mut full = omitted_complete();
        full.omitted = &[];
        assert_eq!(
            judge_resources(false, &full),
            Verdict::fail("liveclip_resource_pin_unavailable")
        );
    }

    #[test]
    fn omitted_form_rejects_a_speech_artifact_that_is_not_pin_unavailable() {
        for slot in 2..4 {
            for state in [
                Ok(()),
                Err(ResourceFailure::NotChecked),
                Err(ResourceFailure::Missing),
                Err(ResourceFailure::HashMismatch),
                Err(ResourceFailure::ReadFailed),
            ] {
                let mut evidence = omitted_complete();
                evidence.artifacts[slot] = state;
                both(|debug| {
                    assert_eq!(
                        judge_resources(debug, &evidence),
                        Verdict::fail(OMISSION_MISMATCH)
                    )
                });
            }
        }
        let mut verified = omitted_complete();
        verified.artifacts = [Ok(()); 4];
        both(|debug| {
            assert_eq!(
                judge_resources(debug, &verified),
                Verdict::fail(OMISSION_MISMATCH)
            )
        });
    }

    #[test]
    fn omitted_declaration_must_be_exactly_the_speech_pair() {
        for omitted in [
            &["speech_worker"][..],
            &["speech_model"],
            &["speech_model", "speech_worker"],
            &["speech_worker", "speech_model", "speech_model"],
            &["ffmpeg", "ffprobe"],
        ] {
            let mut evidence = omitted_complete();
            evidence.omitted = omitted;
            both(|debug| {
                assert_eq!(
                    judge_resources(debug, &evidence),
                    Verdict::fail(OMISSION_MISMATCH)
                )
            });
        }
    }

    #[test]
    fn omitted_form_rejects_worker_model_and_unexpected_files() {
        for (bin, models, code) in [
            (
                vec!["ffmpeg.exe", "ffprobe.exe", "liveclip-asr-worker.exe"],
                vec![],
                OMITTED_PRESENT,
            ),
            (
                vec!["ffmpeg.exe", "LIVECLIP-ASR-WORKER.EXE"],
                vec![],
                OMITTED_PRESENT,
            ),
            (
                vec!["ffmpeg.exe", "ffprobe.exe"],
                vec!["whisper"],
                OMITTED_PRESENT,
            ),
            (
                vec!["ffmpeg.exe", "ffprobe.exe"],
                vec!["ggml-model.bin"],
                OMITTED_PRESENT,
            ),
            (
                vec!["ffmpeg.exe", "ffprobe.exe", "avcodec-61.dll"],
                vec![],
                UNEXPECTED_FILE,
            ),
            (
                vec!["ffmpeg.exe", "ffprobe.exe.bak"],
                vec![],
                UNEXPECTED_FILE,
            ),
        ] {
            let mut evidence = omitted_complete();
            evidence.listing = Some(Ok(Listing {
                bin: bin.into_iter().map(str::to_owned).collect(),
                models: models.into_iter().map(str::to_owned).collect(),
            }));
            both(|debug| assert_eq!(judge_resources(debug, &evidence), Verdict::fail(code)));
        }
        for listing in [None, Some(Err(()))] {
            let mut evidence = omitted_complete();
            evidence.listing = listing;
            both(|debug| {
                assert_eq!(
                    judge_resources(debug, &evidence),
                    Verdict::fail(LISTING_FAILED)
                )
            });
        }
    }

    #[test]
    fn omitted_form_keeps_tool_cpu_and_probe_rules() {
        for slot in 0..2 {
            let mut evidence = omitted_complete();
            evidence.artifacts[slot] = UNAVAILABLE;
            assert_eq!(
                judge_resources(false, &evidence),
                Verdict::fail("liveclip_resource_pin_unavailable")
            );
            assert_eq!(judge_resources(true, &evidence).ok, json!("not_applicable"));
            evidence.artifacts[slot] = Err(ResourceFailure::HashMismatch);
            both(|debug| {
                assert_eq!(
                    judge_resources(debug, &evidence),
                    Verdict::fail("liveclip_resource_hash_mismatch")
                )
            });
        }
        let mut evidence = omitted_complete();
        evidence.cpu.avx2 = false;
        both(|debug| {
            assert_eq!(
                judge_resources(debug, &evidence),
                Verdict::fail(CPU_MISSING)
            )
        });
        // The omitted form runs the four media-tool steps and is judged by the same probe rules.
        let mut evidence = omitted_complete();
        evidence.probe = Outcome::Failed(VERSION_MISMATCH);
        both(|debug| {
            assert_eq!(
                judge_resources(debug, &evidence),
                Verdict::fail(VERSION_MISMATCH)
            )
        });
        evidence.probe = Outcome::Failed(PROBE_NOT_RUN);
        both(|debug| assert!(!judge_resources(debug, &evidence).passed()));
        evidence.probe = Outcome::TimedOut;
        both(|debug| assert_eq!(judge_resources(debug, &evidence), Verdict::fail(TIMEOUT)));
    }

    #[test]
    fn omitted_evidence_json_reports_speech_omitted() {
        let value = resource_json(&omitted_complete());
        assert_eq!(value["speech"], "omitted");
        assert_eq!(value["omitted"], json!(["speech_worker", "speech_model"]));
        assert_eq!(
            value["artifacts"]["speech_worker"],
            "liveclip_resource_pin_unavailable"
        );
        assert_eq!(value["artifacts"]["ffmpeg"], "verified");
        let full = resource_json(&complete());
        assert!(full.get("speech").is_none() && full.get("omitted").is_none());
    }

    #[test]
    fn models_directory_is_empty_only_when_absent_or_an_empty_directory() {
        let root = tempfile::tempdir().unwrap();
        let models = root.path().join("models");
        assert_eq!(names_if_present(Some(&models)), Ok(vec![]));
        std::fs::create_dir(&models).unwrap();
        assert_eq!(names_if_present(Some(&models)), Ok(vec![]));
        std::fs::create_dir(models.join("whisper")).unwrap();
        assert_eq!(
            names_if_present(Some(&models)),
            Ok(vec!["whisper".to_owned()])
        );
        let file = root.path().join("models-file");
        std::fs::write(&file, b"").unwrap();
        assert_eq!(
            names_if_present(Some(&file)),
            Ok(vec!["models-file".to_owned()])
        );
        assert_eq!(names_if_present(None), Err(()));
    }

    #[test]
    fn resources_pass_only_with_every_condition_met() {
        both(|debug| assert_eq!(judge_resources(debug, &complete()), Verdict::pass()));
        let mut upper = complete();
        upper.listing = Some(Ok(Listing {
            bin: vec!["FFMPEG.EXE".into()],
            models: vec!["GGML-Model.bin".into()],
        }));
        assert!(judge_resources(false, &upper).passed());
    }

    #[test]
    fn missing_pin_is_relaxed_only_in_debug() {
        for slot in 0..4 {
            let mut evidence = complete();
            evidence.artifacts[slot] = Err(ResourceFailure::PinUnavailable);
            assert_eq!(
                judge_resources(true, &evidence),
                Verdict {
                    ok: json!("not_applicable"),
                    code: Some("liveclip_resource_pin_unavailable")
                }
            );
            assert_eq!(
                judge_resources(false, &evidence),
                Verdict::fail("liveclip_resource_pin_unavailable")
            );
        }
    }

    #[test]
    fn pin_mismatch_and_artifact_failures_fail_in_every_build() {
        for failure in [
            ResourceFailure::NotChecked,
            ResourceFailure::Missing,
            ResourceFailure::UnsafePath,
            ResourceFailure::SizeMismatch,
            ResourceFailure::HashMismatch,
            ResourceFailure::ReadFailed,
        ] {
            for slot in 0..4 {
                let mut evidence = complete();
                evidence.artifacts[slot] = Err(failure);
                both(|debug| {
                    assert_eq!(
                        judge_resources(debug, &evidence),
                        Verdict::fail(failure.code())
                    )
                });
            }
        }
    }

    #[test]
    fn unexpected_or_unlisted_files_fail() {
        for (bin, models) in [
            (
                vec!["ffmpeg.exe".to_owned(), "avcodec-61.dll".into()],
                vec![],
            ),
            (
                vec!["ffmpeg.exe".into()],
                vec!["ggml-model.bin".into(), "extra.bin".into()],
            ),
            (vec!["ffmpeg.exe.bak".into()], vec![]),
        ] {
            let mut evidence = complete();
            evidence.listing = Some(Ok(Listing { bin, models }));
            both(|debug| {
                assert_eq!(
                    judge_resources(debug, &evidence),
                    Verdict::fail(UNEXPECTED_FILE)
                )
            });
        }
        for listing in [None, Some(Err(()))] {
            let mut evidence = complete();
            evidence.listing = listing;
            both(|debug| {
                assert_eq!(
                    judge_resources(debug, &evidence),
                    Verdict::fail(LISTING_FAILED)
                )
            });
        }
    }

    #[test]
    fn each_missing_cpu_feature_fails() {
        for cpu in [
            CpuFeatures {
                avx2: false,
                ..ALL_CPU
            },
            CpuFeatures {
                fma: false,
                ..ALL_CPU
            },
            CpuFeatures {
                f16c: false,
                ..ALL_CPU
            },
        ] {
            let mut evidence = complete();
            evidence.cpu = cpu;
            both(|debug| {
                assert_eq!(
                    judge_resources(debug, &evidence),
                    Verdict::fail(CPU_MISSING)
                )
            });
        }
    }

    #[test]
    fn probe_timeout_failure_and_pending_are_never_true() {
        let mut evidence = complete();
        evidence.probe = Outcome::TimedOut;
        both(|debug| assert_eq!(judge_resources(debug, &evidence), Verdict::fail(TIMEOUT)));
        evidence.probe = Outcome::Failed("liveclip_worker_abi_mismatch");
        both(|debug| {
            assert_eq!(
                judge_resources(debug, &evidence),
                Verdict::fail("liveclip_worker_abi_mismatch")
            )
        });
        // A probe that did not run is never true, and is not relaxed in debug either.
        evidence.probe = Outcome::Failed(PROBE_NOT_RUN);
        both(|debug| {
            assert_eq!(
                judge_resources(debug, &evidence),
                Verdict::fail(PROBE_NOT_RUN)
            )
        });
    }

    #[test]
    fn bounded_reports_timeout_and_panic_with_stable_codes() {
        assert_eq!(bounded(Duration::from_secs(5), || 7), Ok(7));
        assert_eq!(
            bounded(Duration::from_millis(50), || thread::sleep(
                Duration::from_secs(2)
            )),
            Err(TIMEOUT)
        );
        assert_eq!(
            bounded(Duration::from_secs(5), || -> () { panic!("injected") }),
            Err(PANICKED)
        );
    }

    #[test]
    fn legacy_is_never_relaxed() {
        let summary = LegacySummary {
            state: "partial".into(),
            records: 1,
            unresolved: 1,
        };
        assert_eq!(judge_legacy(&Ok(summary)), Verdict::pass());
        for code in [
            "liveclip_legacy_unproven_root_accepted",
            "liveclip_legacy_claim_missing",
            "liveclip_legacy_fixture_modified",
            TIMEOUT,
        ] {
            assert_eq!(judge_legacy(&Err(code)), Verdict::fail(code));
        }
    }

    #[test]
    fn pipeline_requires_store_resources_and_a_completed_run() {
        let pass = Verdict::pass();
        both(|debug| assert!(judge_pipeline(debug, &pass, true, Outcome::Passed).passed()));
        both(|debug| {
            assert_eq!(
                judge_pipeline(debug, &pass, false, Outcome::Passed),
                Verdict::fail(STORE_UNREADABLE)
            )
        });
        let resources = Verdict::unproven(false, "liveclip_resource_pin_unavailable");
        assert_eq!(
            judge_pipeline(false, &resources, true, Outcome::Passed),
            Verdict::fail(PIPELINE_RESOURCES)
        );
        assert_eq!(
            judge_pipeline(
                false,
                &Verdict::fail(UNEXPECTED_FILE),
                true,
                Outcome::Passed
            ),
            Verdict::fail(PIPELINE_RESOURCES)
        );
        assert_eq!(
            judge_pipeline(false, &pass, true, Outcome::TimedOut),
            Verdict::fail(TIMEOUT)
        );
        assert_eq!(
            judge_pipeline(false, &pass, true, Outcome::Failed(PIPELINE_NOT_RUN)),
            Verdict::fail(PIPELINE_NOT_RUN)
        );
    }

    #[test]
    fn shutdown_requires_empty_and_loaded_drain() {
        let pass = Verdict::pass();
        both(|debug| assert!(judge_shutdown(debug, true, &pass, Outcome::Passed).passed()));
        both(|debug| {
            assert_eq!(
                judge_shutdown(debug, false, &pass, Outcome::Passed),
                Verdict::fail(DRAIN_INCOMPLETE)
            )
        });
        // Without verified resources the loaded drain is unproven: false in release.
        let unproven = Verdict::unproven(false, "liveclip_resource_pin_unavailable");
        assert_eq!(
            judge_shutdown(false, true, &unproven, Outcome::Passed),
            Verdict::fail(LOADED_RESOURCES)
        );
        assert_eq!(
            judge_shutdown(true, true, &Verdict::unproven(true, "x"), Outcome::Passed).ok,
            json!("not_applicable")
        );
        // An empty-drain failure still wins over missing resources.
        assert_eq!(
            judge_shutdown(true, false, &unproven, Outcome::Passed),
            Verdict::fail(DRAIN_INCOMPLETE)
        );
        both(|debug| {
            assert_eq!(
                judge_shutdown(debug, true, &pass, Outcome::TimedOut),
                Verdict::fail(TIMEOUT)
            )
        });
        both(|debug| {
            assert_eq!(
                judge_shutdown(debug, true, &pass, Outcome::Failed(LOADED_NOT_SUSPENDED)),
                Verdict::fail(LOADED_NOT_SUSPENDED)
            )
        });
    }

    #[test]
    fn pipeline_plan_starts_from_synthetic_local_import_without_loopback() {
        assert_eq!(PIPELINE_STAGES[..2], ["synthetic_media", "local_import"]);
        for stage in PIPELINE_STAGES {
            for banned in ["hls", "loopback", "record", "capture", "live"] {
                assert!(!stage.contains(banned), "{stage} contains {banned}");
            }
        }
        let evidence = pipeline_json(true, &Ok(PipelineRun::default()));
        assert_eq!(evidence["source"], "synthetic_ffmpeg_lavfi");
        assert_eq!(evidence["container"], "mp4");
        assert_eq!(evidence["entry"], "local_import");
        assert_eq!(evidence["loopback_hls"], false);
        assert_eq!(evidence["outputs"], json!(["original", "9:16"]));
        assert_eq!(evidence["stages"]["synthetic_media"], "not_run");
        assert_eq!(evidence["stage_ms"]["synthetic_media"], Value::Null);
        assert_eq!(
            pipeline_json(true, &Err(TIMEOUT))["stages"],
            json!({"collection": TIMEOUT})
        );
        let failed = pipeline_json(true, &Ok(PipelineRun::setup_failed()));
        assert_eq!(failed["stages"]["synthetic_media"], PIPELINE_SETUP);
        assert_eq!(failed["stages"]["local_import"], "not_run");
    }

    #[test]
    fn pipeline_stages_fold_in_order_and_only_all_done_passes() {
        let done: Stages = [Some(Ok(())); PIPELINE_STAGES.len()];
        assert_eq!(pipeline_outcome(&done), Outcome::Passed);
        let pass = Verdict::pass();
        both(|debug| assert!(judge_pipeline(debug, &pass, true, pipeline_outcome(&done)).passed()));
        assert_eq!(
            pipeline_outcome(&NOT_RUN),
            Outcome::Failed(PIPELINE_NOT_RUN)
        );
        for slot in 0..PIPELINE_STAGES.len() {
            let mut failed = done;
            failed[slot] = Some(Err("liveclip_pipeline_publish_failed"));
            assert_eq!(
                pipeline_outcome(&failed),
                Outcome::Failed("liveclip_pipeline_publish_failed")
            );
            let mut missing = done;
            missing[slot] = None;
            assert_eq!(
                pipeline_outcome(&missing),
                Outcome::Failed(PIPELINE_NOT_RUN)
            );
            // Not run is a failure in every build once resources passed.
            both(|debug| {
                assert_eq!(
                    judge_pipeline(debug, &pass, true, pipeline_outcome(&missing)),
                    Verdict::fail(PIPELINE_NOT_RUN)
                )
            });
            let mut timed_out = done;
            timed_out[slot] = Some(Err(TIMEOUT));
            assert_eq!(pipeline_outcome(&timed_out), Outcome::TimedOut);
            assert_eq!(
                judge_pipeline(false, &pass, true, pipeline_outcome(&timed_out)),
                Verdict::fail(TIMEOUT)
            );
        }
        // A failure after an unfinished stage cannot be reached; the earlier gap decides.
        let mut gap = done;
        gap[1] = None;
        gap[4] = Some(Err("later"));
        assert_eq!(pipeline_outcome(&gap), Outcome::Failed(PIPELINE_NOT_RUN));
        let stages = Ok::<_, &'static str>(PipelineRun {
            stages: done,
            ..PipelineRun::default()
        });
        assert_eq!(
            pipeline_json(true, &stages)["stages"]["verify_reopen"],
            "done"
        );
    }

    const VERSION_OK: &[u8] = b"ffmpeg version 9.0.2-essentials_build-www.gyan.dev Copyright (c) 2000-2026 the FFmpeg developers\r\nbuilt with gcc\r\n";
    const BUILDCONF_OK: &[u8] =
        b"\n  configuration:\n    --enable-gpl\n    --enable-version3\n    --enable-libx264\n    --enable-libmp3lame\n";

    #[test]
    fn version_line_must_name_the_pinned_build_exactly() {
        assert_eq!(check_version(VERSION_OK), Ok(()));
        for bad in [
            &b""[..],
            b"ffmpeg version 9.0.1-essentials_build-www.gyan.dev",
            b"ffmpeg version 9.0.2-full_build-www.gyan.dev",
            b"ffmpeg version 9.0.2-essentials_build-www.gyan.dev-extra",
            b"ffprobe version 9.0.2-essentials_build-www.gyan.dev",
            b"built with gcc\nffmpeg version 9.0.2-essentials_build-www.gyan.dev",
            b"ffmpeg version",
            b"\xff\xfe version 9.0.2-essentials_build-www.gyan.dev",
        ] {
            assert_eq!(check_version(bad), Err(VERSION_MISMATCH), "{bad:?}");
        }
    }

    #[test]
    fn buildconf_needs_gpl_and_x264_without_nonfree() {
        assert_eq!(check_buildconf(BUILDCONF_OK), Ok(()));
        for bad in [
            &b""[..],
            // No configuration header: the flags must come from -buildconf output.
            b"--enable-gpl --enable-libx264",
            b"configuration: --enable-libx264",
            b"configuration: --enable-gpl",
            b"configuration: --enable-gpl --enable-libx264 --enable-nonfree",
            // Whole tokens only: prefixes and suffixes are different flags.
            b"configuration: --enable-gplv3 --enable-libx264",
            b"configuration: --enable-gpl --enable-libx264rgb",
            b"\xffconfiguration: --enable-gpl --enable-libx264",
        ] {
            assert_eq!(check_buildconf(bad), Err(BUILDCONF_MISMATCH), "{bad:?}");
        }
    }

    fn probe_json(streams: Value, packets: Value, duration: Value) -> Vec<u8> {
        let mut value = json!({"streams": streams, "format": {"duration": duration}});
        if !packets.is_null() {
            value["packets"] = packets;
        }
        serde_json::to_vec(&value).unwrap()
    }

    fn two_streams() -> Value {
        json!([
            {"index": 0, "codec_type": "video", "codec_name": "h264"},
            {"index": 1, "codec_type": "audio", "codec_name": "aac"},
        ])
    }

    fn packets(video: usize, audio: usize) -> Value {
        let mut list = vec![json!({"stream_index": 0}); video];
        list.extend(vec![json!({"stream_index": 1}); audio]);
        Value::Array(list)
    }

    #[test]
    fn ffprobe_json_needs_h264_aac_packets_and_about_two_seconds() {
        let good = probe_json(two_streams(), packets(50, 95), json!("2.000000"));
        assert_eq!(check_media_probe(&good), Ok(()));
        for edge in ["1.900000", "2.100000", "2.021333"] {
            assert!(
                check_media_probe(&probe_json(two_streams(), packets(1, 1), json!(edge))).is_ok()
            );
        }
        let cases = [
            (b"not json".to_vec(), FFPROBE_INVALID),
            (
                probe_json(json!(null), packets(1, 1), json!("2.0")),
                FFPROBE_INVALID,
            ),
            (
                probe_json(
                    json!([{"index": 0, "codec_type": "video", "codec_name": "h264"}]),
                    packets(1, 1),
                    json!("2.0"),
                ),
                STREAMS_MISSING,
            ),
            (
                probe_json(
                    json!([
                        {"index": 0, "codec_type": "video", "codec_name": "hevc"},
                        {"index": 1, "codec_type": "audio", "codec_name": "aac"},
                    ]),
                    packets(1, 1),
                    json!("2.0"),
                ),
                STREAMS_MISSING,
            ),
            (
                probe_json(
                    json!([
                        {"index": 0, "codec_type": "video", "codec_name": "h264"},
                        {"index": 1, "codec_type": "audio", "codec_name": "mp3"},
                    ]),
                    packets(1, 1),
                    json!("2.0"),
                ),
                STREAMS_MISSING,
            ),
            (
                probe_json(two_streams(), json!(null), json!("2.0")),
                PACKETS_MISSING,
            ),
            (
                probe_json(two_streams(), json!([]), json!("2.0")),
                PACKETS_MISSING,
            ),
            (
                probe_json(two_streams(), packets(5, 0), json!("2.0")),
                PACKETS_MISSING,
            ),
            (
                probe_json(two_streams(), packets(0, 5), json!("2.0")),
                PACKETS_MISSING,
            ),
            (
                probe_json(two_streams(), packets(1, 1), json!("1.899000")),
                DURATION_MISMATCH,
            ),
            (
                probe_json(two_streams(), packets(1, 1), json!("2.101000")),
                DURATION_MISMATCH,
            ),
            (
                probe_json(two_streams(), packets(1, 1), json!("0.040000")),
                DURATION_MISMATCH,
            ),
            (
                probe_json(two_streams(), packets(1, 1), json!(null)),
                FFPROBE_INVALID,
            ),
            (
                probe_json(two_streams(), packets(1, 1), json!(2.0)),
                FFPROBE_INVALID,
            ),
            (
                probe_json(two_streams(), packets(1, 1), json!("N/A")),
                FFPROBE_INVALID,
            ),
            (
                probe_json(two_streams(), packets(1, 1), json!("-2.0")),
                FFPROBE_INVALID,
            ),
            (
                probe_json(two_streams(), packets(1, 1), json!("inf")),
                FFPROBE_INVALID,
            ),
        ];
        for (bytes, code) in cases {
            assert_eq!(
                check_media_probe(&bytes),
                Err(code),
                "{}",
                String::from_utf8_lossy(&bytes)
            );
        }
    }

    #[test]
    fn worker_exit_codes_map_to_stable_codes() {
        assert_eq!(worker_exit(Some(10)), WORKER_CPU);
        for code in [11, 12, 13] {
            assert_eq!(worker_exit(Some(code)), WORKER_MODEL);
        }
        for code in [
            Some(1),
            Some(2),
            Some(14),
            Some(15),
            Some(16),
            Some(-1),
            None,
        ] {
            assert_eq!(worker_exit(code), WORKER_INFERENCE, "{code:?}");
        }
    }

    fn worker_json(change: impl FnOnce(&mut Value)) -> Vec<u8> {
        let mut value = json!({
            "abi_version": 1, "language": "zh", "sample_rate_hz": 16000, "samples": 16000,
            "threads": 4, "system_info": "AVX2 = 1",
            // Real 1 s silence output: one hallucinated segment past the PCM end.
            "segments": [{"start_tick": 0, "end_tick": 2998, "text": "请不吝点赞"}],
        });
        change(&mut value);
        serde_json::to_vec(&value).unwrap()
    }

    #[test]
    fn worker_output_checks_abi_and_binding_but_not_text() {
        assert_eq!(check_worker_output(&worker_json(|_| {}), 16_000, 4), Ok(1));
        let empty = worker_json(|v| v["segments"] = json!([]));
        assert_eq!(check_worker_output(&empty, 16_000, 4), Ok(0));
        assert_eq!(check_worker_output(b"{", 16_000, 4), Err(WORKER_OUTPUT));
        for abi in [json!(2), json!(0), json!("1"), json!(null)] {
            let bytes = worker_json(|v| v["abi_version"] = abi);
            assert_eq!(check_worker_output(&bytes, 16_000, 4), Err(WORKER_ABI));
        }
        for (key, value) in [
            ("language", json!("en")),
            ("sample_rate_hz", json!(48000)),
            ("samples", json!(15999)),
            ("threads", json!(2)),
            ("threads", json!(null)),
        ] {
            let bytes = worker_json(|v| v[key] = value);
            assert_eq!(
                check_worker_output(&bytes, 16_000, 4),
                Err(WORKER_BINDING),
                "{key}"
            );
        }
        for segments in [
            json!(null),
            json!([{"start_tick": 5, "end_tick": 4}]),
            json!([{"start_tick": -1, "end_tick": 4}]),
            json!([{"end_tick": 4}]),
        ] {
            let bytes = worker_json(|v| v["segments"] = segments);
            assert_eq!(check_worker_output(&bytes, 16_000, 4), Err(WORKER_OUTPUT));
        }
    }

    fn step(name: &'static str, outcome: Outcome) -> ProbeStep {
        ProbeStep {
            name,
            ms: 1,
            outcome,
        }
    }

    fn all_steps() -> Vec<ProbeStep> {
        PROBE_STEPS
            .iter()
            .map(|name| step(name, Outcome::Passed))
            .collect()
    }

    #[test]
    fn probe_steps_fold_in_order_with_timeouts_kept_distinct() {
        assert_eq!(probe_outcome(&all_steps(), &PROBE_STEPS), Outcome::Passed);
        assert_eq!(
            probe_outcome(&all_steps()[..4], &PROBE_STEPS[..4]),
            Outcome::Passed
        );
        for slot in 0..PROBE_STEPS.len() {
            let mut failed = all_steps();
            failed[slot].outcome = Outcome::Failed(ENCODE_FAILED);
            assert_eq!(
                probe_outcome(&failed, &PROBE_STEPS),
                Outcome::Failed(ENCODE_FAILED)
            );
            failed[slot].outcome = Outcome::TimedOut;
            assert_eq!(probe_outcome(&failed, &PROBE_STEPS), Outcome::TimedOut);
            // A run that stopped early (no later steps recorded) keeps the deciding outcome.
            failed.truncate(slot + 1);
            assert_eq!(probe_outcome(&failed, &PROBE_STEPS), Outcome::TimedOut);
            // A shortened record of passing steps never passes.
            let steps = all_steps();
            assert_eq!(
                probe_outcome(&steps[..slot], &PROBE_STEPS),
                Outcome::Failed(PROBE_INCOMPLETE)
            );
        }
        let mut swapped = all_steps();
        swapped.swap(2, 3);
        assert_eq!(
            probe_outcome(&swapped, &PROBE_STEPS),
            Outcome::Failed(PROBE_INCOMPLETE)
        );
        // The full form cannot pass without the worker; the omitted form cannot run it.
        assert_eq!(
            probe_outcome(&all_steps()[..4], &PROBE_STEPS),
            Outcome::Failed(PROBE_INCOMPLETE)
        );
        assert_eq!(
            probe_outcome(&all_steps(), &PROBE_STEPS[..4]),
            Outcome::Failed(PROBE_INCOMPLETE)
        );
        let scratch = [
            step(PROBE_STEPS[0], Outcome::Passed),
            step(PROBE_STEPS[1], Outcome::Passed),
            step("scratch", Outcome::Failed(PROBE_SCRATCH)),
        ];
        assert_eq!(
            probe_outcome(&scratch, &PROBE_STEPS),
            Outcome::Failed(PROBE_SCRATCH)
        );
        assert_eq!(
            probe_outcome(&[], &PROBE_STEPS),
            Outcome::Failed(PROBE_INCOMPLETE)
        );
    }

    #[test]
    fn resource_group_carries_each_probe_code_and_step_timings() {
        for code in [
            FFMPEG_START,
            VERSION_MISMATCH,
            BUILDCONF_MISMATCH,
            ENCODE_FAILED,
            FFPROBE_FAILED,
            STREAMS_MISSING,
            PACKETS_MISSING,
            DURATION_MISMATCH,
            WORKER_START,
            WORKER_CPU,
            WORKER_MODEL,
            WORKER_INFERENCE,
            WORKER_OUTPUT,
            WORKER_ABI,
            WORKER_BINDING,
        ] {
            let mut evidence = complete();
            evidence.probe = Outcome::Failed(code);
            both(|debug| assert_eq!(judge_resources(debug, &evidence), Verdict::fail(code)));
        }
        let mut evidence = complete();
        evidence.probe_steps = vec![
            step(PROBE_STEPS[0], Outcome::Passed),
            step(PROBE_STEPS[1], Outcome::TimedOut),
        ];
        evidence.probe = probe_outcome(&evidence.probe_steps, &PROBE_STEPS);
        assert_eq!(judge_resources(false, &evidence), Verdict::fail(TIMEOUT));
        let value = resource_json(&evidence);
        assert_eq!(value["probe"]["outcome"], "timeout");
        assert_eq!(
            value["probe"]["steps"],
            json!([
                {"step": "ffmpeg_version", "ms": 1, "state": "done"},
                {"step": "ffmpeg_buildconf", "ms": 1, "state": "timeout"},
            ])
        );
    }

    fn drained() -> LoadedDrainEvidence {
        LoadedDrainEvidence {
            setup: Outcome::Passed,
            checkpoint_before_drain: true,
            at_drain: Some(DrainSnapshot {
                complete: false,
                occupied_slots: 1,
                unverified: 0,
            }),
            end: Some(ExportEnd::Drained),
            after: Some(DrainSnapshot {
                complete: true,
                occupied_slots: 0,
                unverified: 0,
            }),
            paused_with_checkpoint: true,
            setup_ms: 1,
            wait_ms: 1,
            drain_ms: 1,
        }
    }

    #[test]
    fn loaded_drain_passes_only_for_a_drained_running_export() {
        assert_eq!(judge_loaded_drain(&drained()), Outcome::Passed);
        let pass = Verdict::pass();
        both(|debug| {
            assert!(judge_shutdown(debug, true, &pass, judge_loaded_drain(&drained())).passed())
        });
        let check = |change: &dyn Fn(&mut LoadedDrainEvidence), expected: Outcome| {
            let mut evidence = drained();
            change(&mut evidence);
            assert_eq!(judge_loaded_drain(&evidence), expected, "{evidence:?}");
        };
        for code in [
            LOADED_SETUP,
            LOADED_HOST,
            LOADED_EXPORT,
            LOADED_MEDIA,
            LOADED_IMPORT,
            LOADED_REVIEW,
            LOADED_SUBMIT,
            LOADED_CLAIM,
            PANICKED,
        ] {
            check(&|e| e.setup = Outcome::Failed(code), Outcome::Failed(code));
        }
        check(&|e| e.setup = Outcome::TimedOut, Outcome::TimedOut);
        check(
            &|e| e.end = Some(ExportEnd::Published),
            Outcome::Failed(LOADED_FINISHED_EARLY),
        );
        check(
            &|e| e.checkpoint_before_drain = false,
            Outcome::Failed(LOADED_NOT_IN_PROGRESS),
        );
        check(
            &|e| e.at_drain = None,
            Outcome::Failed(LOADED_NOT_IN_PROGRESS),
        );
        check(
            &|e| e.at_drain.as_mut().unwrap().complete = true,
            Outcome::Failed(LOADED_NOT_IN_PROGRESS),
        );
        check(
            &|e| e.at_drain.as_mut().unwrap().occupied_slots = 0,
            Outcome::Failed(LOADED_NOT_IN_PROGRESS),
        );
        check(&|e| e.end = None, Outcome::TimedOut);
        check(&|e| e.end = Some(ExportEnd::TimedOut), Outcome::TimedOut);
        for end in [ExportEnd::OtherSuspension, ExportEnd::Failed] {
            check(
                &|e| e.end = Some(end),
                Outcome::Failed(LOADED_NOT_SUSPENDED),
            );
        }
        check(&|e| e.after = None, Outcome::Failed(LOADED_INCOMPLETE));
        check(
            &|e| e.after.as_mut().unwrap().unverified = 1,
            Outcome::Failed(LOADED_INCOMPLETE),
        );
        check(
            &|e| {
                let after = e.after.as_mut().unwrap();
                after.complete = false;
                after.unverified = 1;
            },
            Outcome::Failed(LOADED_INCOMPLETE),
        );
        check(
            &|e| e.after.as_mut().unwrap().complete = false,
            Outcome::TimedOut,
        );
        check(
            &|e| e.paused_with_checkpoint = false,
            Outcome::Failed(LOADED_CHECKPOINT),
        );
        let failed = LoadedDrainEvidence::failed(Outcome::Failed(LOADED_HOST), 3);
        assert_eq!(judge_loaded_drain(&failed), Outcome::Failed(LOADED_HOST));
        let value = loaded_json(&Some(Ok(drained())));
        assert_eq!(value["end"], "Drained");
        assert_eq!(value["at_drain"]["occupied_slots"], 1);
        assert_eq!(loaded_json(&None), json!("not_run"));
        assert_eq!(
            loaded_json(&Some(Err(TIMEOUT))),
            json!({"collection": TIMEOUT})
        );
    }

    #[test]
    fn export_end_maps_every_run_result() {
        let error = || liveclip_service::TaskError {
            code: liveclip_service::ErrorCode::ShuttingDown,
            message: "x".into(),
            retryable: false,
            retry_at_ms: None,
        };
        let suspended = |decision| Ok(ExportRunOutcome::Suspended(decision));
        assert_eq!(
            export_end(Some(Some(&suspended(CheckpointDecision::Drain)))),
            ExportEnd::Drained
        );
        for decision in [
            CheckpointDecision::Yield,
            CheckpointDecision::Cancel,
            CheckpointDecision::Continue,
        ] {
            assert_eq!(
                export_end(Some(Some(&suspended(decision)))),
                ExportEnd::OtherSuspension
            );
        }
        assert_eq!(export_end(Some(Some(&Err(error())))), ExportEnd::Failed);
        assert_eq!(export_end(Some(None)), ExportEnd::Failed);
        assert_eq!(export_end(None), ExportEnd::TimedOut);
    }

    #[test]
    fn budgets_keep_the_l11a_total_within_archive_timeout() {
        let total = RESOURCE_BUDGET + LEGACY_BUDGET + PIPELINE_BUDGET + LOADED_DRAIN_BUDGET;
        assert_eq!(total, BUDGET_TOTAL);
        assert!(BUDGET_TOTAL <= Duration::from_secs(180));
        for budget in [RESOURCE_BUDGET, LOADED_DRAIN_BUDGET] {
            assert!(budget > DEADLINE_MARGIN);
        }
        let probe_caps = TOOL_STEP_LIMIT * 3 + ENCODE_STEP_LIMIT + WORKER_STEP_LIMIT;
        assert!(
            probe_caps > RESOURCE_BUDGET,
            "the group deadline, not the caps, bounds the probe"
        );
    }

    /// L11c-2b1 real-runtime measurement, off by default. `AIXKOM_L11C2B1_RUNTIME` names an
    /// install root holding `runtime/liveclip/{bin,models/whisper}` copied from the approved
    /// materials; pins are computed from those copies.
    #[test]
    #[ignore = "needs a real runtime copy; see migration/l11c-2b1/README.md"]
    fn real_runtime_probe_and_loaded_drain() {
        use crate::liveclip_host::resources::ArtifactPin;
        let install = PathBuf::from(std::env::var_os("AIXKOM_L11C2B1_RUNTIME").unwrap());
        let pin = |relative: &str| {
            let path = install.join(relative);
            let hex = file_sha256(&path).unwrap();
            let mut sha256 = [0_u8; 32];
            for (index, byte) in sha256.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).unwrap();
            }
            ArtifactPin {
                bytes: std::fs::metadata(&path).unwrap().len(),
                sha256,
            }
        };
        let hashing = Instant::now();
        let pins = [
            pin("runtime/liveclip/bin/ffmpeg.exe"),
            pin("runtime/liveclip/bin/ffprobe.exe"),
            pin("runtime/liveclip/bin/liveclip-asr-worker.exe"),
            pin("runtime/liveclip/models/whisper/ggml-model.bin"),
        ];
        println!(
            "L11c-2b1 test pin hashing (debug sha2): {} ms",
            millis(hashing.elapsed())
        );
        let manifest = || ResourceManifest {
            ffmpeg: Some(pins[0].clone()),
            ffprobe: Some(pins[1].clone()),
            speech_worker: Some(pins[2].clone()),
            speech_model: Some(pins[3].clone()),
        };
        let root = tempfile::Builder::new()
            .prefix("l11c2b1-real-")
            .tempdir()
            .unwrap();
        let data = root.path().join("main");
        std::fs::create_dir(&data).unwrap();
        let entering = Instant::now();
        let host = LiveclipHost::new(data, install.clone(), manifest(), |_, _, _| {
            Ok(isolated_ports())
        })
        .enter()
        .unwrap();
        println!(
            "L11c-2b1 host entry (ffmpeg+ffprobe verify): {} ms",
            millis(entering.elapsed())
        );
        let started = Instant::now();
        let deadline = started + RESOURCE_BUDGET.saturating_sub(DEADLINE_MARGIN);
        let evidence = resource_evidence(&host, false, root.path(), deadline);
        println!(
            "L11c-2b1 resources: {} ms {}",
            millis(started.elapsed()),
            resource_json(&evidence)
        );
        assert_eq!(judge_resources(false, &evidence), Verdict::pass());
        let started = Instant::now();
        let deadline = started + LOADED_DRAIN_BUDGET.saturating_sub(DEADLINE_MARGIN);
        let loaded = loaded_drain_evidence(root.path(), install.clone(), manifest(), deadline);
        println!(
            "L11c-2b1 loaded drain: {} ms {}",
            millis(started.elapsed()),
            loaded_json(&Some(Ok(loaded.clone())))
        );
        assert_eq!(judge_loaded_drain(&loaded), Outcome::Passed);
        let started = Instant::now();
        let deadline = started + PIPELINE_BUDGET.saturating_sub(DEADLINE_MARGIN);
        let pipeline = pipeline_evidence(root.path(), &install, manifest, deadline);
        println!(
            "L11c-2b1 pipeline: {} ms {}",
            millis(started.elapsed()),
            pipeline_json(true, &Ok(pipeline.clone()))
        );
        assert_eq!(pipeline_outcome(&pipeline.stages), Outcome::Passed);
        drop(host);
    }

    /// The pipeline alone on the real runtime copy (`AIXKOM_L11C2B1_RUNTIME`), for stage timings.
    #[test]
    #[ignore = "needs a real runtime copy; see migration/l11c-2b1/README.md"]
    fn real_runtime_pipeline() {
        use crate::liveclip_host::resources::ArtifactPin;
        let install = PathBuf::from(std::env::var_os("AIXKOM_L11C2B1_RUNTIME").unwrap());
        let pin = |relative: &str| {
            let path = install.join(relative);
            let hex = file_sha256(&path).unwrap();
            let mut sha256 = [0_u8; 32];
            for (index, byte) in sha256.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).unwrap();
            }
            ArtifactPin {
                bytes: std::fs::metadata(&path).unwrap().len(),
                sha256,
            }
        };
        let pins = [
            pin("runtime/liveclip/bin/ffmpeg.exe"),
            pin("runtime/liveclip/bin/ffprobe.exe"),
            pin("runtime/liveclip/bin/liveclip-asr-worker.exe"),
            pin("runtime/liveclip/models/whisper/ggml-model.bin"),
        ];
        let manifest = || ResourceManifest {
            ffmpeg: Some(pins[0].clone()),
            ffprobe: Some(pins[1].clone()),
            speech_worker: Some(pins[2].clone()),
            speech_model: Some(pins[3].clone()),
        };
        let root = tempfile::Builder::new()
            .prefix("l11c2b1-pipeline-")
            .tempdir()
            .unwrap();
        let started = Instant::now();
        let deadline = started + PIPELINE_BUDGET.saturating_sub(DEADLINE_MARGIN);
        let pipeline = pipeline_evidence(root.path(), &install, manifest, deadline);
        println!(
            "L11c-2b1 pipeline: {} ms {}",
            millis(started.elapsed()),
            pipeline_json(true, &Ok(pipeline.clone()))
        );
        assert_eq!(pipeline_outcome(&pipeline.stages), Outcome::Passed);
    }

    #[test]
    fn transcript_needs_ordered_cues_on_the_sealed_timeline_but_no_text() {
        let cue = |start: u64, end: u64| json!({"segment_id": "0:a", "time": {"start_ms": start, "end_ms": end}, "text": ""});
        assert_eq!(check_transcript(Some(&json!([])), 4000), Ok(0));
        assert_eq!(
            check_transcript(Some(&json!([cue(0, 900), cue(900, 4000)])), 4000),
            Ok(2)
        );
        for segments in [
            None,
            Some(json!(null)),
            Some(json!({})),
            Some(json!([cue(500, 500)])),
            Some(json!([cue(900, 400)])),
            Some(json!([cue(0, 4001)])),
            Some(json!([cue(2000, 3000), cue(1000, 1500)])),
            Some(json!([{"time": {"start_ms": 0}}])),
        ] {
            assert_eq!(
                check_transcript(segments.as_ref(), 4000),
                Err(PIPELINE_TRANSCRIPT),
                "{segments:?}"
            );
        }
    }

    #[test]
    fn published_clip_probe_needs_h264_size_aac_and_segment_duration() {
        let probe = |video: Value, audio: Value, duration: &str| {
            serde_json::to_vec(
                &json!({"streams": [video, audio], "format": {"duration": duration}}),
            )
            .unwrap()
        };
        let h264 = |w: u64, h: u64| json!({"codec_type": "video", "codec_name": "h264", "width": w, "height": h});
        let aac = json!({"codec_type": "audio", "codec_name": "aac"});
        assert_eq!(
            check_output_probe(
                &probe(h264(1080, 1920), aac.clone(), "3.021333"),
                1080,
                1920,
                3000
            ),
            Ok(())
        );
        assert_eq!(
            check_output_probe(
                &probe(h264(640, 360), aac.clone(), "2.810000"),
                640,
                360,
                3000
            ),
            Ok(())
        );
        for bytes in [
            probe(h264(640, 360), aac.clone(), "3.000000"),
            probe(
                json!({"codec_type": "video", "codec_name": "hevc", "width": 1080, "height": 1920}),
                aac.clone(),
                "3.0",
            ),
            probe(
                h264(1080, 1920),
                json!({"codec_type": "audio", "codec_name": "mp3"}),
                "3.0",
            ),
            probe(h264(1080, 1920), json!({"codec_type": "data"}), "3.0"),
            probe(h264(1080, 1920), aac.clone(), "2.700000"),
            probe(h264(1080, 1920), aac.clone(), "N/A"),
            probe(h264(1080, 1920), aac.clone(), "inf"),
            b"not json".to_vec(),
            br#"{"format":{"duration":"3.0"}}"#.to_vec(),
        ] {
            assert_eq!(
                check_output_probe(&bytes, 1080, 1920, 3000),
                Err(PIPELINE_OUTPUT),
                "{}",
                String::from_utf8_lossy(&bytes)
            );
        }
    }

    #[test]
    fn srt_structure_is_checked_and_an_empty_track_is_legal() {
        assert_eq!(check_srt(b"", 3000), Ok(0));
        assert_eq!(check_srt(b"\n\n", 3000), Ok(0));
        let two = "\u{feff}1\r\n00:00:00,000 --> 00:00:01,200\r\n嗯\r\n\r\n2\n00:00:01,200 --> 00:00:03,000\nline one\nline two\n";
        assert_eq!(check_srt(two.as_bytes(), 3000), Ok(2));
        for text in [
            "2\n00:00:00,000 --> 00:00:01,000\nx\n",
            "1\n00:00:00,000 --> 00:00:01,000\nx\n\n3\n00:00:01,000 --> 00:00:02,000\ny\n",
            "1\n00:00:01,000 --> 00:00:01,000\nx\n",
            "1\n00:00:00,000 --> 00:00:03,001\nx\n",
            "1\n00:00:02,000 --> 00:00:02,500\nx\n\n2\n00:00:01,000 --> 00:00:01,500\ny\n",
            "1\n00:00:00,000 --> 00:00:01,000\n",
            "1\n00:00:00.000 --> 00:00:01,000\nx\n",
            "1\n0:00:00,000 --> 00:00:01,000\nx\n",
            "1\n00:60:00,000 --> 00:61:00,000\nx\n",
            "one\n00:00:00,000 --> 00:00:01,000\nx\n",
            "1\n00:00:00,000->00:00:01,000\nx\n",
        ] {
            assert_eq!(
                check_srt(text.as_bytes(), 3000),
                Err(PIPELINE_SUBTITLES),
                "{text:?}"
            );
        }
        assert_eq!(check_srt(b"\xff\xfe", 3000), Err(PIPELINE_SUBTITLES));
    }

    #[test]
    fn pipeline_step_records_results_times_and_skips_after_the_deadline() {
        let mut run = PipelineRun::default();
        let later = Instant::now() + Duration::from_secs(60);
        assert_eq!(run.step(0, later, |_| Ok(7)), Some(7));
        assert_eq!(
            run.step(1, later, |run| Err::<(), _>(
                run.fail(PIPELINE_IMPORT, &"io")
            )),
            None
        );
        assert_eq!(run.stages[0], Some(Ok(())));
        assert_eq!(run.stages[1], Some(Err(PIPELINE_IMPORT)));
        assert!(run.ms[0].is_some() && run.ms[1].is_some() && run.ms[2].is_none());
        assert_eq!(run.detail.as_deref(), Some("\"io\""));
        let mut called = false;
        let past = Instant::now() - Duration::from_millis(1);
        assert_eq!(
            run.step(2, past, |_| {
                called = true;
                Ok(())
            }),
            None
        );
        assert!(!called);
        assert_eq!(run.stages[2], Some(Err(TIMEOUT)));
        assert_eq!(
            pipeline_outcome(&run.stages),
            Outcome::Failed(PIPELINE_IMPORT)
        );
        assert_eq!(step_code(Outcome::TimedOut), TIMEOUT);
        assert_eq!(step_code(Outcome::Failed(PIPELINE_MEDIA)), PIPELINE_MEDIA);
    }

    #[test]
    fn bounded_outcome_keeps_timeout_distinct_from_failure() {
        assert_eq!(bounded_outcome(Ok(Outcome::Passed)), Outcome::Passed);
        assert_eq!(bounded_outcome(Err(TIMEOUT)), Outcome::TimedOut);
        assert_eq!(bounded_outcome(Err(PANICKED)), Outcome::Failed(PANICKED));
        assert_eq!(
            judge_pipeline(false, &Verdict::pass(), true, bounded_outcome(Err(TIMEOUT))),
            Verdict::fail(TIMEOUT)
        );
    }
}
