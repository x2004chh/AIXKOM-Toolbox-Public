use super::*;
use crate::{
    liveclip_desktop::{self, PreviewSession},
    liveclip_host::{HostDirectory, LiveclipInstance, speech::SpeechCapability},
};
use std::path::Path;

pub(crate) fn features(host: &LiveclipInstance) -> Value {
    let mut result = json!({});
    for key in [
        "room_management",
        "project_management",
        "project_work",
        "subtitle_import",
        "subtitle_edit",
        "task_control",
        "rules_read",
        "rule_management",
        "review",
        "review_details",
        "tasks",
        "export_read",
        "local_import_progress",
        "external_media_resolver",
        "diagnostics",
    ] {
        result[key] = json!({"state": "available"});
    }
    for key in [
        "source",
        "capture",
        "recording_dispatch",
        "local_import",
        "choose_local_media",
        "choose_rebind_file",
        "preview_media",
        "rules",
        "export",
        "choose_export_directory",
        "legacy_import",
        "choose_legacy_root",
        "subscribe_wake",
    ] {
        result[key] = unavailable("capability_unavailable");
    }
    let [source] = host.source_capabilities();
    result["source"] = json!({"state": source.state, "code": source.code});
    result["capture"] = if host.recording().is_ok() {
        json!({"state": "available"})
    } else {
        unavailable("capture_resources_unavailable")
    };
    result["open_export_directory"] = if host.export().is_ok() {
        json!({"state": "available"})
    } else {
        unavailable("capability_unavailable")
    };
    result["speech"] = unavailable(match host.speech().capability() {
        SpeechCapability::Deferred => "speech_resources_deferred",
        SpeechCapability::ArtifactsVerified => "capability_unavailable",
        SpeechCapability::Unavailable(issue) => issue.reason.code(),
    });
    result["gap_projection"] = json!({
        "state": "limited",
        "code": "capture_projection_required",
        "message": "有录制断档时，仅接受可验证的素材局部区间。",
    });
    result
}

pub(crate) fn capability(host: &LiveclipInstance) -> Value {
    project_capability(host, features(host))
}

fn project_capability(host: &LiveclipInstance, features: Value) -> Value {
    if host.service().snapshot().is_err() {
        return unavailable("liveclip_read_unavailable");
    }
    json!({
        "state": "available",
        "mode": "builtin",
        "ui_contract": 1,
        "features": features,
    })
}

pub(crate) fn close_progress(host: Option<&LiveclipInstance>) -> TaskResult<Option<Value>> {
    let Some(host) = host else {
        return Ok(None);
    };
    let progress = host.scheduler().drain_progress()?;
    Ok(Some(json!({
        "accepting_work": progress.accepting_work,
        "recordings_pending": progress.service.recordings_pending,
        "workers_pending": progress.service.workers_pending,
        "occupied_slots": progress.occupied_slots,
        "listeners_pending": progress.listeners_pending,
        "critical_writes_pending": progress.critical_writes_pending,
        "unverified": progress.unverified,
        "complete": progress.complete,
    })))
}

fn unavailable(code: &str) -> Value {
    json!({"state": "unavailable", "code": code})
}

pub(crate) fn status(host: Option<&LiveclipInstance>, data_root: &Path) -> BridgeReply {
    let snapshot = host.and_then(|host| host.service().snapshot().ok());
    BridgeReply::success(json!({
        "mode": "builtin",
        "version": env!("CARGO_PKG_VERSION"),
        "workspace": data_root.join("liveclip-v2"),
        "existing_workspace": false,
        "available": snapshot.is_some(),
        "message": snapshot.is_none().then_some("直播工作台暂不可用。"),
        "videos_available": liveclip_desktop::recording_directory(data_root).is_ok(),
        "capabilities": host.map(features),
        "active_tasks": snapshot.as_ref().map(|snapshot| snapshot.summary.active),
        "active_recordings": snapshot.as_ref().map(|snapshot| snapshot.recordings.iter()
            .filter(|recording| matches!(recording.state, liveclip_service::RecordingState::Recording))
            .count()),
    }))
}

pub(crate) fn launch(activate_main_route: impl FnOnce() -> TaskResult<()>) -> BridgeReply {
    match activate_main_route() {
        Ok(()) => BridgeReply::success(Value::Null),
        Err(_) => BridgeReply::failure(
            BridgeErrorCode::Internal,
            "无法打开录制与切片工作台。",
            None,
        ),
    }
}

