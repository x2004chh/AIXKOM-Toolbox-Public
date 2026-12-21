#![allow(dead_code)]

use aixkom_contracts::{BridgeErrorCode, BridgeReply};
use liveclip_service::{
    ErrorCode, LiveclipManagement, LiveclipService, ReviewChange, ReviewDraft, ReviewService,
    ReviewUpdate, RevisionRequest, TaskError, TaskResult, TaskService,
};
pub(crate) mod host;
pub(crate) mod selection;

use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

const METHODS: &[(&str, usize)] = &[
    ("liveclip_snapshot", 0),
    ("liveclip_events", 2),
    ("liveclip_task", 1),
    ("liveclip_tasks", 2),
    ("liveclip_submit", 1),
    ("liveclip_cancel_checked", 2),
    ("liveclip_retry_task", 2),
    ("liveclip_rooms", 1),
    ("liveclip_mutate_room", 2),
    ("liveclip_source_capabilities", 0),
    ("liveclip_observe_room", 1),
    ("liveclip_start_recording", 3),
    ("liveclip_capture_status", 1),
    ("liveclip_stop_recording_checked", 3),
    ("liveclip_media", 2),
    ("liveclip_projects", 0),
    ("liveclip_open_project", 1),
    ("liveclip_project_work", 1),
    ("liveclip_create_project", 3),
    ("liveclip_rebind_project_media", 2),
    ("liveclip_transcripts", 1),
    ("liveclip_import_srt", 3),
    ("liveclip_edit_transcript", 3),
    ("liveclip_rule_versions", 1),
    ("liveclip_write_rule_version", 2),
    ("liveclip_rules_report", 1),
    ("liveclip_review_state", 1),
    ("liveclip_review_details", 1),
    ("liveclip_create_review_draft", 2),
    ("liveclip_revise_review", 2),
    ("liveclip_approved_plan", 2),
    ("liveclip_submit_export", 2),
    ("liveclip_exports", 0),
    ("liveclip_export_receipt", 1),
    ("liveclip_settings", 0),
    ("liveclip_import_preview", 1),
    ("liveclip_confirm_import", 3),
    ("liveclip_import_batch", 1),
    ("liveclip_local_import_progress", 1),
    ("liveclip_choose_local_media", 0),
    ("liveclip_choose_rebind_file", 0),
    ("liveclip_choose_export_directory", 0),
    ("liveclip_choose_legacy_root", 0),
    ("liveclip_preview_media", 1),
    ("liveclip_open_export_directory", 1),
    ("liveclip_diagnostics", 0),
];

pub(crate) fn call(service: &LiveclipService, method: &str, args: &[Value]) -> BridgeReply {
    match dispatch(service, method, args) {
        Ok(data) => BridgeReply::success(data),
        Err(error) => failure(error),
    }
}

