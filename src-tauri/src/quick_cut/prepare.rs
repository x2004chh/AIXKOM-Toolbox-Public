//! One polling step on the existing native queue. No draft approval, publication
//! or model credentials belong in this stage.
use crate::liveclip_host::{LiveclipInstance, speech::SpeechCapability};
use liveclip_service::{
    ErrorCode, LiveclipManagement, RevisionRequest, RulesReport, TaskError, TaskKind, TaskService,
    TaskState, TaskSubmission, TaskView, TranscriptView,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AiOptions {
    pub(super) ai_mode: String,
    pub(super) ai_config_id: String,
    pub(super) ai_instructions: String,
    pub(super) ai_remote_confirmed: bool,
}

impl AiOptions {
    pub(super) fn validate(&self) -> Result<(), String> {
        if !matches!(self.ai_mode.as_str(), "review" | "supplement" | "highlight")
            || self.ai_config_id.len() != 64
            || !self.ai_config_id.bytes().all(|c| c.is_ascii_hexdigit())
            || self.ai_instructions.chars().count() > 4000
        {
            return Err("请检查 AI 选段模式、模型配置和提示词长度。".into());
        }
        Ok(())
    }
}

#[derive(Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Preparation {
    pub(super) speech_id: Option<String>,
    pub(super) rules_id: Option<String>,
    pub(super) completed_windows: u64,
    pub(super) total_windows: u64,
    pub(super) transcript_id: Option<String>,
    pub(super) backend: String,
    pub(super) gaps: Vec<(u64, u64)>,
    pub(super) filled: u64,
    pub(super) review_times: Vec<(u64, u64)>,
    pub(super) retries: u8,
    pub(super) rules_only: bool,
    pub(super) screening: Option<liveclip_service::ScreeningStats>,
    pub(super) picture_trims: Vec<(u64, u64)>,
    #[serde(skip)]
    pub(super) speech_state: Option<TaskState>,
}

impl Preparation {
    fn read_progress(&mut self, host: &LiveclipInstance, task: &TaskView) {
        self.speech_state = Some(task.state);
        if let Some(checkpoint) = &task.checkpoint {
            let pos = &checkpoint.position;
            self.total_windows = pos["total_windows"].as_u64().unwrap_or(0);
            let done = pos["completed_windows"]
                .as_u64()
                .unwrap_or(0)
                .min(self.total_windows);
            if done > 0
                && (done != self.completed_windows || self.backend.is_empty())
                && let Some(id) = pos["transcript_id"].as_str()
                && let Ok((backend, gaps)) = host.speech().window_status(id)
            {
                self.backend = backend;
                self.gaps = gaps;
            }
            self.completed_windows = done;
        }
    }

    pub(super) fn refresh(&mut self, host: &LiveclipInstance) {
        if let Some(task) = self
            .speech_id
            .as_ref()
            .and_then(|id| host.service().task(id).ok())
        {
            self.read_progress(host, &task);
        }
    }

    fn speech_request(&self, key: &str, media_id: &str) -> TaskSubmission {
        let suffix = if self.retries == 0 {
            String::new()
        } else {
            format!("-retry-{}", self.retries)
        };
        TaskSubmission {
            request_id: format!("quick-speech-{key}{suffix}"),
            kind: TaskKind::Transcribe,
            input_version: 1,
            input: json!({"media_id":media_id}),
            max_attempts: 1,
        }
    }

    fn submit(&mut self, host: &LiveclipInstance, key: &str, media_id: &str) -> Result<(), String> {
        if matches!(host.speech().capability(), SpeechCapability::Unavailable(_)) {
            return Err(MODEL_UNAVAILABLE.into());
        }
        let receipt = host
            .speech()
            .submit(&self.speech_request(key, media_id))
            .map_err(|e| describe(&e))?;
        self.speech_state = Some(receipt.state);
        self.speech_id = Some(receipt.task_id);
        Ok(())
    }

