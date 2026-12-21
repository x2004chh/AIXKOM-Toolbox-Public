//! Wiring between the service's frozen export input and L7's internal types.

use crate::{
    AvailableSpace, CapacityPort, ExportContext, ExportInput, ExportMedia, ExportTranscript,
    GapEvidence, ItemOutcome, ManagedExportExecutor, MediaExport, MediaOrigin, PlanHashVersion,
    StageFailure, StageOutcome, TranscriptContent, error, output,
};
use liveclip_service::{
    ApprovedPlan, ApprovedTranscriptIds, CheckpointDecision, ErrorCode, ExportAvailableSpace,
    ExportPort, ExportScratch, ExportSpaceEstimate, ExportStageContext, ExportStageItem,
    ExportStageOutcome, ExportStaging, ExportWriterAttempt, FrozenContinuity, FrozenExportInput,
    FrozenExportMedium, FrozenTranscriptSelection, HeldExportStage, JobControl, TaskError,
    TaskResult, VerifiedExportItem,
};
use media_process::WriterScope;
use std::borrow::Cow;
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Instant;

const COMPLETE: &str = "complete";

fn invalid(message: &'static str) -> TaskError {
    error(ErrorCode::InvalidInput, message)
}

impl<'a> TryFrom<&'a FrozenExportInput> for ExportInput<'a> {
    type Error = TaskError;

    /// Read-only paths are borrowed from the held references, so the returned input
    /// cannot outlive the guards that pin the source files.
    fn try_from(frozen: &'a FrozenExportInput) -> TaskResult<Self> {
        // The store returns a mapping exactly for plan_hash_version 2 and None for version 1.
        let plan_hash = match &frozen.transcript_ids {
            Some(ids) => {
                require_planned_mapping(&frozen.approved, ids)?;
                PlanHashVersion::Frozen
            }
            None => PlanHashVersion::Legacy,
        };
        let mut media = Vec::with_capacity(frozen.media.len());
        let mut transcripts = Vec::new();
        for medium in &frozen.media {
            if let Some(track) = selected_track(frozen, medium)? {
                transcripts.push(track);
            }
            media.push(ExportMedia {
                media: medium.media.clone(),
                readonly_path: Cow::Borrowed(medium.readonly.readonly_path()),
                origin: media_origin(medium)?,
                gaps: gap_evidence(&medium.continuity, medium.media.duration_ms),
            });
        }
        Ok(Self {
            approved: frozen.approved.clone(),
            plan_hash,
            primary_media_id: frozen.primary_media_id.clone(),
            media,
            transcripts,
        })
    }
}

/// A frozen mapping is part of the hashed plan settings. The service copy must agree.
fn require_planned_mapping(approved: &ApprovedPlan, ids: &ApprovedTranscriptIds) -> TaskResult<()> {
    let planned = approved
        .plan
        .settings
        .get("transcript_ids")
        .map(|value| serde_json::from_value::<ApprovedTranscriptIds>(value.clone()))
        .transpose()
        .map_err(|_| invalid("invalid frozen transcript map"))?;
    if planned.as_ref() != Some(ids) {
        return Err(invalid(
            "frozen transcript mapping differs from the approved plan",
        ));
    }
    Ok(())
}

/// Legacy approvals select only the primary track. A frozen mapping selects per medium and
/// a JSON null entry means no completed track existed at approval.
fn selected_track(
    frozen: &FrozenExportInput,
    medium: &FrozenExportMedium,
) -> TaskResult<Option<ExportTranscript>> {
    let media_id = medium.media.media_id.as_str();
    let expected = if media_id == frozen.primary_media_id {
        Some(frozen.approved.transcript_id.as_str())
    } else {
        frozen
            .transcript_ids
            .as_ref()
            .and_then(|ids| ids.get(media_id))
            .and_then(Option::as_deref)
    };
    match (&medium.transcript, expected) {
        (FrozenTranscriptSelection::NoSelectedTrack, None) => Ok(None),
        (FrozenTranscriptSelection::Selected(track), Some(expected))
            if track.transcript_id == expected =>
        {
            if track.state != COMPLETE {
                return Err(invalid("selected export transcript is not complete"));
            }
            Ok(Some(ExportTranscript {
                media_id: media_id.to_owned(),
                transcript_id: track.transcript_id.clone(),
                revision: track.revision,
                offset_ms: track.media_offset_ms,
                content: TranscriptContent::Complete(track.segments.clone()),
            }))
        }
        _ => Err(invalid(
            "frozen transcript selection differs from the approved mapping",
        )),
    }
}

