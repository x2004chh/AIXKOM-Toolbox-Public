use crate::{runtime::fault, *};
use serde_json::Value;

pub trait LiveclipManagement: Send + Sync {
    fn stop_recording_checked(
        &self,
        command: &RevisionRequest,
        recording_id: &str,
        mode: StopMode,
    ) -> TaskResult<RecordingView>;
    fn cancel_checked(&self, command: &RevisionRequest, task_id: &str) -> TaskResult<TaskView>;
    fn retry_task(&self, command: &RevisionRequest, task_id: &str) -> TaskResult<TaskView>;
    fn import_preview(
        &self,
        old_root: &std::path::Path,
        adapter: &dyn LegacyPreviewPort,
    ) -> TaskResult<LegacyPreview>;
    fn confirm_import(
        &self,
        command: &RevisionRequest,
        preview: &LegacyPreview,
        indices: &[u32],
    ) -> TaskResult<SubmissionReceipt>;
    fn settings(&self) -> LiveclipSettings;
    fn rooms(&self, include_removed: bool) -> TaskResult<Vec<MonitorRoom>>;
    fn mutate_room(
        &self,
        command: &RevisionRequest,
        change: &MonitorChange,
    ) -> TaskResult<MonitorRoom>;
    fn media(&self, limit: u32, after_id: Option<&str>) -> TaskResult<Vec<MediaView>>;
    fn projects(&self) -> TaskResult<Vec<ProjectView>>;
    fn open_project(&self, id: &str) -> TaskResult<ProjectView>;
    fn create_project(
        &self,
        command: &RevisionRequest,
        name: &str,
        media_ids: &[String],
    ) -> TaskResult<ProjectView>;
    fn rebind_project_media(
        &self,
        command: &RevisionRequest,
        binding: &ProjectRebind,
    ) -> TaskResult<ProjectView>;
    fn transcripts(&self, media_id: &str) -> TaskResult<Vec<TranscriptView>>;
    fn import_srt(
        &self,
        command: &RevisionRequest,
        media_id: &str,
        srt: &str,
    ) -> TaskResult<TranscriptView>;
    fn edit_transcript(
        &self,
        command: &RevisionRequest,
        base_id: &str,
        segments: &[TranscriptSegment],
    ) -> TaskResult<TranscriptView>;
    fn rule_versions(&self, pack_id: Option<&str>) -> TaskResult<Vec<RulePackVersion>>;
    fn write_rule_version(
        &self,
        command: &RevisionRequest,
        change: &RulePackChange,
    ) -> TaskResult<RulePackVersion>;
    fn review_state(&self, review_id: &str) -> TaskResult<ReviewReceipt>;
    fn create_review_draft(
        &self,
        command: &RevisionRequest,
        draft: &ReviewDraft,
    ) -> TaskResult<ReviewReceipt>;
    fn revise_review(
        &self,
        command: &RevisionRequest,
        update: &ReviewUpdate,
    ) -> TaskResult<ReviewReceipt>;
    fn submit_export(
        &self,
        command: &RevisionRequest,
        export: &ExportSubmission,
    ) -> TaskResult<SubmissionReceipt>;
    fn export_receipt(&self, task_id: &str) -> TaskResult<ExportReceipt>;
    fn exports(&self) -> TaskResult<Vec<ExportReceipt>>;
    fn import_batch(&self, task_id: &str) -> TaskResult<ImportBatchView>;
}

impl LiveclipManagement for LiveclipService {
    fn stop_recording_checked(
        &self,
        command: &RevisionRequest,
        recording_id: &str,
        mode: StopMode,
    ) -> TaskResult<RecordingView> {
        let mode = crate::runtime::wire_string(mode)?;
        self.mutate(|now| {
            self.store
                .stop_recording_checked(command, recording_id, &mode, now)
        })
    }

    fn cancel_checked(&self, command: &RevisionRequest, task_id: &str) -> TaskResult<TaskView> {
        self.mutate(|_| {
            // Export cancellation shares the destination boundary with TaskService::cancel.
            // mutate already holds lifecycle, so this takes the destination guard second.
            let _guard = match self.write_scope(task_id)? {
                Some(scope @ WriteScope::ExportDestination { .. }) => {
                    Some(self.ownership.acquire(&scope)?)
                }
                _ => None,
            };
            self.store
                .cancel_checked(command, task_id, self.clock.now_ms())
        })
    }