    pub(super) fn prefetch(
        &mut self,
        host: &LiveclipInstance,
        key: &str,
        media_id: &str,
    ) -> Result<bool, String> {
        if self.speech_id.is_some() || self.rules_id.is_some() || self.transcript_id.is_some() {
            return Ok(false);
        }
        let tracks = host
            .service()
            .transcripts(media_id)
            .map_err(|e| describe(&e))?;
        if let Some(track) = select_track(&tracks, None)? {
            self.transcript_id = if track.source == "asr" {
                host.speech()
                    .preferred_asr(media_id, &tracks)
                    .map_err(|e| describe(&e))?
            } else {
                Some(track.transcript_id.clone())
            };
            if self.transcript_id.is_some() {
                return Ok(false);
            }
        }
        self.submit(host, key, media_id)?;
        Ok(true)
    }
}

fn retryable_transcription(task: &TaskView, retries: u8) -> bool {
    task.kind == TaskKind::Transcribe
        && task.state == TaskState::Failed
        && !task.cancel_requested
        && retries < 2
        && task.error.as_ref().is_some_and(|e| {
            matches!(
                e.code,
                ErrorCode::Interrupted | ErrorCode::LeaseExpired | ErrorCode::StorageBusy
            ) || matches!(
                e.message.as_str(),
                "liveclip_speech_worker_failed"
                    | "liveclip_speech_command_failed"
                    | "liveclip_speech_command_timeout"
            )
        })
}

const NO_SPEECH: &str = "没有识别到可用语音。可在「转写与字幕」导入字幕后重试。";
const MODEL_UNAVAILABLE: &str = "转写工具或模型不可用，请在设置中检查转写资源。";
const MISMATCH: &str = "任务与本次剪辑的录像、字幕或规则不一致，请重新开始剪辑。";

fn describe(error: &TaskError) -> String {
    match error.message.as_str() {
        "liveclip_ai_denied" => "未允许发送字幕到远程模型，请使用本机模型或仅按规则剪辑。",
        "liveclip_ai_config" => "AI 模型设置已更改或不可用，请检查设置后重新开始剪辑。",
        "liveclip_ai_connection" => "无法连接 AI 模型，请检查模型服务后重试，或仅按规则剪辑。",
        "liveclip_ai_invalid_result" => "AI 返回的选段无法核实，请重试或仅按规则剪辑。",
        "asr_range_unproven" => "无法核实录像的音频时间范围，请检查原片或导入字幕。",
        "liveclip_speech_command_timeout" => "转写超时。重试时会复用已转写的部分。",
        _ => match error.code {
            ErrorCode::DiskFull | ErrorCode::DiskLow | ErrorCode::DbNoSpace => {
                "可用空间不足，请清理磁盘空间后重试。"
            }
            ErrorCode::CapabilityUnavailable => MODEL_UNAVAILABLE,
            ErrorCode::StorageBusy | ErrorCode::StorageUnavailable => {
                "暂时读不到任务进度。已保存的字幕会保留，可在批次中重试。"
            }
            ErrorCode::Interrupted | ErrorCode::LeaseExpired | ErrorCode::StaleFence => {
                "任务中断，重试时会接着已保存的字幕继续。"
            }
            ErrorCode::NotFound => "找不到任务或录像，请在录像库确认原片仍然可用。",
            ErrorCode::RequestConflict => MISMATCH,
            ErrorCode::Cancelled => "剪辑任务已取消。",
            _ => "无法完成剪辑，请在「导出与任务」查看详情。",
        },
    }
    .into()
}

fn succeeded(task: &TaskView, kind: TaskKind) -> Result<bool, String> {
    if task.kind != kind {
        return Err(MISMATCH.into());
    }
    match task.state {
        TaskState::Succeeded => Ok(true),
        TaskState::Failed => Err(task
            .error
            .as_ref()
            .map(describe)
            .unwrap_or_else(|| "任务失败，请在「导出与任务」查看详情。".into())),
        TaskState::Cancelled | TaskState::Stopping => Err("剪辑任务已取消。".into()),
        TaskState::Paused => Err("任务已暂停。重新开始剪辑可复用已转写的部分。".into()),
        TaskState::Queued | TaskState::Running | TaskState::Recovering => Ok(false),
    }
}

