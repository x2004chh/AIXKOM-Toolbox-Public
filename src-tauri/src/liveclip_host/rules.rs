use super::{
    LiveclipInstance, fault,
    scheduler::{ClaimedWork, WORK_LEASE},
};
use liveclip_rules::RuleEngine;
use liveclip_service::{
    ErrorCode, LiveclipManagement, ReviewDraft, ReviewReceipt, RevisionRequest, RuleVersion,
    RulesInput, RulesReport, TaskFinish, TaskKind, TaskResult, TaskService, TaskState, WorkerQueue,
};
use serde::Deserialize;

#[path = "rules_ai.rs"]
mod ai;

#[derive(Deserialize)]
struct FrozenRuleRequest {
    media_id: String,
    transcript_id: String,
    rule_version_id: String,
    #[serde(default)]
    ai_mode: String,
    #[serde(default)]
    ai_config_id: String,
    #[serde(default)]
    ai_instructions: String,
    #[serde(default)]
    ai_remote_confirmed: bool,
    #[serde(default)]
    local_rule_fallback: bool,
}

impl LiveclipInstance {
    /// Consumes the reserved short-task slot. IDs name immutable store revisions.
    pub(crate) fn run_rules(&self, work: ClaimedWork) -> TaskResult<RulesReport> {
        let ClaimedWork { task, slot: _slot } = work;
        if task.request.kind != TaskKind::Rules {
            return Err(invalid("liveclip_rules_claim_invalid"));
        }
        let owner = task.lease.identity;
        let result = (|| {
            if task.request.input_version != 1 {
                return Err(invalid("liveclip_rules_input_version_invalid"));
            }
            let frozen: FrozenRuleRequest = serde_json::from_value(task.request.input)
                .map_err(|_| invalid("liveclip_rules_frozen_ids_required"))?;
            self.service.heartbeat(&owner, WORK_LEASE)?;
            let media = self.speech.verified_media(&frozen.media_id)?;
            let track = self
                .store
                .transcripts(&frozen.media_id)?
                .into_iter()
                .find(|track| {
                    track.transcript_id == frozen.transcript_id && track.state == "complete"
                })
                .ok_or_else(|| invalid("liveclip_rules_frozen_track_unavailable"))?;
            let segments = serde_json::from_value(
                track
                    .segments
                    .ok_or_else(|| invalid("liveclip_rules_frozen_track_unavailable"))?,
            )
            .map_err(|_| invalid("liveclip_rules_frozen_track_invalid"))?;
            let rule = self
                .store
                .rule_versions(None)?
                .into_iter()
                .find(|version| version.rule_version_id == frozen.rule_version_id)
                .ok_or_else(|| invalid("liveclip_rules_frozen_version_unavailable"))?;
            let input = RulesInput {
                media,
                transcript_id: track.transcript_id,
                transcript_revision: track.revision,
                segments,
                rules: RuleVersion {
                    rule_version_id: rule.rule_version_id,
                    pack_id: rule.pack_id,
                    version: rule.version,
                    sha256: rule.sha256,
                    canonical_rules: rule.canonical_rules,
                },
            };
            if frozen.ai_mode.is_empty() {
                self.service.run_rules_report(&owner, &input, &RuleEngine)
            } else {
                let adapter = ai::Adapter {
                    service: &self.service,
                    owner: &owner,
                    request: &frozen,
                    root: self
                        .store
                        .storage_directory()
                        .parent()
                        .ok_or_else(|| invalid("liveclip_ai_config"))?,
                };
                self.service.run_rules_report(&owner, &input, &adapter)
            }
        })();
        if let Err(error) = &result
            && !matches!(error.code, ErrorCode::StaleFence | ErrorCode::LeaseExpired)
            && matches!(
                self.service.task(&owner.task_id)?.state,
                TaskState::Running | TaskState::Stopping
            )
        {
            let completion = match error.code {
                ErrorCode::Cancelled => TaskFinish::Cancelled,
                ErrorCode::ShuttingDown => TaskFinish::Yielded,
                _ => TaskFinish::Failed(error.clone()),
            };
            self.service.finish(&owner, &completion)?;
        }
        result
    }

    pub(crate) fn rules_report(&self, task_id: &str) -> TaskResult<Option<RulesReport>> {
        self.service.rules_report(task_id)
    }

    /// A report is only provenance for a draft. Approval remains an explicit ReviewService action.
    pub(crate) fn create_rules_draft(
        &self,
        command: &RevisionRequest,
        draft: &ReviewDraft,
    ) -> TaskResult<ReviewReceipt> {
        let report = self
            .rules_report(&draft.task_id)?
            .ok_or_else(|| invalid("liveclip_rules_successful_report_required"))?;
        if report.media_id != draft.media_id
            || report.transcript_revision_id != draft.transcript_id
            || report.rule_version_id != draft.rule_version_id
            || draft.evidence_segment_ids.iter().any(|id| {
                !report
                    .candidates
                    .iter()
                    .any(|candidate| candidate.evidence_segment_ids.contains(id))
            })
        {
            return Err(invalid("liveclip_rules_report_evidence_mismatch"));
        }
        self.service.create_review_draft(command, draft)
    }
}

fn invalid(message: &'static str) -> liveclip_service::TaskError {
    fault(ErrorCode::InvalidInput, message, false)
}