/// Only a persisted container origin whose plan zero coincides with it is usable. Neither
/// `first_pts` nor `source_start_ms` is substituted when evidence is missing.
fn media_origin(medium: &FrozenExportMedium) -> TaskResult<Option<MediaOrigin>> {
    match (medium.container_origin, medium.plan_offset_ms) {
        (Some(origin), Some(0)) => Ok(Some(MediaOrigin {
            stream_index: origin.stream_index,
            pts: origin.pts,
            numerator: origin.numerator,
            denominator: origin.denominator,
        })),
        (Some(_), Some(_)) => Err(invalid(
            "approved plan zero differs from the container origin",
        )),
        _ => Ok(None),
    }
}

/// The initial projection supports only a proven prefix with all recording gaps outside it.
fn gap_evidence(continuity: &FrozenContinuity, duration_ms: u64) -> GapEvidence {
    match &continuity.recording_gaps {
        Some(gaps) if !gaps.is_empty() => match continuity.continuous_ranges.as_deref() {
            Some([range]) if range.start_ms == 0 && (1..=duration_ms).contains(&range.end_ms) => {
                let unknown = (range.end_ms < duration_ms).then_some(crate::SourceGap {
                    start_ms: range.end_ms,
                    end_ms: Some(duration_ms),
                });
                GapEvidence::Checked(unknown.into_iter().collect())
            }
            _ => GapEvidence::Unresolved,
        },
        _ => GapEvidence::Checked(Vec::new()),
    }
}

/// Presents the service's preflight sample to L7's own capacity check.
struct SampledCapacity(ExportAvailableSpace);

impl CapacityPort for SampledCapacity {
    fn available(&self, _scratch: &Path, _staging: &Path) -> TaskResult<AvailableSpace> {
        Ok(AvailableSpace {
            scratch_bytes: self.0.scratch_bytes,
            staging_bytes: self.0.staging_bytes,
            shared_volume: self.0.shared_volume,
        })
    }
}

impl From<StageOutcome> for ExportStageOutcome {
    fn from(outcome: StageOutcome) -> Self {
        match outcome {
            StageOutcome::Ready(items) => Self::Ready(items),
            StageOutcome::Suspended(
                decision @ (CheckpointDecision::Yield
                | CheckpointDecision::Drain
                | CheckpointDecision::Cancel),
            ) => Self::Suspended(decision),
            StageOutcome::Suspended(CheckpointDecision::Continue) => {
                let failure = output::Progress::default()
                    .failure(invalid("an export cannot suspend with Continue"));
                Self::from(StageOutcome::Failed(failure))
            }
            StageOutcome::Failed(StageFailure { error, items }) => Self::Failed {
                error,
                items: items
                    .into_iter()
                    .map(|item| match item {
                        ItemOutcome::Pending(kind) => ExportStageItem::Pending(kind),
                        ItemOutcome::Verified(item) => ExportStageItem::Verified(item),
                        ItemOutcome::Failed(kind, error) => ExportStageItem::Failed(kind, error),
                    })
                    .collect(),
            },
        }
    }
}

/// Removes host paths and the private scratch token from diagnostics.
struct Redaction {
    secrets: Vec<String>,
}

impl Redaction {
    fn new(input: &FrozenExportInput, staging: &ExportStaging, scratch: &ExportScratch) -> Self {
        let mut secrets = vec![
            scratch.key.clone(),
            scratch.directory.to_string_lossy().into_owned(),
            staging.staging_dir.to_string_lossy().into_owned(),
        ];
        secrets.extend(input.media.iter().map(|medium| {
            medium
                .readonly
                .readonly_path()
                .to_string_lossy()
                .into_owned()
        }));
        secrets.retain(|secret| !secret.is_empty());
        Self { secrets }
    }

    fn error(&self, error: TaskError) -> TaskError {
        let message = &error.message;
        let leaks = self
            .secrets
            .iter()
            .any(|secret| message.contains(secret.as_str()))
            || message.contains(":\\")
            || message.contains(":/")
            || message.contains("\\\\");
        if leaks {
            TaskError {
                message: "export staging failed".into(),
                ..error
            }
        } else {
            error
        }
    }