// A failed status read is not a failed ASR or AI job. Poll the same durable
// task for a bounded interval; never create a second task on a read error.
pub(super) fn poll_existing<T>(
    mut read: impl FnMut() -> Result<T, TaskError>,
) -> Result<T, String> {
    let start = std::time::Instant::now();
    for delay in [120, 380, 850, 1500] {
        match read() {
            Err(e)
                if matches!(
                    e.code,
                    ErrorCode::StorageBusy | ErrorCode::StorageUnavailable
                ) && start.elapsed() < std::time::Duration::from_secs(4) =>
            {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            other => return other.map_err(|e| describe(&e)),
        }
    }
    read().map_err(|e| describe(&e))
}

// A newly completed ASR job names its exact track in the terminal checkpoint.
// When starting from the library, prefer the user's corrections and SRT over raw ASR.
fn select_track<'a>(
    tracks: &'a [TranscriptView],
    requested: Option<&str>,
) -> Result<Option<&'a TranscriptView>, String> {
    let track = if let Some(id) = requested {
        Some(
            tracks
                .iter()
                .find(|t| t.transcript_id == id)
                .ok_or("原字幕版本不可用，请重新选择字幕并创建新批次")?,
        )
    } else {
        tracks
            .iter()
            .filter(|t| t.state == "complete")
            .max_by_key(|t| {
                (
                    match t.source.as_str() {
                        "manual" => 2,
                        "srt" => 1,
                        _ => 0,
                    },
                    t.revision,
                )
            })
    };
    if let Some(t) = track
        && (t.state != "complete"
            || t.segments
                .as_ref()
                .and_then(|v| v.as_array())
                .is_none_or(Vec::is_empty))
    {
        return Err(NO_SPEECH.into());
    }
    Ok(track)
}

fn rules_request(
    key: &str,
    track: &TranscriptView,
    rule_version_id: &str,
    ai: Option<&AiOptions>,
) -> TaskSubmission {
    let mut input = json!({
        "media_id": track.media_id, "transcript_id": track.transcript_id,
        "transcript_revision": track.revision, "rule_version_id": rule_version_id,
    });
    if let Some(options) = ai {
        // The native rules worker checks the pinned model and enforces remote consent again.
        input["ai_mode"] = json!(options.ai_mode);
        input["ai_config_id"] = json!(options.ai_config_id);
        input["ai_instructions"] = json!(options.ai_instructions);
        input["ai_remote_confirmed"] = json!(options.ai_remote_confirmed);
        input["local_rule_fallback"] =
            json!(options.ai_mode == "supplement" && !options.ai_remote_confirmed);
    }
    TaskSubmission {
        request_id: format!("quick-rules-{key}"),
        kind: TaskKind::Rules,
        input_version: 1,
        input,
        max_attempts: 1,
    }
}

pub(super) enum Ready {
    Rules(RulesReport),
    Subtitles(TranscriptView),
}

fn resume_paused(
    host: &LiveclipInstance,
    task: &TaskView,
    request: &TaskSubmission,
) -> Result<(), String> {
    if task.state != TaskState::Paused
        || task.cancel_requested
        || task.kind != request.kind
        || !host
            .matches_submission(&task.task_id, request)
            .map_err(|e| describe(&e))?
    {
        return Err(MISMATCH.into());
    }
    let cmd = RevisionRequest {
        request_id: format!("quick-resume-{}-{}", task.task_id, task.revision),
        expected_revision: task.revision,
    };
    if let Err(e) = host.service().retry_task(&cmd, &task.task_id) {
        // A simultaneous manual resume can win the revision check.
        if !host.service().task(&task.task_id).is_ok_and(|t| {
            matches!(
                t.state,
                TaskState::Queued
                    | TaskState::Running
                    | TaskState::Recovering
                    | TaskState::Succeeded
            )
        }) {
            return Err(describe(&e));
        }
    }
    Ok(())
}

