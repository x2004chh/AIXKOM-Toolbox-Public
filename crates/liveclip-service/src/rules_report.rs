use crate::{runtime::fault, *};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulesReport {
    pub media_id: String,
    pub transcript_revision_id: String,
    pub rule_version_id: String,
    pub rule_sha256: String,
    pub candidates: Vec<RuleCandidate>,
    pub diagnostics: Vec<SegmentDiagnostic>,
    pub diagnostics_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screening: Option<ScreeningStats>,
}

/// Counts only. Never store request bodies, model responses or credentials here.
#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreeningStats {
    pub rule_hits: usize,
    pub excluded: usize,
    pub ai_ok: usize,
    pub ai_failed: usize,
    pub ai_clips: usize,
    pub ai_added: usize,
    pub target_min_ms: Option<u64>,
    pub target_max_ms: Option<u64>,
    pub preferred: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentDiagnostic {
    pub segment_id: String,
    /// Half-open interval on the sealed source media timeline.
    pub time: TimeSpan,
    pub reason: SegmentDiagnosticReason,
    pub matched_terms: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SegmentDiagnosticReason {
    NoMatch,
    HardExclude,
    DownWeighted,
    TooShort,
    Other,
}

impl LiveclipService {
    /// Evaluates and publishes evidence without changing review state or plan approval.
    pub fn run_rules_report(
        &self,
        identity: &TaskFence,
        input: &RulesInput,
        adapter: &dyn RulesPort,
    ) -> TaskResult<RulesReport> {
        self.store.validate_worker(identity, self.clock.now_ms())?;
        if self.store.task(&identity.task_id)?.kind != TaskKind::Rules {
            return Err(fault(ErrorCode::InvalidInput, "expected a rules task"));
        }

        let report = adapter.report(input)?;
        validate_report(input, &report)?;
        let payload = serde_json::to_value(&report)?;
        let gate = self.lifecycle()?;
        let view =
            self.store
                .finish_rules_report(identity, &payload, *gate, self.clock.now_ms())?;
        drop(gate);
        self.wake.wake();
        if view.state != TaskState::Succeeded {
            return Err(fault(
                ErrorCode::Cancelled,
                "rules report was not submitted",
            ));
        }
        Ok(report)
    }

    /// Reads only evidence committed for a successful report task.
    pub fn rules_report(&self, task_id: &str) -> TaskResult<Option<RulesReport>> {
        let view = self.store.task(task_id)?;
        if view.kind != TaskKind::Rules || view.state != TaskState::Succeeded {
            return Ok(None);
        }
        view.checkpoint
            .filter(|checkpoint| {
                checkpoint.version == LiveclipStore::RULES_REPORT_CHECKPOINT_VERSION
            })
            .map(|checkpoint| serde_json::from_value(checkpoint.position).map_err(Into::into))
            .transpose()
    }
}

fn validate_report(input: &RulesInput, report: &RulesReport) -> TaskResult<()> {
    if report.media_id != input.media.media_id
        || report.transcript_revision_id != input.transcript_id
        || report.rule_version_id != input.rules.rule_version_id
        || report.rule_sha256 != input.rules.sha256
    {
        return Err(fault(
            ErrorCode::VerificationFailed,
            "rules report identity differs from its input",
        ));
    }
    if !report.diagnostics_available && !report.diagnostics.is_empty() {
        return Err(fault(
            ErrorCode::VerificationFailed,
            "unavailable diagnostics must be empty",
        ));
    }
    if report.diagnostics.is_empty() {
        return Ok(());
    }

    let segments = input
        .segments
        .iter()
        .map(|segment| (segment.segment_id.as_str(), &segment.time))
        .collect::<BTreeMap<_, _>>();
    if segments.len() != input.segments.len()
        || report.diagnostics.iter().any(|diagnostic| {
            diagnostic.time.start_ms >= diagnostic.time.end_ms
                || diagnostic.time.end_ms > input.media.duration_ms
                || segments.get(diagnostic.segment_id.as_str()).copied() != Some(&diagnostic.time)
        })
    {
        return Err(fault(
            ErrorCode::VerificationFailed,
            "rules diagnostic does not match a source segment",
        ));
    }
    Ok(())
}