    fn retry_task(&self, command: &RevisionRequest, task_id: &str) -> TaskResult<TaskView> {
        self.mutate(|now| self.store.retry_task(command, task_id, now))
    }

    fn import_preview(
        &self,
        old_root: &std::path::Path,
        adapter: &dyn LegacyPreviewPort,
    ) -> TaskResult<LegacyPreview> {
        if !old_root.is_absolute() {
            return Err(fault(
                ErrorCode::InvalidInput,
                "legacy root must be an approved absolute path",
            ));
        }
        adapter.preview(old_root)
    }

    fn confirm_import(
        &self,
        command: &RevisionRequest,
        preview: &LegacyPreview,
        indices: &[u32],
    ) -> TaskResult<SubmissionReceipt> {
        if command.expected_revision != 0 {
            return Err(fault(
                ErrorCode::RevisionConflict,
                "import confirmation requires a fresh snapshot selection",
            ));
        }
        self.submit_import(&command.request_id, preview, indices)
    }

    fn settings(&self) -> LiveclipSettings {
        LiveclipSettings {
            schema_version: SCHEMA_VERSION,
            storage_directory: self.store.storage_directory().to_path_buf(),
            export_directory_publisher: self.directories.is_some(),
            external_media_resolver: self.media_references().is_ok(),
        }
    }
    fn rooms(&self, include_removed: bool) -> TaskResult<Vec<MonitorRoom>> {
        self.store.rooms(include_removed)
    }
    fn mutate_room(
        &self,
        command: &RevisionRequest,
        change: &MonitorChange,
    ) -> TaskResult<MonitorRoom> {
        if let MonitorChange::Create(settings) | MonitorChange::Update { settings, .. } = change {
            let route: Vec<FrozenDispatch> =
                serde_json::from_value(settings.route_settings.clone())?;
            if route
                .iter()
                .any(|item| item.lane.trim().is_empty() || item.lane.len() > 128)
            {
                return Err(fault(ErrorCode::InvalidInput, "invalid dispatch lane"));
            }
            let lanes = route
                .iter()
                .map(|lane| &lane.lane)
                .collect::<std::collections::BTreeSet<_>>();
            if lanes.len() != route.len() {
                return Err(fault(ErrorCode::InvalidInput, "duplicate dispatch lane"));
            }
        }
        self.mutate(|now| self.store.mutate_room(command, change, now))
    }
    fn media(&self, limit: u32, after_id: Option<&str>) -> TaskResult<Vec<MediaView>> {
        self.store.media(limit, after_id)
    }
    fn projects(&self) -> TaskResult<Vec<ProjectView>> {
        self.store.projects()
    }
    fn open_project(&self, id: &str) -> TaskResult<ProjectView> {
        self.store.open_project(id)
    }
    fn create_project(
        &self,
        command: &RevisionRequest,
        name: &str,
        media_ids: &[String],
    ) -> TaskResult<ProjectView> {
        self.mutate(|now| self.store.create_project(command, name, media_ids, now))
    }
    fn rebind_project_media(
        &self,
        command: &RevisionRequest,
        binding: &ProjectRebind,
    ) -> TaskResult<ProjectView> {
        let path = self
            .media_references()?
            .resolve_readonly(&binding.readonly_ref)?;
        if !path.is_absolute()
            || crate::files::fingerprint_file(&path)?
                .is_none_or(|file| file.sha256 != binding.sha256)
        {
            return Err(fault(
                ErrorCode::VerificationFailed,
                "replacement file fingerprint does not match",
            ));
        }
        self.mutate(|now| self.store.rebind_project_media(command, binding, now))
    }
    fn transcripts(&self, media_id: &str) -> TaskResult<Vec<TranscriptView>> {
        self.store.transcripts(media_id)
    }
    fn import_srt(
        &self,
        command: &RevisionRequest,
        media_id: &str,
        srt: &str,
    ) -> TaskResult<TranscriptView> {
        let segments = parse_srt(srt)?;
        self.mutate(|now| {
            self.store
                .import_srt_track(command, media_id, &serde_json::to_value(segments)?, now)
        })
    }
    fn edit_transcript(
        &self,
        command: &RevisionRequest,
        base_id: &str,
        segments: &[TranscriptSegment],
    ) -> TaskResult<TranscriptView> {
        self.mutate(|now| {
            self.store
                .edit_transcript(command, base_id, &serde_json::to_value(segments)?, now)
        })
    }
    fn rule_versions(&self, pack_id: Option<&str>) -> TaskResult<Vec<RulePackVersion>> {
        self.store.rule_versions(pack_id)
    }
    fn write_rule_version(
        &self,
        command: &RevisionRequest,
        change: &RulePackChange,
    ) -> TaskResult<RulePackVersion> {
        self.mutate(|now| self.store.write_rule_version(command, change, now))
    }
    fn review_state(&self, review_id: &str) -> TaskResult<ReviewReceipt> {
        map_receipt(self.store.review(review_id)?)
    }
    fn create_review_draft(
        &self,
        command: &RevisionRequest,
        draft: &ReviewDraft,
    ) -> TaskResult<ReviewReceipt> {
        self.mutate(|now| {
            map_receipt(
                self.store
                    .create_review(Some(command), &map_draft(draft)?, now)?,
            )
        })
    }
    fn revise_review(
        &self,
        command: &RevisionRequest,
        update: &ReviewUpdate,
    ) -> TaskResult<ReviewReceipt> {
        self.mutate(|now| {
            map_receipt(
                self.store
                    .revise_review(Some(command), &map_update(update)?, now)?,
            )
        })
    }
    fn submit_export(
        &self,
        command: &RevisionRequest,
        export: &ExportSubmission,
    ) -> TaskResult<SubmissionReceipt> {
        self.mutate(|now| self.store.submit_export(command, export, now))
    }
    fn export_receipt(&self, task_id: &str) -> TaskResult<ExportReceipt> {
        self.store.export_receipt(task_id)
    }
    fn exports(&self) -> TaskResult<Vec<ExportReceipt>> {
        self.store.exports()
    }
    fn import_batch(&self, task_id: &str) -> TaskResult<ImportBatchView> {
        self.store.import_batch(task_id)
    }
}