pub(crate) fn open_videos(data_root: &Path) -> BridgeReply {
    match liveclip_desktop::open_recording_directory(data_root) {
        Ok(()) => BridgeReply::success(Value::Null),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => BridgeReply::failure(
            BridgeErrorCode::InvalidArgs,
            crate::handlers::liveclip::VIDEOS_MISSING,
            None,
        ),
        Err(_) => BridgeReply::failure(BridgeErrorCode::Internal, "无法打开录像文件夹。", None),
    }
}

/// Instance-owned peripherals. The descriptor attaches only the ports actually installed.
pub(crate) struct DesktopPorts<'a, P, D> {
    pub selections: &'a mut selection::SelectionSession,
    pub dialog_parent: &'a P,
    pub video_dialogs: &'a D,
    pub local_import_lane_enabled: bool,
    pub speech_lane_enabled: bool,
    pub rules_lane_enabled: bool,
    pub legacy_lane_enabled: bool,
    pub confirm_offline_copy: Option<&'a dyn Fn() -> bool>,
    pub project_id: Option<&'a str>,
}

impl<P, D> DesktopPorts<'_, P, D> {
    pub(crate) fn capability(&self, host: &LiveclipInstance) -> Value {
        let mut features = features(host);
        for key in ["choose_local_media", "choose_rebind_file"] {
            features[key] = json!({"state": "available"});
        }
        if self.local_import_lane_enabled {
            features["local_import"] = json!({"state": "available"});
        }
        if let Ok(runtime) = host.export() {
            features["choose_export_directory"] = json!({"state": "available"});
            if runtime.write_ready().is_ok() {
                features["export"] = json!({"state": "available"});
            }
        }
        if self.confirm_offline_copy.is_some() {
            features["choose_legacy_root"] = json!({"state": "available"});
            if self.legacy_lane_enabled {
                features["legacy_import"] = json!({"state": "available"});
            }
        }
        if self.rules_lane_enabled {
            features["rules"] = json!({"state": "available"});
        }
        if host.export().is_ok() {
            features["preview_media"] = json!({"state": "available"});
        }
        if self.speech_lane_enabled
            && !matches!(host.speech().capability(), SpeechCapability::Unavailable(_))
        {
            features["speech"] = json!({"state": "available"});
        }
        project_capability(host, features)
    }
}
fn submit_speech(host: &LiveclipInstance, value: &Value, lane_enabled: bool) -> TaskResult<Value> {
    let frozen = freeze_speech(value)?;
    if !lane_enabled || matches!(host.speech().capability(), SpeechCapability::Unavailable(_)) {
        return Err(fault(ErrorCode::CapabilityUnavailable));
    }
    wire(host.speech().submit(&frozen)?)
}

pub(super) fn freeze_speech(value: &Value) -> TaskResult<liveclip_service::TaskSubmission> {
    use sha2::{Digest, Sha256};
    validate_submission(value)?;
    let mut frozen: liveclip_service::TaskSubmission =
        serde_json::from_value(value.clone()).map_err(|_| fault(ErrorCode::InvalidInput))?;
    if frozen.kind != liveclip_service::TaskKind::Transcribe {
        return Err(fault(ErrorCode::CapabilityUnavailable));
    }
    let input = &frozen.input;
    if !input["model_id"].is_null() && input["model_id"].as_str() != Some("whisper-cpu")
        || !input["language"].is_null() && input["language"].as_str() != Some("zh")
    {
        return Err(fault(ErrorCode::InvalidInput));
    }
    // The speech runner resolves pinned model, media and decode/window evidence from this
    // allowlisted input. The generation must repeat even across process restarts.
    let generation = if input["force"].as_bool() == Some(true) {
        let digest = Sha256::digest(frozen.request_id.as_bytes());
        let mut prefix = [0_u8; 8];
        prefix.copy_from_slice(&digest[..8]);
        Some(u64::from_be_bytes(prefix).max(1))
    } else {
        None
    };
    frozen.input = json!({
        "media_id": input["media_id"],
        "language": input["language"],
        "force_generation": generation,
    });
    Ok(frozen)
}