// The rule report deliberately keeps these hits available for manual review.
// Apply its duration and exclusion decisions before turning hits into MP4s.
fn eligible_for_draft(reasons: &[String]) -> bool {
    !reasons.iter().any(|reason| {
        reason == "duration_outside_limits"
            || (reason.starts_with('{')
                && serde_json::from_str::<serde_json::Value>(reason)
                    .is_ok_and(|detail| detail.get("excluded_overlap").is_some()))
    })
}

/// Reuse the same per-item key across restarts. Explicit retries can supply a new
/// key with a fresh Preparation; the underlying speech cache still reuses windows.
pub(super) fn advance(
    host: &LiveclipInstance,
    key: &str,
    media_id: &str,
    rule_version_id: Option<&str>,
    ai: Option<&AiOptions>,
    state: &mut Preparation,
) -> Result<Option<Ready>, String> {
    let service = host.service();
    if let Some(id) = &state.rules_id {
        let rule_version_id = rule_version_id.ok_or(MISMATCH)?;
        let task = poll_existing(|| service.task(id))?;
        if task.state == TaskState::Paused {
            let tracks = poll_existing(|| service.transcripts(media_id))?;
            let track = select_track(
                &tracks,
                Some(state.transcript_id.as_deref().ok_or(MISMATCH)?),
            )?
            .ok_or(MISMATCH)?;
            resume_paused(host, &task, &rules_request(key, track, rule_version_id, ai))?;
            return Ok(None);
        }
        if !succeeded(&task, TaskKind::Rules)? {
            return Ok(None);
        }
        let mut report = poll_existing(|| host.rules_report(id))?.ok_or(MISMATCH)?;
        if report.media_id != media_id
            || report.rule_version_id != rule_version_id
            || state.transcript_id.as_ref() != Some(&report.transcript_revision_id)
        {
            return Err(MISMATCH.into());
        }
        state.rules_only = report
            .candidates
            .iter()
            .any(|c| c.reasons.iter().any(|r| r.starts_with("本机 AI 未完成")));
        report.candidates.retain(|c| {
            eligible_for_draft(&c.reasons)
                && !state
                    .gaps
                    .iter()
                    .any(|&(a, b)| c.time.start_ms < b && c.time.end_ms > a)
        });
        let tracks = poll_existing(|| service.transcripts(media_id))?;
        let track = select_track(&tracks, Some(&report.transcript_revision_id))?.ok_or(MISMATCH)?;
        let versions = poll_existing(|| service.rule_versions(None))?;
        let rules = versions
            .iter()
            .find(|v| v.rule_version_id == report.rule_version_id && v.sha256 == report.rule_sha256)
            .ok_or(MISMATCH)?;
        let raw_hits = report.candidates.len();
        let segments = track.segments.as_ref().ok_or(MISMATCH)?;
        super::bounds::fit(&mut report, segments, &rules.canonical_rules, &state.gaps)?;
        if let Some(mut stats) = report.screening.take() {
            let target = liveclip_rules::DurationPreference::speech();
            stats.target_min_ms = Some(target.target_min_ms);
            stats.target_max_ms = Some(target.target_max_ms);
            state.rules_only |= stats.ai_failed > 0;
            stats.excluded = report
                .diagnostics
                .iter()
                .filter(|d| d.reason == liveclip_service::SegmentDiagnosticReason::HardExclude)
                .map(|d| &d.segment_id)
                .collect::<std::collections::BTreeSet<_>>()
                .len();
            let times = report
                .candidates
                .iter()
                .map(|c| (c.time.start_ms, c.time.end_ms))
                .collect::<std::collections::BTreeSet<_>>();
            if ai.is_none() {
                stats.rule_hits = raw_hits;
            }
            stats.preferred = stats
                .target_min_ms
                .zip(stats.target_max_ms)
                .map(|(min, max)| {
                    times
                        .iter()
                        .filter(|&&(a, b)| (min..=max).contains(&b.saturating_sub(a)))
                        .count()
                });
            stats.ai_clips = report
                .candidates
                .iter()
                .filter(|c| c.reasons.iter().any(|r| r.starts_with("AI ")))
                .count();
            stats.ai_added = report
                .candidates
                .iter()
                .filter(|c| c.reasons.iter().any(|r| r.starts_with("AI 补选 · ")))
                .count();
            state.screening = Some(stats);
        }
        return Ok(Some(Ready::Rules(report)));
    }

    if let Some(id) = &state.speech_id {
        let task = poll_existing(|| service.task(id))?;
        state.read_progress(host, &task);
        if task.state == TaskState::Paused {
            resume_paused(host, &task, &state.speech_request(key, media_id))?;
            return Ok(None);
        }
        if retryable_transcription(&task, state.retries) {
            state.retries += 1;
            state.submit(host, key, media_id)?;
            return Ok(None);
        }
        if !succeeded(&task, TaskKind::Transcribe)? {
            if task.state == TaskState::Queued
                && matches!(host.speech().capability(), SpeechCapability::Unavailable(_))
            {
                return Err(MODEL_UNAVAILABLE.into());
            }
            return Ok(None);
        }
        let id = task
            .checkpoint
            .as_ref()
            .and_then(|c| c.position["transcript_id"].as_str())
            .ok_or(MISMATCH)?;
        state.transcript_id = Some(id.to_owned());
    }

    if let Some(options) = ai {
        options.validate()?;
    }
    let tracks = poll_existing(|| service.transcripts(media_id))?;
    let mut track = select_track(&tracks, state.transcript_id.as_deref())?;
    if state.transcript_id.is_none() && track.is_some_and(|t| t.source == "asr") {
        track = match poll_existing(|| host.speech().preferred_asr(media_id, &tracks))? {
            Some(id) => select_track(&tracks, Some(&id))?,
            None => None,
        };
    }
    if let Some(track) = track {
        state.transcript_id = Some(track.transcript_id.clone());
        if track.source == "asr" {
            let (backend, gaps) =
                poll_existing(|| host.speech().window_status(&track.transcript_id))?;
            state.backend = backend;
            state.gaps = gaps;
            (state.filled, state.review_times) =
                poll_existing(|| host.speech().review_summary(&track.transcript_id))?;
        }
        let Some(rule_version_id) = rule_version_id else {
            state.transcript_id = Some(track.transcript_id.clone());
            return Ok(Some(Ready::Subtitles(track.clone())));
        };
        let request = rules_request(key, track, rule_version_id, ai);
        let receipt = service.submit(&request).map_err(|e| describe(&e))?;
        state.transcript_id = Some(track.transcript_id.clone());
        state.rules_id = Some(receipt.task_id);
    } else {
        state.submit(host, key, media_id)?;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_brief_status_read_error_keeps_the_original_job() {
        let mut n = 0;
        let state = poll_existing(|| {
            n += 1;
            if n > 1 {
                return Ok(TaskState::Running);
            }
            Err(TaskError {
                code: ErrorCode::StorageBusy,
                message: "PRIVATE".into(),
                retryable: true,
                retry_at_ms: None,
            })
        });
        assert_eq!(state.unwrap(), TaskState::Running);
        assert_eq!(n, 2);
        assert_eq!(
            poll_existing::<()>(|| Err(TaskError {
                code: ErrorCode::RequestConflict,
                message: "PRIVATE".into(),
                retryable: false,
                retry_at_ms: None
            }))
            .unwrap_err(),
            MISMATCH
        );
    }

    fn track(id: &str, source: &str, revision: u64) -> TranscriptView {
        TranscriptView {
            transcript_id: id.into(),
            media_id: "video".into(),
            base_transcript_id: None,
            parent_transcript_id: None,
            revision,
            source: source.into(),
            state: "complete".into(),
            segments: Some(json!([{"text":"外套版型"}])),
        }
    }

    #[test]
    fn existing_corrections_win_but_a_finished_task_is_pinned_to_its_own_track() {
        let tracks = [
            track("edit2", "manual", 2),
            track("srt", "srt", 0),
            track("edit1", "manual", 1),
            track("asr", "asr", 0),
        ];
        assert_eq!(select_track(&tracks, None).unwrap(), Some(&tracks[0]));
        assert_eq!(
            select_track(&tracks, Some("asr")).unwrap(),
            Some(&tracks[3])
        );
        assert!(select_track(&tracks, Some("missing")).is_err());
        let mut pending = track("pending", "asr", 0);
        pending.state = "pending".into();
        assert!(select_track(&[pending], None).unwrap().is_none());
        let mut silent = track("silent", "asr", 0);
        silent.segments = Some(json!([]));
        assert_eq!(
            select_track(&[silent], Some("silent")).unwrap_err(),
            NO_SPEECH
        );
    }

    #[test]
    fn rules_replay_with_exact_revision_and_never_enable_remote_ai_implicitly() {
        let t = track("edited", "manual", 3);
        let plain = rules_request("one", &t, "pack-1", None);
        assert_eq!(plain, rules_request("one", &t, "pack-1", None));
        assert_eq!(
            plain.input,
            json!({"media_id":"video","transcript_id":"edited",
            "transcript_revision":3,"rule_version_id":"pack-1"})
        );
        let mut options = AiOptions {
            ai_mode: "supplement".into(),
            ai_config_id: "a".repeat(64),
            ai_instructions: "保留面料细节".into(),
            ai_remote_confirmed: false,
        };
        options.validate().unwrap();
        let ai = rules_request("two", &t, "pack-1", Some(&options));
        assert_eq!(ai.input["ai_remote_confirmed"], false);
        assert_eq!(ai.input["ai_config_id"], options.ai_config_id);
        assert_eq!(ai.input["ai_mode"], "supplement");
        assert_ne!(ai.request_id, plain.request_id);
        options.ai_mode = "invalid".into();
        assert!(options.validate().is_err());
        options.ai_mode = "review".into();
        options.ai_instructions = "长".repeat(4001);
        assert!(options.validate().is_err());
    }

    #[test]
    fn quick_drafts_leave_short_long_and_excluded_hits_for_manual_review() {
        assert!(eligible_for_draft(&[]));
        assert!(eligible_for_draft(&[
            "本机 AI 未完成本段，采用原规则".into(),
            r#"{"matched":["excluded_overlap"]}"#.into()
        ]));
        assert!(!eligible_for_draft(&[
            "面料".into(),
            "duration_outside_limits".into()
        ]));
        assert!(!eligible_for_draft(&[
            r#"{"excluded":["抽奖"],"excluded_overlap":"s2","time":{"start_ms":31,"end_ms":46}}"#
                .into()
        ]));
    }

    #[test]
    fn pending_and_failed_jobs_cannot_advance_or_leak_worker_details() {
        let mut task = TaskView {
            task_id: "speech".into(),
            kind: TaskKind::Transcribe,
            state: TaskState::Running,
            revision: 1,
            retry_at_ms: None,
            cancel_requested: false,
            checkpoint: None,
            error: None,
        };
        assert!(!succeeded(&task, TaskKind::Transcribe).unwrap());
        task.state = TaskState::Cancelled;
        assert!(succeeded(&task, TaskKind::Transcribe).is_err());
        task.state = TaskState::Failed;
        task.error = Some(TaskError {
            code: ErrorCode::InvalidInput,
            message: "PRIVATE_DETAILS".into(),
            retryable: false,
            retry_at_ms: None,
        });
        assert!(
            !succeeded(&task, TaskKind::Transcribe)
                .unwrap_err()
                .contains("PRIVATE")
        );
        assert!(!retryable_transcription(&task, 0));
        task.error.as_mut().unwrap().code = ErrorCode::Interrupted;
        assert!(retryable_transcription(&task, 0));
        assert!(!retryable_transcription(&task, 2));
        task.cancel_requested = true;
        assert!(!retryable_transcription(&task, 0));
        task.state = TaskState::Succeeded;
        assert!(succeeded(&task, TaskKind::Rules).is_err());
        assert!(succeeded(&task, TaskKind::Transcribe).unwrap());
    }
}