fn dispatch(service: &LiveclipService, method: &str, args: &[Value]) -> TaskResult<Value> {
    if !METHODS.contains(&(method, args.len())) {
        return Err(fault(ErrorCode::InvalidInput));
    }
    match method {
        "liveclip_snapshot" => wire_snapshot(service.snapshot_with_recording_associations()?),
        "liveclip_events" => wire(service.events(&arg(args, 0)?, arg(args, 1)?)?),
        "liveclip_task" => wire(service.task(&arg::<String>(args, 0)?)?),
        "liveclip_tasks" => wire(service.tasks(&arg(args, 0)?, optional_id(args, 1)?.as_deref())?),
        "liveclip_cancel_checked" => {
            wire(service.cancel_checked(&arg(args, 0)?, &arg::<String>(args, 1)?)?)
        }
        "liveclip_retry_task" => {
            wire(service.retry_task(&arg(args, 0)?, &arg::<String>(args, 1)?)?)
        }
        "liveclip_rooms" => wire(service.rooms(arg(args, 0)?)?),
        "liveclip_mutate_room" => {
            let change: liveclip_service::MonitorChange = arg(args, 1)?;
            match &change {
                liveclip_service::MonitorChange::Create(settings)
                | liveclip_service::MonitorChange::Update { settings, .. }
                    if !opaque_id(&settings.source_ref) =>
                {
                    return Err(fault(ErrorCode::InvalidInput));
                }
                liveclip_service::MonitorChange::SetArmed { armed: true, .. } => {
                    return Err(unavailable_source());
                }
                _ => {}
            }
            wire(service.mutate_room(&arg(args, 0)?, &change)?)
        }
        "liveclip_capture_status" => {
            wire_capture(service.capture_status_with_association(&id_arg(args, 0)?)?)
        }
        "liveclip_stop_recording_checked" => wire(service.stop_recording_checked(
            &arg(args, 0)?,
            &arg::<String>(args, 1)?,
            arg(args, 2)?,
        )?),
        "liveclip_media" => wire(service.media(arg(args, 0)?, optional_id(args, 1)?.as_deref())?),
        "liveclip_submit" => {
            validate_submission(&args[0])?;
            Err(fault(ErrorCode::CapabilityUnavailable))
        }
        "liveclip_projects" => wire(service.projects()?),
        "liveclip_open_project" => wire(service.open_project(&arg::<String>(args, 0)?)?),
        "liveclip_project_work" => wire(service.project_work(&arg::<String>(args, 0)?)?),
        "liveclip_create_project" => wire(service.create_project(
            &arg(args, 0)?,
            &arg::<String>(args, 1)?,
            &arg::<Vec<String>>(args, 2)?,
        )?),
        "liveclip_transcripts" => wire(service.transcripts(&arg::<String>(args, 0)?)?),
        "liveclip_import_srt" => wire(service.import_srt(
            &arg(args, 0)?,
            &arg::<String>(args, 1)?,
            &arg::<String>(args, 2)?,
        )?),
        "liveclip_edit_transcript" => wire(service.edit_transcript(
            &arg(args, 0)?,
            &arg::<String>(args, 1)?,
            &arg::<Vec<_>>(args, 2)?,
        )?),
        "liveclip_rule_versions" => wire(service.rule_versions(optional_id(args, 0)?.as_deref())?),
        "liveclip_write_rule_version" => {
            wire(service.write_rule_version(&arg(args, 0)?, &arg(args, 1)?)?)
        }
        "liveclip_rules_report" => wire(service.rules_report(&arg::<String>(args, 0)?)?),
        "liveclip_review_state" => wire(service.review_state(&arg::<String>(args, 0)?)?),
        "liveclip_review_details" => wire(service.review_details(&arg::<String>(args, 0)?)?),
        "liveclip_approved_plan" => {
            wire(service.approved_plan(&arg::<String>(args, 0)?, arg(args, 1)?)?)
        }
        "liveclip_exports" => wire(service.exports()?),
        "liveclip_export_receipt" => wire(service.export_receipt(&arg::<String>(args, 0)?)?),
        "liveclip_local_import_progress" => {
            wire(service.local_media_import_progress(&id_arg(args, 0)?)?)
        }
        "liveclip_import_batch" => {
            let progress = service.legacy_import_progress(&id_arg(args, 0)?)?;
            let partial = progress.batch.state == "partial";
            let mut batch = wire(progress.batch)?;
            batch["partial"] = json!(partial);
            batch["next_record"] = json!(progress.next_record);
            batch["unresolved"] = json!(progress.unresolved);
            batch["conflicts"] = json!(progress.conflicts);
            Ok(batch)
        }
        "liveclip_create_review_draft" => {
            let draft = checked_review_draft(service, args)?;
            wire(service.create_review_draft(&arg(args, 0)?, &draft)?)
        }
        "liveclip_revise_review" => {
            let command: RevisionRequest = arg(args, 0)?;
            let update: ReviewUpdate = review_arg(args)?;
            if command.expected_revision != update.expected_revision {
                return Err(fault(ErrorCode::RevisionConflict));
            }
            let details = service.review_details(&update.review_id)?;
            if details.revision == command.expected_revision {
                if details.task_id.as_deref() != Some(update.task_id.as_str())
                    || update.evidence_segment_ids != details.evidence_segment_ids
                {
                    return Err(fault(ErrorCode::InsufficientEvidence));
                }
                if matches!(&update.change, ReviewChange::Approve) {
                    check_plan(&details.plan["settings"])?;
                }
            }
            if let ReviewChange::Edit { plan } = &update.change {
                check_plan(&plan.settings)?;
            }
            wire(service.revise_review(&command, &update)?)
        }
        "liveclip_settings" => {
            let settings = service.settings();
            Ok(json!({
                "schema_version": settings.schema_version,
                "export_directory_publisher": settings.export_directory_publisher,
                "external_media_resolver": settings.external_media_resolver,
            }))
        }
        "liveclip_observe_room" => {
            id_arg(args, 0)?;
            Err(unavailable_source())
        }
        "liveclip_import_preview" | "liveclip_open_export_directory" => {
            id_arg(args, 0)?;
            Err(fault(ErrorCode::CapabilityUnavailable))
        }
        "liveclip_start_recording" => {
            id_arg(args, 0)?;
            id_arg(args, 1)?;
            let confirmation: Option<RecordingConfirmation> = arg(args, 2)?;
            if confirmation
                .is_some_and(|value| !value.confirmed || !opaque_id(&value.observation_ref))
            {
                return Err(fault(ErrorCode::InvalidInput));
            }
            Err(unavailable_source())
        }
        "liveclip_confirm_import" => {
            let _: RevisionRequest = arg(args, 0)?;
            id_arg(args, 1)?;
            let _: Vec<u32> = arg(args, 2)?;
            Err(fault(ErrorCode::CapabilityUnavailable))
        }
        "liveclip_rebind_project_media" => {
            let _: RevisionRequest = arg(args, 0)?;
            let _: liveclip_service::ProjectRebind = arg(args, 1)?;
            Err(fault(ErrorCode::CapabilityUnavailable))
        }
        "liveclip_submit_export" => {
            let _: RevisionRequest = arg(args, 0)?;
            let _: liveclip_service::ExportSubmission = arg(args, 1)?;
            Err(fault(ErrorCode::CapabilityUnavailable))
        }
        "liveclip_preview_media" => {
            let _: crate::liveclip_desktop::PreviewSelector = arg(args, 0)?;
            Err(fault(ErrorCode::CapabilityUnavailable))
        }
        "liveclip_source_capabilities" => Ok(json!([{
            "provider": "direct-hls",
            "requires_authorization": true,
            "supports_stable_broadcast_id": true,
            "state": "unavailable",
            "code": SOURCE_PROVIDER_MISSING,
        }])),
        "liveclip_diagnostics"
        | "liveclip_choose_local_media"
        | "liveclip_choose_rebind_file"
        | "liveclip_choose_export_directory"
        | "liveclip_choose_legacy_root" => Err(fault(ErrorCode::CapabilityUnavailable)),
        _ => Err(fault(ErrorCode::InvalidInput)),
    }
}