impl ReviewService for LiveclipService {
    fn create_draft(&self, draft: &ReviewDraft) -> TaskResult<ReviewReceipt> {
        self.mutate(|now| map_receipt(self.store.create_review(None, &map_draft(draft)?, now)?))
    }
    fn revise(&self, update: &ReviewUpdate) -> TaskResult<ReviewReceipt> {
        self.mutate(|now| map_receipt(self.store.revise_review(None, &map_update(update)?, now)?))
    }
    fn approved_plan(&self, review_id: &str, revision: u64) -> TaskResult<ApprovedPlan> {
        let plan = self.store.approved_plan(review_id, revision)?;
        map_approved_plan(plan)
    }
}

impl LiveclipService {
    pub fn approved_transcript_ids(
        &self,
        review_id: &str,
        revision: u64,
    ) -> TaskResult<Option<ApprovedTranscriptIds>> {
        self.store.approved_transcript_ids(review_id, revision)
    }

    pub fn import_srt_with_offset(
        &self,
        command: &RevisionRequest,
        media_id: &str,
        srt: &str,
        offset_ms: i64,
    ) -> TaskResult<TranscriptView> {
        let segments = serde_json::to_value(parse_srt(srt)?)?;
        self.mutate(|now| {
            self.store.import_srt_track_with_offset(
                command,
                media_id,
                &segments,
                Some(offset_ms),
                now,
            )
        })
    }
}

pub(crate) fn map_approved_plan(plan: StoredApprovedPlan) -> TaskResult<ApprovedPlan> {
    Ok(ApprovedPlan {
        review_id: plan.review_id,
        review_revision: plan.review_revision,
        transcript_id: plan.transcript_id,
        rule_version_id: plan.rule_version_id,
        plan_sha256: plan.plan_sha256,
        plan: serde_json::from_value(plan.plan)?,
    })
}

fn map_draft(draft: &ReviewDraft) -> TaskResult<StoredReviewDraft> {
    Ok(StoredReviewDraft {
        task_id: draft.task_id.clone(),
        project_id: draft.project_id.clone(),
        media_id: draft.media_id.clone(),
        transcript_id: draft.transcript_id.clone(),
        rule_version_id: draft.rule_version_id.clone(),
        plan: serde_json::to_value(&draft.plan)?,
        operator_id: draft.operator_id.clone(),
        evidence_segment_ids: draft.evidence_segment_ids.clone(),
    })
}

