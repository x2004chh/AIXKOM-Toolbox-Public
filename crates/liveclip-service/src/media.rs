use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomIdentity {
    pub provider: String,
    pub room_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum BroadcastIdentity {
    ProviderStable(String),
    ConfirmedSession(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorState {
    Offline,
    AuthorizationRequired,
    RateLimited,
    ResolutionFailed,
    Monitoring,
    Recording,
    InsufficientEvidence,
    Paused,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceQuery {
    pub room: RoomIdentity,
    pub source_ref: String,
    pub preferred_quality: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceCapabilities {
    pub provider: String,
    pub requires_authorization: bool,
    pub supports_stable_broadcast_id: bool,
}

/// Opaque, short-lived source reference. Used only in memory by source and capture adapters.
pub struct ResolvedSource {
    pub opaque_handle: String,
    pub stable_broadcast_id: Option<String>,
    pub actual_quality: Option<String>,
}

pub enum SourceObservation {
    Offline,
    Live(ResolvedSource),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopMode {
    Pause,
    SaveOnly,
    SaveAndDispatch,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrozenDispatch {
    pub lane: String,
    pub rule_version_id: Option<String>,
    pub parameters: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaptureRequest {
    pub recording_id: String,
    pub attempt: u64,
    pub next_segment: u64,
    pub config_version: u64,
    pub relative_dir: String,
    pub route: Vec<FrozenDispatch>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeBasis {
    StreamPts,
    RecordingRelative,
    UtcUnix,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeBase {
    pub numerator: u32,
    pub denominator: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeSpan {
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GapObservation {
    pub observed_at_ms: u64,
    pub end_ms: Option<u64>,
    pub time_basis: GapTimeBasis,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VerifiedMedia {
    pub media_id: String,
    pub sha256: String,
    pub file_bytes: u64,
    pub duration_ms: u64,
    pub streams: Value,
    pub first_pts: Option<i64>,
    pub timebase: Option<TimeBase>,
    pub source_start_ms: Option<i64>,
    pub source_time_basis: Option<TimeBasis>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClosedSegment {
    pub segment: u64,
    pub staged_relative_path: String,
    pub destination_relative_path: String,
    pub media: VerifiedMedia,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureExit {
    NaturalEnd,
    Paused,
    Stopped,
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AsrInput {
    pub media: VerifiedMedia,
    pub cache_key: String,
    pub engine_build: String,
    pub model_sha256: String,
    pub language: Option<String>,
    pub decode_parameters: Value,
    pub window_strategy_version: u64,
    pub decode_spec_version: u64,
    pub transcript_schema_version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsrWindow {
    pub number: u64,
    pub decode: TimeSpan,
    pub core: TimeSpan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptSegment {
    pub segment_id: String,
    pub time: TimeSpan,
    pub text: String,
    pub raw_segment_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WindowOutput {
    Segments {
        segments: Vec<TranscriptSegment>,
        engine_result: Value,
    },
    NoAudio,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleVersion {
    pub rule_version_id: String,
    pub pack_id: String,
    pub version: u64,
    pub sha256: String,
    pub canonical_rules: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RulesInput {
    pub media: VerifiedMedia,
    pub transcript_id: String,
    pub transcript_revision: u64,
    pub segments: Vec<TranscriptSegment>,
    pub rules: RuleVersion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleCandidate {
    pub product_key: String,
    pub time: TimeSpan,
    pub evidence_segment_ids: Vec<String>,
    pub reasons: Vec<String>,
    pub conflicts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanSegment {
    pub media_id: String,
    pub media_sha256: String,
    pub source: TimeSpan,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewPlan {
    pub version: u64,
    pub segments: Vec<PlanSegment>,
    pub settings: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReviewChange {
    Edit { plan: ReviewPlan },
    Approve,
    Reject,
    Undo { revision: u64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewUpdate {
    pub task_id: String,
    pub review_id: String,
    pub expected_revision: u64,
    pub operator_id: String,
    pub change: ReviewChange,
    pub evidence_segment_ids: Vec<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    Draft,
    Approved,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewReceipt {
    pub review_id: String,
    pub revision: u64,
    pub plan_version: u64,
    pub state: ReviewState,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovedPlan {
    pub review_id: String,
    pub review_revision: u64,
    pub transcript_id: String,
    pub rule_version_id: String,
    pub plan_sha256: String,
    pub plan: ReviewPlan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportStaging {
    pub export_id: String,
    pub staging_dir: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportItemKind {
    Video,
    Subtitles,
    Manifest,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VerifiedExportItem {
    pub relative_path: String,
    pub kind: ExportItemKind,
    pub sha256: String,
    pub file_bytes: u64,
    pub verification: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LegacyPreview {
    pub workspace_id: String,
    pub snapshot_sha256: String,
    pub records: Vec<LegacyRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LegacyCompatibility {
    Imported,
    MissingReference,
    Unsupported,
    Quarantined,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LegacyRecord {
    pub source_kind: String,
    pub source_key: String,
    pub source_version: String,
    pub content_sha256: String,
    pub compatibility: LegacyCompatibility,
    pub sanitized_payload: Value,
    pub isolation_reason: Option<String>,
    pub missing_refs: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapTimeBasis {
    RecordingRelative,
    UtcUnix,
}
