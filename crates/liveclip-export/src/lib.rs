#![forbid(unsafe_code)]

mod executor;
mod frozen;
mod media;
mod output;
mod timeline;
mod work;

pub use executor::{ExportMediaExecutor, ManagedExportExecutor};
pub use timeline::plan_sha256;

use liveclip_service::{
    ApprovedPlan, Checkpoint, CheckpointDecision, ErrorCode, ExportItemKind, ExportStaging,
    JobControl, TaskError, TaskResult, TranscriptSegment, VerifiedExportItem, VerifiedMedia,
};
use media_process::Tools;
use std::borrow::Cow;
use std::fmt;
use std::path::Path;
use std::sync::{Arc, atomic::AtomicBool};
use timeline::Timeline;
use work::{Interruption, Work};

/// The approved plan's hash algorithm, read from the frozen input rather than guessed.
/// `Legacy` hashes the canonical plan JSON. `Frozen` hashes the canonical JSON array
/// `["liveclip-approved-plan", 2, plan]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanHashVersion {
    Legacy,
    Frozen,
}

impl PlanHashVersion {
    pub fn number(self) -> u32 {
        match self {
            Self::Legacy => 1,
            Self::Frozen => 2,
        }
    }
}

/// The exact stream timestamp corresponding to the sealed container's local zero.
#[derive(Debug, Clone)]
pub struct MediaOrigin {
    pub stream_index: u32,
    pub pts: i64,
    pub numerator: u32,
    pub denominator: u32,
}

/// Gap evidence resolved to this sealed media's local milliseconds by the host.
#[derive(Debug, Clone)]
pub enum GapEvidence {
    Checked(Vec<SourceGap>),
    Unresolved,
}

#[derive(Debug, Clone)]
pub struct SourceGap {
    pub start_ms: u64,
    pub end_ms: Option<u64>,
}

#[derive(Clone)]
pub struct ExportMedia<'a> {
    pub media: VerifiedMedia,
    /// Host-authorized local path whose identity remains stable throughout the attempt.
    /// Frozen inputs borrow it from the held reference, which outlives the stage call.
    pub readonly_path: Cow<'a, Path>,
    /// None means no persisted container start evidence. Cuts on such media fail verification.
    pub origin: Option<MediaOrigin>,
    pub gaps: GapEvidence,
}

impl fmt::Debug for ExportMedia<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ExportMedia")
            .field("media", &self.media)
            .field("readonly_path", &"<held>")
            .field("origin", &self.origin)
            .field("gaps", &self.gaps)
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct ExportTranscript {
    pub media_id: String,
    pub transcript_id: String,
    pub revision: u64,
    /// Transcript local 0 is this many milliseconds after media local 0. None means the
    /// relation is unproven, so projecting this track's cues fails verification.
    pub offset_ms: Option<i64>,
    pub content: TranscriptContent,
}

#[derive(Debug, Clone)]
pub enum TranscriptContent {
    Complete(Vec<TranscriptSegment>),
    NoAudio,
}

#[derive(Debug, Clone)]
pub struct ExportInput<'a> {
    pub approved: ApprovedPlan,
    pub plan_hash: PlanHashVersion,
    pub primary_media_id: String,
    pub media: Vec<ExportMedia<'a>>,
    pub transcripts: Vec<ExportTranscript>,
}

#[derive(Debug, Clone, Copy)]
pub struct AvailableSpace {
    pub scratch_bytes: u64,
    pub staging_bytes: u64,
    pub shared_volume: bool,
}

pub trait CapacityPort: Send + Sync {
    fn available(&self, scratch: &Path, staging: &Path) -> TaskResult<AvailableSpace>;
}

#[derive(Debug, Clone, Copy)]
pub struct SpaceEstimate {
    /// Includes `pcm_bytes` twice: per-segment PCM and the assembled PCM copy.
    pub scratch_bytes: u64,
    pub staging_bytes: u64,
    pub pcm_bytes: u64,
}

pub struct ExportContext<'a> {
    /// An exclusive, host-approved workspace. Resume requires previous-owner reclamation.
    pub scratch: &'a Path,
    pub checkpoint: Option<&'a Checkpoint>,
    pub capacity: &'a dyn CapacityPort,
    pub control: &'a dyn JobControl,
}

#[derive(Debug)]
pub struct StageFailure {
    pub error: TaskError,
    pub items: Vec<ItemOutcome>,
}

#[derive(Debug)]
pub enum ItemOutcome {
    Pending(ExportItemKind),
    Verified(VerifiedExportItem),
    Failed(ExportItemKind, TaskError),
}

#[derive(Debug)]
pub enum StageOutcome {
    Ready(Vec<VerifiedExportItem>),
    Suspended(CheckpointDecision),
    Failed(StageFailure),
}

pub struct MediaExport {
    tools: Tools,
    executor: Arc<dyn ExportMediaExecutor>,
    host_sync_failed: Option<AtomicBool>,
}

