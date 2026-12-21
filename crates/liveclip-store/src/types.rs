//! Durable task identifiers and read models shared with the application service.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_SAFE_SEQUENCE: u64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    Recording,
    Monitor,
    Import,
    Rules,
    Transcribe,
    Export,
}

impl TaskKind {
    pub const fn priority(self) -> u8 {
        match self {
            Self::Recording => 100,
            Self::Monitor => 90,
            Self::Import => 60,
            Self::Rules => 50,
            Self::Transcribe => 20,
            Self::Export => 10,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Queued,
    Running,
    Stopping,
    Recovering,
    Paused,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidInput,
    RequestConflict,
    RevisionConflict,
    NotFound,
    ShuttingDown,
    StaleFence,
    LeaseExpired,
    WriterUnverified,
    StorageBusy,
    StorageUnavailable,
    SchemaUnsupported,
    MigrationMismatch,
    CounterExhausted,
    SourceAuthorizationRequired,
    SourceRateLimited,
    SourceUnavailable,
    InsufficientEvidence,
    CapabilityUnavailable,
    DiskFull,
    VerificationFailed,
    PublicationConflict,
    Cancelled,
    DiskLow,
    DbNoSpace,
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskError {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
    pub retry_at_ms: Option<i64>,
}

pub type TaskResult<T> = Result<T, TaskError>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskSubmission {
    pub request_id: String,
    pub kind: TaskKind,
    pub input_version: u64,
    pub input: Value,
    pub max_attempts: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmissionReceipt {
    pub task_id: String,
    pub state: TaskState,
    pub created: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub version: u64,
    pub position: Value,
}

/// The worker's fencing identity. Excluded from snapshots, notifications and bridge payloads.
#[derive(Clone, PartialEq, Eq)]
pub struct TaskFence {
    pub task_id: String,
    pub owner_id: String,
    pub generation: u64,
    pub fence: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct TaskLease {
    pub identity: TaskFence,
    pub heartbeat_at_ms: i64,
    pub lease_until_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointDecision {
    Continue,
    Yield,
    Cancel,
    Drain,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskView {
    pub task_id: String,
    pub kind: TaskKind,
    pub state: TaskState,
    pub revision: u64,
    pub retry_at_ms: Option<i64>,
    pub cancel_requested: bool,
    pub checkpoint: Option<Checkpoint>,
    pub error: Option<TaskError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingState {
    Waiting,
    Recording,
    Interrupted,
    Backoff,
    DiskFull,
    Paused,
    Stopped,
    Complete,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingView {
    pub recording_id: String,
    pub room_id: String,
    pub broadcast_id: String,
    pub revision: u64,
    pub state: RecordingState,
    pub attempt: u64,
    pub next_segment: u64,
    pub last_write_at_ms: Option<i64>,
    pub error: Option<TaskError>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventCursor {
    pub database_generation: String,
    pub sequence: u64,
}

/// The business fields mirror TaskEvent; sequence belongs to the private LiveClip database.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskEvent {
    pub job_id: String,
    pub sequence: u64,
    pub kind: String,
    pub payload: Value,
    pub ts: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventPage {
    pub events: Vec<TaskEvent>,
    pub next_cursor: EventCursor,
    pub high_watermark: u64,
    pub floor: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RebuildReason {
    Expired,
    Future,
    DatabaseGenerationMismatch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RebuildHint {
    pub reason: RebuildReason,
    pub database_generation: String,
    pub high_watermark: u64,
    pub floor: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum EventRead {
    Page(EventPage),
    Rebuild(RebuildHint),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveclipSnapshot {
    pub cursor: EventCursor,
    pub floor: u64,
    pub summary: TaskSummary,
    pub recordings: Vec<RecordingView>,
    pub active_tasks: Vec<TaskView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSummary {
    pub queued: u64,
    pub active: u64,
    pub paused: u64,
    pub failed: u64,
}