fn checked_review_draft(service: &LiveclipService, args: &[Value]) -> TaskResult<ReviewDraft> {
    let mut draft: ReviewDraft = review_arg(args)?;
    check_plan(&draft.plan.settings)?;
    let report = service
        .rules_report(&draft.task_id)?
        .ok_or_else(|| fault(ErrorCode::InsufficientEvidence))?;
    let project = service.project_work(&draft.project_id)?;
    if report.media_id != draft.media_id
        || report.transcript_revision_id != draft.transcript_id
        || report.rule_version_id != draft.rule_version_id
        || !project
            .items
            .iter()
            .any(|item| item.media_id == draft.media_id && item.linked)
        || !draft.evidence_segment_ids.iter().all(|id| {
            report
                .candidates
                .iter()
                .any(|candidate| candidate.evidence_segment_ids.contains(id))
        })
    {
        return Err(fault(ErrorCode::InsufficientEvidence));
    }
    draft.operator_id = "local".into();
    Ok(draft)
}

fn arg<T: DeserializeOwned>(args: &[Value], index: usize) -> TaskResult<T> {
    serde_json::from_value(args[index].clone()).map_err(|_| fault(ErrorCode::InvalidInput))
}

fn validate_submission(value: &Value) -> TaskResult<()> {
    let request: liveclip_service::TaskSubmission =
        serde_json::from_value(value.clone()).map_err(|_| fault(ErrorCode::InvalidInput))?;
    let valid_id = |id: &Value| id.as_str().is_some_and(opaque_id);
    let input = &request.input;
    let allowed: &[&str] = match request.kind {
        liveclip_service::TaskKind::Import
            if input["media_refs"]
                .as_array()
                .is_some_and(|refs| !refs.is_empty() && refs.iter().all(valid_id)) =>
        {
            &["media_refs"]
        }
        liveclip_service::TaskKind::Transcribe
            if valid_id(&input["media_id"])
                && input["force"].is_boolean()
                && ["model_id", "language"]
                    .iter()
                    .all(|key| input[key].is_null() || valid_id(&input[key])) =>
        {
            &["media_id", "model_id", "language", "force"]
        }
        liveclip_service::TaskKind::Rules
            if ["media_id", "transcript_id", "rule_version_id"]
                .iter()
                .all(|key| valid_id(&input[key]))
                && input["transcript_revision"].as_u64().is_some() =>
        {
            if input.get("ai_mode").is_some() {
                if !matches!(
                    input["ai_mode"].as_str(),
                    Some("review" | "supplement" | "highlight")
                ) || !input["ai_instructions"]
                    .as_str()
                    .is_some_and(|text| text.chars().count() <= 4000)
                    || !input["ai_config_id"].as_str().is_some_and(|id| {
                        id.len() == 64 && id.bytes().all(|c| c.is_ascii_hexdigit())
                    })
                    || !input["ai_remote_confirmed"].is_boolean()
                {
                    return Err(fault(ErrorCode::InvalidInput));
                }
                &[
                    "media_id",
                    "transcript_id",
                    "transcript_revision",
                    "rule_version_id",
                    "ai_mode",
                    "ai_config_id",
                    "ai_instructions",
                    "ai_remote_confirmed",
                ]
            } else {
                &[
                    "media_id",
                    "transcript_id",
                    "transcript_revision",
                    "rule_version_id",
                ]
            }
        }
        _ => return Err(fault(ErrorCode::InvalidInput)),
    };
    const REQUEST_FIELDS: &[&str] = &[
        "request_id",
        "kind",
        "input_version",
        "input",
        "max_attempts",
    ];
    if !opaque_id(&request.request_id)
        || request.input_version != 1
        || !(1..=3).contains(&request.max_attempts)
        || !value.as_object().is_some_and(|fields| {
            fields
                .keys()
                .all(|key| REQUEST_FIELDS.contains(&key.as_str()))
        })
        || !input
            .as_object()
            .is_some_and(|fields| fields.keys().all(|key| allowed.contains(&key.as_str())))
    {
        return Err(fault(ErrorCode::InvalidInput));
    }
    Ok(())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordingConfirmation {
    observation_ref: String,
    confirmed: bool,
}

fn confirmed_observation(args: &[Value]) -> TaskResult<Option<String>> {
    let value: Option<RecordingConfirmation> = arg(args, 2)?;
    match value {
        Some(value)
            if value.confirmed
                && (1..=128).contains(&value.observation_ref.len())
                && opaque_id(&value.observation_ref) =>
        {
            Ok(Some(value.observation_ref))
        }
        Some(_) => Err(fault(ErrorCode::InvalidInput)),
        None => Ok(None),
    }
}

fn id_arg(args: &[Value], index: usize) -> TaskResult<String> {
    let id: String = arg(args, index)?;
    if !opaque_id(&id) {
        return Err(fault(ErrorCode::InvalidInput));
    }
    Ok(id)
}

fn opaque_id(id: &str) -> bool {
    (1..=256).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn review_arg<T: DeserializeOwned>(args: &[Value]) -> TaskResult<T> {
    let mut request = args[1].clone();
    request
        .as_object_mut()
        .ok_or_else(|| fault(ErrorCode::InvalidInput))?
        .insert("operator_id".into(), json!("local"));
    serde_json::from_value(request).map_err(|_| fault(ErrorCode::InvalidInput))
}

fn check_plan(settings: &Value) -> TaskResult<()> {
    let fields = settings
        .as_object()
        .ok_or_else(|| fault(ErrorCode::InvalidInput))?;
    if fields.iter().all(|(key, value)| match key.as_str() {
        "aspect" => matches!(value.as_str(), Some("original" | "9:16")),
        "subtitles" => value.as_str() == Some("srt"),
        _ => false,
    }) {
        Ok(())
    } else {
        Err(fault(ErrorCode::InvalidInput))
    }
}

fn optional_id(args: &[Value], index: usize) -> TaskResult<Option<String>> {
    arg(args, index)
}

const SOURCE_PROVIDER_MISSING: &str = "liveclip_source_provider_unavailable";

fn unavailable_source() -> TaskError {
    TaskError {
        message: SOURCE_PROVIDER_MISSING.into(),
        ..fault(ErrorCode::CapabilityUnavailable)
    }
}

fn fault(code: ErrorCode) -> TaskError {
    TaskError {
        code,
        message: String::new(),
        retryable: false,
        retry_at_ms: None,
    }
}

fn failure(error: TaskError) -> BridgeReply {
    use ErrorCode::*;
    let (category, message) = match error.code {
        InvalidInput
        | RequestConflict
        | RevisionConflict
        | NotFound
        | CapabilityUnavailable
        | SourceAuthorizationRequired
        | InsufficientEvidence
        | VerificationFailed
        | PublicationConflict => (
            BridgeErrorCode::InvalidArgs,
            "参数、版本或所需能力未通过校验。",
        ),
        ShuttingDown | SourceRateLimited | StorageBusy => (BridgeErrorCode::Busy, "服务暂时繁忙。"),
        Cancelled => (BridgeErrorCode::Cancelled, "操作已取消。"),
        _ => (BridgeErrorCode::Internal, "直播服务未能完成操作。"),
    };
    let public_code =
        if error.code == CapabilityUnavailable && error.message == SOURCE_PROVIDER_MISSING {
            json!(SOURCE_PROVIDER_MISSING)
        } else if error.code == InsufficientEvidence
            && matches!(
                error.message.as_str(),
                "liveclip_recording_observation_stale" | "source_observation_stale"
            )
        {
            json!("source_observation_stale")
        } else if error.code == SourceAuthorizationRequired
            && error.message == "source_authorization_revoked"
        {
            json!("source_authorization_revoked")
        } else if error.code == InsufficientEvidence && error.message == "asr_range_unproven" {
            json!("asr_range_unproven")
        } else {
            json!(error.code)
        };
    BridgeReply::failure(
        category,
        message,
        Some(json!({
            "code": public_code,
            "retryable": error.retryable,
            "retry_at_ms": error.retry_at_ms,
        })),
    )
}

fn wire_snapshot(view: liveclip_service::SnapshotWithRecordingAssociations) -> TaskResult<Value> {
    let mut snapshot = wire(view.snapshot)?;
    if let Some(recordings) = snapshot["recordings"].as_array_mut() {
        let associations: std::collections::HashMap<_, _> = view
            .recordings
            .into_iter()
            .map(|association| (association.recording_id.clone(), association))
            .collect();
        for recording in recordings {
            let association = recording["recording_id"]
                .as_str()
                .and_then(|id| associations.get(id));
            project_association(recording, association)?;
        }
    }
    Ok(snapshot)
}

fn wire_capture(view: liveclip_service::CaptureStatusWithAssociation) -> TaskResult<Value> {
    let mut capture = wire(view.capture)?;
    project_association(&mut capture, Some(&view.association))?;
    capture["disk_free_bytes"] = Value::Null;
    Ok(capture)
}

fn project_association(
    value: &mut Value,
    association: Option<&liveclip_service::RecordingAssociation>,
) -> TaskResult<()> {
    let data = wire(association)?;
    for key in [
        "task_id",
        "task_revision",
        "actual_quality",
        "route",
        "route_dispatch_available",
        "frozen_config_version",
    ] {
        value[key] = data[key].clone();
    }
    Ok(())
}

fn wire(value: impl Serialize) -> TaskResult<Value> {
    let mut value =
        serde_json::to_value(value).map_err(|_| fault(ErrorCode::StorageUnavailable))?;
    project(&mut value);
    Ok(value)
}

fn project(value: &mut Value) {
    const MAX_SAFE: u64 = (1 << 53) - 1;
    match value {
        Value::Array(items) => items.iter_mut().for_each(project),
        Value::Object(fields) => {
            for key in [
                "checkpoint",
                "fence",
                "owner_id",
                "operator_id",
                "input",
                "input_json",
                "storage_directory",
                "staging_path",
                "path",
                "absolute_path",
                "readonly_path",
                "signed_url",
                "source_url",
                "local_path",
                "managed_path",
            ] {
                fields.remove(key);
            }
            if let Some(verification) = fields.get_mut("verification") {
                if let Value::Object(evidence) = verification {
                    evidence.retain(|key, value| match key.as_str() {
                        "full_decode" => value.is_boolean(),
                        "width"
                        | "height"
                        | "sample_rate"
                        | "audio_channels"
                        | "duration_ms"
                        | "video_duration_us"
                        | "audio_duration_us"
                        | "decoded_video_frames"
                        | "decoded_audio_frames"
                        | "cue_count" => value.is_u64(),
                        "container" => value.as_str() == Some("mp4"),
                        "video_codec" => value.as_str() == Some("h264"),
                        "audio_codec" => value.as_str() == Some("aac"),
                        "encoding" => value.as_str() == Some("utf-8"),
                        _ => false,
                    });
                } else {
                    *verification = Value::Null;
                }
            }
            if let Some(payload) = fields.get_mut("payload") {
                *payload = json!({});
            }
            if let Some(reference) = fields.get_mut("source_ref") {
                *reference = Value::String(String::new());
            }
            if let Some(Value::Object(error)) = fields.get_mut("error") {
                if error.get("code") == Some(&json!("insufficient_evidence"))
                    && error.get("message") == Some(&json!("asr_range_unproven"))
                {
                    error.insert("code".into(), json!("asr_range_unproven"));
                }
                let reason = match error.get("message").and_then(Value::as_str) {
                    Some("liveclip_ai_config") => {
                        Some("AI 设置已更改或尚未保存，请核对模型和接口后重新生成。")
                    }
                    Some("liveclip_ai_denied") => Some("远程分析需要本次任务的发送许可。"),
                    Some("liveclip_ai_connection") => {
                        Some("模型请求失败，请在 AI 设置中测试连接，检查服务、密钥及模型。")
                    }
                    Some("liveclip_ai_invalid_result") => {
                        Some("模型未返回可验证的选段结果，请检查提示词或重试。")
                    }
                    _ => None,
                };
                error.retain(|key, _| matches!(key.as_str(), "code" | "retryable" | "retry_at_ms"));
                if let Some(reason) = reason {
                    error.insert("message".into(), json!(reason));
                }
            }
            for (key, field) in fields.iter_mut() {
                if key.contains("pts")
                    && let Value::Number(number) = field
                    && (number.as_u64().is_some_and(|n| n > MAX_SAFE)
                        || number.as_i64().is_some_and(|n| n.unsigned_abs() > MAX_SAFE))
                {
                    *field = Value::String(number.to_string());
                } else {
                    project(field);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests;