fn submit_rules(host: &LiveclipInstance, value: &Value, enabled: bool) -> TaskResult<Value> {
    if !enabled {
        return Err(fault(ErrorCode::CapabilityUnavailable));
    }
    let request: liveclip_service::TaskSubmission =
        serde_json::from_value(value.clone()).map_err(|_| fault(ErrorCode::InvalidInput))?;
    let input = &request.input;
    let media_id = input["media_id"]
        .as_str()
        .ok_or_else(|| fault(ErrorCode::InvalidInput))?;
    let track = host
        .service()
        .transcripts(media_id)?
        .into_iter()
        .any(|track| {
            input["transcript_id"] == track.transcript_id
                && input["transcript_revision"] == track.revision
                && track.state == "complete"
        });
    if !track {
        return Err(fault(ErrorCode::InsufficientEvidence));
    }
    wire(host.service().submit(&request)?)
}

pub(super) fn require_source_provider(host: &LiveclipInstance) -> TaskResult<()> {
    if host.source_capabilities()[0].state != "available" {
        return Err(unavailable_source());
    }
    Ok(())
}

use crate::liveclip_host::source_authorization::{ObservedRoom, SourceAuthorizationState};

fn rooms_with_authorization(host: &LiveclipInstance, include_removed: bool) -> TaskResult<Value> {
    let grants = host.source_authorization().list()?;
    let mut rooms = wire(host.service().rooms(include_removed)?)?;
    if let Some(rows) = rooms.as_array_mut() {
        for row in rows {
            let state = grants
                .iter()
                .find(|grant| row["room_id"] == grant.room_id)
                .map(|grant| grant.state)
                .unwrap_or(SourceAuthorizationState::ReauthorizationRequired);
            row["authorization_state"] = json!(state);
        }
    }
    Ok(rooms)
}

fn observe_room(host: &LiveclipInstance, room_id: &str) -> TaskResult<Value> {
    require_source_provider(host)?;
    match host.observe_room(room_id) {
        Err(error) if error.code == ErrorCode::SourceAuthorizationRequired => {
            let grants = host.source_authorization().list()?;
            let revoked = grants.iter().any(|grant| {
                grant.room_id == room_id && grant.state == SourceAuthorizationState::Revoked
            });
            wire(ObservedRoom {
                state: if revoked {
                    "revoked"
                } else {
                    "reauthorization_required"
                },
                actual_quality: None,
                confirmation_required: false,
                observation_ref: None,
            })
        }
        result => wire(result?),
    }
}

fn mutate_room(host: &LiveclipInstance, args: &[Value]) -> TaskResult<Value> {
    use liveclip_service::MonitorChange;
    let mut change: MonitorChange = arg(args, 1)?;
    let service = host.service();
    match &mut change {
        MonitorChange::Create(settings) => {
            settings.source_ref = "native-authorization-pending".into()
        }
        MonitorChange::Update { room_id, settings } => {
            let existing = service
                .rooms(false)?
                .into_iter()
                .find(|room| room.room_id == *room_id)
                .ok_or_else(|| fault(ErrorCode::NotFound))?;
            settings.source_ref = existing.settings.source_ref;
        }
        MonitorChange::SetArmed {
            room_id,
            armed: true,
        } => {
            require_source_provider(host)?;
            let grants = host.source_authorization().list()?;
            if !grants.iter().any(|grant| {
                grant.room_id == *room_id && grant.state == SourceAuthorizationState::Active
            }) {
                return Err(fault(ErrorCode::SourceAuthorizationRequired));
            }
        }
        _ => {}
    }
    wire(service.mutate_room(&arg(args, 0)?, &change)?)
}