impl MediaExport {
    pub fn new(tools: Tools) -> TaskResult<Self> {
        if !tools.ffmpeg.is_absolute() || !tools.ffprobe.is_absolute() {
            return Err(error(
                ErrorCode::InvalidInput,
                "absolute media tool paths are required",
            ));
        }
        Ok(Self {
            tools,
            executor: Arc::new(executor::DefaultExecutor),
            host_sync_failed: None,
        })
    }

    /// Uses the supplied executor for every media tool command in this exporter.
    pub fn with_executor(mut self, executor: Arc<dyn ExportMediaExecutor>) -> Self {
        self.executor = executor;
        self
    }

    pub fn estimate(&self, input: &ExportInput<'_>) -> TaskResult<SpaceEstimate> {
        Timeline::new(input)?.estimate()
    }

    /// Stages an already converted input. `ExportPort::stage_with_context` converts the
    /// service's frozen input and calls this method.
    pub fn stage_input(
        &self,
        input: &ExportInput<'_>,
        staging: &ExportStaging,
        context: &ExportContext<'_>,
    ) -> StageOutcome {
        let mut progress = output::Progress::default();
        let result = self.render(input, staging, context, &mut progress);
        match result {
            Ok(items) => StageOutcome::Ready(items),
            Err(Interruption::Suspended(decision)) => {
                match progress.clean_interrupted_staging(&staging.staging_dir) {
                    Ok(()) => StageOutcome::Suspended(decision),
                    Err(error) => StageOutcome::Failed(output::Progress::default().failure(error)),
                }
            }
            Err(Interruption::Failure(error)) => StageOutcome::Failed(progress.failure(error)),
        }
    }

    fn render(
        &self,
        input: &ExportInput<'_>,
        staging: &ExportStaging,
        context: &ExportContext<'_>,
        progress: &mut output::Progress,
    ) -> work::RunResult<Vec<VerifiedExportItem>> {
        let timeline = Timeline::new(input)?;
        work::check_roots(context.scratch, &staging.staging_dir, &input.media)?;
        work::require_capacity(
            timeline.estimate()?,
            context
                .capacity
                .available(context.scratch, &staging.staging_dir)?,
        )?;
        let mut work = Work::new(
            context,
            self.executor.as_ref(),
            staging,
            &input.approved.plan_sha256,
            timeline.cuts.len(),
            self.host_sync_failed.as_ref(),
        )?;
        work.boundary()?;
        let mut renderer = media::Renderer::new(&self.tools, context.scratch, timeline.aspect);
        progress.active(ExportItemKind::Video);
        let version = renderer.version(&mut work)?;
        let sources = renderer.inspect_sources(&timeline, &mut work)?;
        let layout = renderer.layout(&timeline, &sources)?;
        let mut chunks = Vec::with_capacity(timeline.cuts.len());
        for (index, cut) in timeline.cuts.iter().enumerate() {
            let source = sources.get(&cut.source.media.media_id).ok_or_else(|| {
                error(
                    ErrorCode::VerificationFailed,
                    "export media evidence missing",
                )
            })?;
            let chunk = renderer.segment(index, cut, source, layout, &version, &mut work)?;
            chunks.push(chunk);
            work.advance(index + 1)?;
        }
        let video_path = staging.staging_dir.join(output::VIDEO);
        progress.staging_started();
        let mut verification = renderer.assemble(
            &chunks,
            layout,
            timeline.duration_ms,
            &video_path,
            &mut work,
        )?;
        verification["scratch_peak_measured_bytes"] = serde_json::json!(work.scratch_peak_bytes());
        progress.verified(output::verify_file(
            &video_path,
            ExportItemKind::Video,
            verification,
            &mut work,
        )?);
        work.boundary()?;

        progress.active(ExportItemKind::Subtitles);
        let captions = output::captions(&timeline, &mut work)?;
        let srt_path = staging.staging_dir.join(output::SRT);
        work.write_host_file(&srt_path, captions.text.as_bytes())?;
        output::verify_captions(&srt_path, &captions)?;
        progress.verified(output::verify_file(
            &srt_path,
            ExportItemKind::Subtitles,
            captions.verification,
            &mut work,
        )?);
        work.boundary()?;

        progress.active(ExportItemKind::Manifest);
        let manifest = output::manifest(
            input,
            staging,
            &timeline,
            &chunks,
            &version,
            progress.items(),
        );
        let manifest_path = staging.staging_dir.join(output::MANIFEST);
        output::write_manifest(&manifest_path, &manifest, &work)?;
        progress.verified(output::verify_file(
            &manifest_path,
            ExportItemKind::Manifest,
            output::manifest_verification(),
            &mut work,
        )?);
        work.boundary()?;
        Ok(progress.take())
    }
}

fn error(code: ErrorCode, message: impl Into<String>) -> TaskError {
    TaskError {
        code,
        message: message.into(),
        retryable: matches!(code, ErrorCode::StorageBusy | ErrorCode::StorageUnavailable),
        retry_at_ms: None,
    }
}
