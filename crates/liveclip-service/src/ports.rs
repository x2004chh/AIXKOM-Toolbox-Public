use crate::*;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

/// Application-level operations. Snapshot and event pages are individually consistent.
pub trait TaskService: Send + Sync {
    fn submit(&self, request: &TaskSubmission) -> TaskResult<SubmissionReceipt>;
    fn task(&self, task_id: &str) -> TaskResult<TaskView>;
    fn snapshot(&self) -> TaskResult<LiveclipSnapshot>;
    fn events(&self, after: &EventCursor, limit: u32) -> TaskResult<EventRead>;
    fn cancel(&self, task_id: &str) -> TaskResult<TaskView>;
    fn stop_recording(&self, recording_id: &str, mode: StopMode) -> TaskResult<RecordingView>;
}

pub trait Clock: Send + Sync {
    fn now_ms(&self) -> i64;
}

/// Best-effort wake after durable commit. Consumers periodically call TaskService::events.
pub trait EventWake: Send + Sync {
    fn wake(&self);
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrainProgress {
    pub accepting_tasks: bool,
    pub recordings_pending: u64,
    pub workers_pending: u64,
    pub complete: bool,
}

/// Host lifecycle integration. Begin freezes ingress; polling is bounded and repeatable.
pub trait ShutdownHook: Send + Sync {
    fn begin_drain(&self) -> TaskResult<DrainProgress>;
    fn drain_progress(&self) -> TaskResult<DrainProgress>;
}

/// Only the service's scheduler and workers have access to this interface.
pub trait WorkerQueue: Send + Sync {
    fn claim(&self, owner_id: &str, lease_for: Duration) -> TaskResult<Option<ClaimedTask>>;
    fn heartbeat(&self, identity: &TaskFence, lease_for: Duration) -> TaskResult<TaskLease>;
    fn checkpoint(
        &self,
        identity: &TaskFence,
        checkpoint: &Checkpoint,
    ) -> TaskResult<CheckpointDecision>;
    fn finish(&self, identity: &TaskFence, finish: &TaskFinish) -> TaskResult<TaskView>;
}

/// Work admitted to a single generation, with its frozen input and last durable checkpoint.
pub struct ClaimedTask {
    pub lease: TaskLease,
    pub request: TaskSubmission,
    pub checkpoint: Option<Checkpoint>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskFinish {
    Succeeded,
    Failed(TaskError),
    Cancelled,
    Yielded,
}

/// Adapter controls are bound to one task fence by the service.
pub trait JobControl: Send + Sync {
    fn heartbeat(&self) -> TaskResult<()>;
    fn checkpoint(&self, checkpoint: &Checkpoint) -> TaskResult<CheckpointDecision>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteScope {
    Broadcast {
        room_id: String,
        broadcast_id: String,
    },
    ExportDestination {
        destination_key: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviousOwnerStatus {
    Active,
    Reclaimed,
    Unverified,
}

/// Held through fence revalidation and the filesystem publish handoff.
pub trait WriterGuard: Send {
    fn previous_owner_status(&self, prior: &TaskFence) -> TaskResult<PreviousOwnerStatus>;
}

/// Witness for a writer holding a scope for the full capture operation.
pub trait ScopedWriterGuard: WriterGuard {
    fn scope(&self) -> TaskResult<&WriteScope> {
        Err(crate::runtime::fault(
            ErrorCode::CapabilityUnavailable,
            "writer scope unavailable",
        ))
    }

    fn owner(&self) -> TaskResult<&TaskFence> {
        Err(crate::runtime::fault(
            ErrorCode::CapabilityUnavailable,
            "writer owner unavailable",
        ))
    }
}

pub trait WriterOwnershipPort: Send + Sync {
    fn acquire(&self, scope: &WriteScope) -> TaskResult<Box<dyn WriterGuard>>;
}

pub trait SourcePort: Send + Sync {
    fn capabilities(&self) -> SourceCapabilities;
    fn observe(&self, query: &SourceQuery) -> TaskResult<SourceObservation>;
    fn refresh(
        &self,
        query: &SourceQuery,
        broadcast: &BroadcastIdentity,
    ) -> TaskResult<ResolvedSource>;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BroadcastClaim {
    pub room_id: String,
    pub identity: BroadcastIdentity,
    pub recording_task: TaskSubmission,
}

/// Claims broadcast identity and creates its task together.
pub trait BroadcastQueue: Send + Sync {
    fn claim_broadcast(&self, claim: &BroadcastClaim) -> TaskResult<SubmissionReceipt>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentReceipt {
    pub media_id: String,
    pub downstream: Vec<SubmissionReceipt>,
}

/// All actions on this sink are scoped to the fenced recording run and validated staging paths.
pub trait CaptureSink: JobControl {
    fn stop_mode(&self) -> TaskResult<Option<StopMode>>;
    fn mark_write(&self) -> TaskResult<()>;
    fn report_gap(&self, observation: &GapObservation) -> TaskResult<()>;

    fn begin_gap(&self, _key: &str, _observation: &GapObservation) -> TaskResult<String> {
        Err(crate::runtime::fault(
            ErrorCode::CapabilityUnavailable,
            "durable gap IDs unavailable",
        ))
    }

    fn end_gap(&self, _gap_id: &str, _end_ms: u64) -> TaskResult<()> {
        Err(crate::runtime::fault(
            ErrorCode::CapabilityUnavailable,
            "durable gap IDs unavailable",
        ))
    }

    fn begin_gap_at_boundary(
        &self,
        _key: &str,
        _observation: &GapObservation,
        _boundary: liveclip_store::CaptureGapBoundary,
    ) -> TaskResult<String> {
        Err(crate::runtime::fault(
            ErrorCode::CapabilityUnavailable,
            "capture gap boundary unavailable",
        ))
    }

    fn seal_segment_projected(
        &self,
        _segment: &ClosedSegment,
        _origin: ContainerOrigin,
        _source: liveclip_store::CapturePieceSource,
        _writer: Option<&dyn ScopedWriterGuard>,
    ) -> TaskResult<SegmentReceipt> {
        Err(crate::runtime::fault(
            ErrorCode::CapabilityUnavailable,
            "capture projection unavailable",
        ))
    }

    fn seal_segment(&self, segment: &ClosedSegment) -> TaskResult<SegmentReceipt>;

    fn validate_capture_writer(&self, _writer: &dyn ScopedWriterGuard) -> TaskResult<()> {
        Err(crate::runtime::fault(
            ErrorCode::CapabilityUnavailable,
            "guarded capture unavailable",
        ))
    }

    fn seal_segment_guarded(
        &self,
        _segment: &ClosedSegment,
        _origin: Option<ContainerOrigin>,
        _writer: &dyn ScopedWriterGuard,
    ) -> TaskResult<SegmentReceipt> {
        Err(crate::runtime::fault(
            ErrorCode::CapabilityUnavailable,
            "guarded sealing unavailable",
        ))
    }

    /// Opt in to database versus media write failure attribution when supported.
    /// The default preserves the old adapter's unclassified error.
    fn seal_segment_classified(&self, segment: &ClosedSegment) -> TaskResult<SegmentReceipt> {
        self.seal_segment(segment)
    }

    /// Reports a verified container origin. Legacy sinks cannot persist this evidence.
    fn seal_segment_with_origin(
        &self,
        _segment: &ClosedSegment,
        _origin: ContainerOrigin,
    ) -> TaskResult<SegmentReceipt> {
        Err(crate::runtime::fault(
            ErrorCode::CapabilityUnavailable,
            "capture sink cannot record container origin",
        ))
    }
}

pub trait CapturePort: Send + Sync {
    fn run(
        &self,
        request: &CaptureRequest,
        source: ResolvedSource,
        sink: &dyn CaptureSink,
    ) -> TaskResult<CaptureExit>;
}

pub trait StructuredCapturePort: Send + Sync {
    fn run_structured(
        &self,
        request: &CaptureRequest,
        source: ResolvedSource,
        sink: &dyn CaptureSink,
    ) -> TaskResult<CaptureTermination>;
}

pub trait SpeechPort: Send + Sync {
    fn transcribe_window(
        &self,
        input: &AsrInput,
        sealed_media_path: &Path,
        window: &AsrWindow,
        control: &dyn JobControl,
    ) -> TaskResult<WindowOutput>;
}

pub trait RulesPort: Send + Sync {
    fn evaluate(&self, input: &RulesInput) -> TaskResult<Vec<RuleCandidate>>;
    /// Legacy adapters supply candidates through evaluate and have no segment diagnostics.
    fn report(&self, input: &RulesInput) -> TaskResult<RulesReport> {
        Ok(RulesReport {
            media_id: input.media.media_id.clone(),
            transcript_revision_id: input.transcript_id.clone(),
            rule_version_id: input.rules.rule_version_id.clone(),
            rule_sha256: input.rules.sha256.clone(),
            candidates: self.evaluate(input)?,
            diagnostics: Vec::new(),
            diagnostics_available: false,
            screening: None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewDraft {
    pub task_id: String,
    pub project_id: String,
    pub media_id: String,
    pub transcript_id: String,
    pub rule_version_id: String,
    pub plan: ReviewPlan,
    pub operator_id: String,
    pub evidence_segment_ids: Vec<String>,
}

pub trait ReviewService: Send + Sync {
    fn create_draft(&self, draft: &ReviewDraft) -> TaskResult<ReviewReceipt>;
    fn revise(&self, update: &ReviewUpdate) -> TaskResult<ReviewReceipt>;
    fn approved_plan(&self, review_id: &str, revision: u64) -> TaskResult<ApprovedPlan>;
}

/// Renders and verifies only inside the issued staging directory.
pub trait ExportPort: Send + Sync {
    fn stage(
        &self,
        _plan: &ApprovedPlan,
        _staging: &ExportStaging,
        _control: &dyn JobControl,
    ) -> TaskResult<Vec<VerifiedExportItem>> {
        Err(crate::runtime::fault(
            ErrorCode::CapabilityUnavailable,
            "export adapter requires structured execution",
        ))
    }

    fn estimate_export_space(&self, _input: &FrozenExportInput) -> TaskResult<ExportSpaceEstimate> {
        Err(crate::runtime::fault(
            ErrorCode::CapabilityUnavailable,
            "export capacity estimate unavailable",
        ))
    }

    fn stage_with_context(
        &self,
        input: &FrozenExportInput,
        staging: &ExportStaging,
        context: &ExportStageContext<'_>,
    ) -> ExportStageOutcome {
        match self.stage(&input.approved, staging, context.control) {
            Ok(items) => ExportStageOutcome::Ready(items),
            Err(error) => ExportStageOutcome::Failed {
                error: TaskError {
                    message: "legacy export staging failed".into(),
                    ..error
                },
                items: Vec::new(),
            },
        }
    }
}

/// A host-validated old root is opened by the adapter in read-only mode.
pub trait LegacyPreviewPort: Send + Sync {
    fn preview(&self, old_root: &Path) -> TaskResult<LegacyPreview>;
}

pub trait LegacyImportService: Send + Sync {
    fn submit_import(
        &self,
        request_id: &str,
        preview: &LegacyPreview,
        selected_record_indices: &[u32],
    ) -> TaskResult<SubmissionReceipt>;
}