fn capture_disk_free(host: &LiveclipInstance) -> Option<u64> {
    let directories = host.directories();
    let recordings = directories.open_directory(HostDirectory::Recordings).ok()?;
    let storage = directories.open_directory(HostDirectory::Storage).ok()?;
    let media_free = recordings.disk_space().ok()?.caller_available_bytes;
    let db_free = storage.disk_space().ok()?.caller_available_bytes;
    Some(media_free.min(db_free))
}
/// Run on the native blocking executor. Media selection copies and flushes the guarded snapshot.
pub(crate) fn desktop_call(
    host: &LiveclipInstance,
    preview: &mut PreviewSession,
    ports: &mut DesktopPorts<
        '_,
        impl tauri_plugin_aixkom_assets::DialogParent,
        impl liveclip_desktop::ChooseVideo,
    >,
    method: &str,
    args: &[Value],
) -> BridgeReply {
    if let Some(reply) =
        ports
            .selections
            .call(host, ports.dialog_parent, ports.video_dialogs, method, args)
    {
        return reply;
    }
    let result = (|| match (method, args.len()) {
        ("liveclip_submit", 1) => {
            validate_submission(&args[0])?;
            if args[0]["kind"] == "import" {
                if !ports.local_import_lane_enabled {
                    return Err(fault(ErrorCode::CapabilityUnavailable));
                }
                wire(host.submit_local_import(&arg(args, 0)?)?)
            } else if args[0]["kind"] == "rules" {
                submit_rules(host, &args[0], ports.rules_lane_enabled)
            } else {
                submit_speech(host, &args[0], ports.speech_lane_enabled)
            }
        }
        ("liveclip_choose_legacy_root", 0) => {
            let confirm = ports
                .confirm_offline_copy
                .ok_or_else(|| fault(ErrorCode::CapabilityUnavailable))?;
            ports
                .selections
                .choose_legacy_root(ports.dialog_parent, confirm)
        }
        ("liveclip_import_preview", 1) if ports.legacy_lane_enabled => {
            ports.selections.import_preview(host, &id_arg(args, 0)?)
        }
        ("liveclip_confirm_import", 3) if ports.legacy_lane_enabled => {
            ports.selections.confirm_import(host, args)
        }
        ("liveclip_create_review_draft", 2) => {
            let draft = checked_review_draft(host.service(), args)?;
            wire(host.create_rules_draft(&arg(args, 0)?, &draft)?)
        }
        ("liveclip_rules_report", 1) => wire(host.rules_report(&id_arg(args, 0)?)?),
        ("liveclip_source_capabilities", 0) => wire(host.source_capabilities()),
        ("liveclip_rooms", 1) => rooms_with_authorization(host, arg(args, 0)?),
        ("liveclip_mutate_room", 2) => mutate_room(host, args),
        ("liveclip_observe_room", 1) => observe_room(host, &id_arg(args, 0)?),
        ("liveclip_start_recording", 3) => ports.selections.start_recording(host, args),
        ("liveclip_local_import_progress", 1) => {
            wire(host.local_import_progress(&id_arg(args, 0)?)?)
        }
        ("liveclip_snapshot", 0) => wire_snapshot(host.snapshot_with_recording_associations()?),
        ("liveclip_capture_status", 1) => {
            let mut view = wire_capture(host.capture_status_with_association(&id_arg(args, 0)?)?)?;
            view["disk_free_bytes"] = json!(capture_disk_free(host));
            Ok(view)
        }
        ("liveclip_preview_media", 1) => {
            let media = host.preview_reader(ports.project_id);
            wire(preview.preview_media(&media, host.export()?.directories(), &arg(args, 0)?)?)
        }
        ("liveclip_open_export_directory", 1) => {
            liveclip_desktop::open_export_directory(
                host.export()?.directories(),
                &id_arg(args, 0)?,
            )?;
            Ok(Value::Null)
        }
        ("liveclip_transcripts", 1) => {
            let mut tracks = dispatch(host.service(), method, args)?;
            if let Some(rows) = tracks.as_array_mut() {
                for track in rows.iter_mut().filter(|row| row["source"] == "asr") {
                    if let Some(id) = track["transcript_id"].as_str()
                        && let Ok((backend, gaps)) = host.speech().window_status(id)
                    {
                        track["backend"] = json!(backend);
                        track["audio_gaps"] = json!(gaps);
                    }
                }
            }
            Ok(tracks)
        }
        ("liveclip_diagnostics", 0) => {
            let features = ports.capability(host)["features"].clone();
            Ok(json!({
                "models": [{
                    "id": "whisper-cpu",
                    "name": if host.speech().prefers_gpu() {"Whisper · 优先显卡，必要时用 CPU"} else {"Whisper · CPU"},
                    "available": features["speech"]["state"] == "available",
                    "message": "转写暂不可用",
                    "code": features["speech"]["code"],
                }],
                "media": {
                    "name": "FFmpeg",
                    "message": if host.resources().media_tools().is_ok() {"可用"} else {"不可用"},
                },
                "source": {"name": "直播来源", "message": if features["source"]["state"] == "available" {"可用"} else {"暂不可用"}, "code": features["source"]["code"]},
                "storage": {
                    "name": "直播存储",
                    "message": if host.service().snapshot().is_ok() {"可读"} else {"读取失败"},
                },
            }))
        }
        _ => dispatch(host.service(), method, args),
    })();
    match result {
        Ok(data) => BridgeReply::success(data),
        Err(error) => failure(error),
    }
}