fn map_update(update: &ReviewUpdate) -> TaskResult<StoredReviewUpdate> {
    let change = match &update.change {
        ReviewChange::Edit { plan } => StoredReviewChange::Edit(serde_json::to_value(plan)?),
        ReviewChange::Approve => StoredReviewChange::Approve,
        ReviewChange::Reject => StoredReviewChange::Reject,
        ReviewChange::Undo { revision } => StoredReviewChange::Undo(*revision),
    };
    Ok(StoredReviewUpdate {
        task_id: update.task_id.clone(),
        review_id: update.review_id.clone(),
        expected_revision: update.expected_revision,
        operator_id: update.operator_id.clone(),
        change,
        evidence_segment_ids: update.evidence_segment_ids.clone(),
        reason: update.reason.clone(),
    })
}

fn map_receipt(receipt: StoredReviewReceipt) -> TaskResult<ReviewReceipt> {
    Ok(ReviewReceipt {
        review_id: receipt.review_id,
        revision: receipt.revision,
        plan_version: receipt.plan_version,
        state: serde_json::from_value(Value::String(receipt.state))?,
    })
}

fn parse_srt(srt: &str) -> TaskResult<Vec<TranscriptSegment>> {
    if srt.len() > 16 * 1024 * 1024 {
        return Err(fault(
            ErrorCode::InvalidInput,
            "SRT exceeds the import limit",
        ));
    }
    let mut lines = srt.trim_start_matches('\u{feff}').lines().peekable();
    let mut segments = Vec::new();
    let mut identifiers = std::collections::BTreeSet::new();
    while let Some(sequence) = lines.next() {
        if sequence.trim().is_empty() {
            continue;
        }
        let number = sequence
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|number| *number > 0 && identifiers.insert(*number))
            .ok_or_else(|| bad_srt("invalid or duplicate SRT number"))?;
        let (start, end) = lines
            .next()
            .and_then(|line| line.split_once("-->"))
            .ok_or_else(|| bad_srt("missing SRT time range"))?;
        let start_ms = srt_time(start.trim())?;
        let end_ms = srt_time(end.split_whitespace().next().unwrap_or_default())?;
        let mut text = Vec::new();
        while lines.peek().is_some_and(|line| !line.trim().is_empty()) {
            if let Some(line) = lines.next() {
                text.push(line);
            }
        }
        if start_ms >= end_ms || text.is_empty() {
            return Err(bad_srt("empty SRT cue or invalid interval"));
        }
        segments.push(TranscriptSegment {
            segment_id: format!("srt:{number}"),
            time: TimeSpan { start_ms, end_ms },
            text: text.join("\n"),
            raw_segment_ids: Vec::new(),
        });
    }
    if segments.is_empty() {
        return Err(bad_srt("SRT contains no cues"));
    }
    Ok(segments)
}

fn srt_time(value: &str) -> TaskResult<u64> {
    let (clock, milliseconds) = value
        .split_once(',')
        .ok_or_else(|| bad_srt("invalid SRT timestamp"))?;
    let parts = clock.split(':').collect::<Vec<_>>();
    if parts.len() != 3
        || parts[0].len() < 2
        || parts[1].len() != 2
        || parts[2].len() != 2
        || milliseconds.len() != 3
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b':' | b','))
    {
        return Err(bad_srt("invalid SRT timestamp"));
    }
    let parse = |part: &str| {
        part.parse::<u64>()
            .map_err(|_| bad_srt("invalid SRT timestamp"))
    };
    let (hours, minutes, seconds, millis) = (
        parse(parts[0])?,
        parse(parts[1])?,
        parse(parts[2])?,
        parse(milliseconds)?,
    );
    if minutes >= 60 || seconds >= 60 {
        return Err(bad_srt("invalid SRT timestamp"));
    }
    hours
        .checked_mul(3_600_000)
        .and_then(|hours| hours.checked_add(minutes * 60_000 + seconds * 1000 + millis))
        .filter(|time| *time <= MAX_SAFE_SEQUENCE)
        .ok_or_else(|| bad_srt("SRT timestamp out of range"))
}

fn bad_srt(message: &str) -> TaskError {
    fault(ErrorCode::InvalidInput, message)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveclipSettings {
    pub schema_version: i64,
    pub storage_directory: std::path::PathBuf,
    pub export_directory_publisher: bool,
    pub external_media_resolver: bool,
}