    fn outcome(&self, outcome: ExportStageOutcome) -> ExportStageOutcome {
        match outcome {
            ExportStageOutcome::Failed { error, items } => ExportStageOutcome::Failed {
                error: self.error(error),
                items: items
                    .into_iter()
                    .map(|item| match item {
                        ExportStageItem::Failed(kind, error) => {
                            ExportStageItem::Failed(kind, self.error(error))
                        }
                        other => other,
                    })
                    .collect(),
            },
            other => other,
        }
    }
}

impl MediaExport {
    /// Stages through one Job bound to this attempt, then passes the reclaimed writer scope
    /// to `LiveclipService::run_export_with_writer` for the checkpoint or terminal commit.
    pub fn stage_with_writer(
        &self,
        scope: &WriterScope,
        attempt: ExportWriterAttempt<'_>,
        deadline: Instant,
    ) -> TaskResult<HeldExportStage> {
        let executor = Arc::new(ManagedExportExecutor::begin(
            scope,
            attempt.owner,
            attempt.previous,
            deadline,
        )?);
        let media = Self {
            tools: self.tools.clone(),
            executor: executor.clone(),
            host_sync_failed: Some(AtomicBool::new(false)),
        };
        let outcome = media.stage_with_context(attempt.input, attempt.staging, &attempt.context);
        // All renderer-owned handles have closed. Failed host synchronization leaves Pending.
        if media
            .host_sync_failed
            .as_ref()
            .is_some_and(|failed| failed.load(Ordering::Relaxed))
        {
            return Err(error(
                ErrorCode::WriterUnverified,
                "export host file synchronization is unverified",
            ));
        }
        let (_, guard) = executor.finish()?;
        Ok(HeldExportStage::new(outcome, guard))
    }
}

impl ExportPort for MediaExport {
    fn stage(
        &self,
        _plan: &ApprovedPlan,
        _staging: &ExportStaging,
        _control: &dyn JobControl,
    ) -> TaskResult<Vec<VerifiedExportItem>> {
        Err(error(
            ErrorCode::CapabilityUnavailable,
            "export requires host-frozen media, transcript, and scheduler context",
        ))
    }

    /// The scratch budget already counts the PCM bytes twice (segments and assembled copy).
    fn estimate_export_space(&self, input: &FrozenExportInput) -> TaskResult<ExportSpaceEstimate> {
        let estimate = self.estimate(&ExportInput::try_from(input)?)?;
        Ok(ExportSpaceEstimate {
            scratch_bytes: estimate.scratch_bytes,
            staging_bytes: estimate.staging_bytes,
        })
    }

    fn stage_with_context(
        &self,
        input: &FrozenExportInput,
        staging: &ExportStaging,
        context: &ExportStageContext<'_>,
    ) -> ExportStageOutcome {
        let redaction = Redaction::new(input, staging, context.scratch);
        let outcome = match ExportInput::try_from(input) {
            Ok(converted) => {
                let capacity = SampledCapacity(context.capacity);
                self.stage_input(
                    &converted,
                    staging,
                    &ExportContext {
                        scratch: &context.scratch.directory,
                        checkpoint: context.checkpoint,
                        capacity: &capacity,
                        control: context.control,
                    },
                )
            }
            Err(problem) => StageOutcome::Failed(output::Progress::default().failure(problem)),
        };
        redaction.outcome(ExportStageOutcome::from(outcome))
    }
}

#[cfg(test)]
mod capture_projection_tests {
    use super::*;

    #[test]
    fn projection_marks_unknown_tail_with_a_nonempty_half_open_interval() {
        let mut continuity = FrozenContinuity {
            recording_gaps: Some(vec![liveclip_service::CaptureGapView {
                gap_id: "gap".into(),
                recording_id: "recording".into(),
                observed_at_ms: 1,
                end_ms: None,
                time_basis: "utc_unix".into(),
                reason: "interrupted".into(),
            }]),
            continuous_ranges: None,
        };
        assert!(matches!(
            gap_evidence(&continuity, 1000),
            GapEvidence::Unresolved
        ));
        continuity.continuous_ranges = Some(vec![liveclip_service::TimeSpan {
            start_ms: 0,
            end_ms: 900,
        }]);
        let GapEvidence::Checked(gaps) = gap_evidence(&continuity, 1000) else {
            panic!("expected local projection");
        };
        assert!(matches!(
            &gaps[..],
            [crate::SourceGap {
                start_ms: 900,
                end_ms: Some(1000)
            }]
        ));
    }
}
