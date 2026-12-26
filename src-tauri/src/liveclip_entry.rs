//! Private assembly for the first L10b-7 integration step.
#![allow(dead_code)]

use crate::{
    liveclip_api::{
        host::{DesktopPorts, desktop_call},
        selection::SelectionSession,
    },
    liveclip_desktop::{ChooseVideo, PreviewSession},
    liveclip_host::{
        LiveclipInstance,
        drain::HostActivity,
        scheduler::ClaimedWork,
        source_authorization::{NativeSourceGrant, NativeSourceProvider, SourceAuthorizationView},
    },
};
use aixkom_contracts::{BridgeErrorCode, BridgeReply};
use liveclip_service::{
    ErrorCode, RevisionRequest, SourceRevocationReason, TaskError, TaskKind, TaskResult,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use tauri::WebviewWindow;

use live_source::{HlsLiveProbe, HlsProbeIssue, HlsSource};
use liveclip_service::{RoomIdentity, SourceQuery};
use std::sync::Arc;

struct SessionUrlProvider {
    source: Arc<HlsSource>,
}

pub(crate) fn install_session_url_provider(host: &LiveclipInstance) -> TaskResult<()> {
    host.source_authorization()
        .install_provider(Arc::new(SessionUrlProvider {
            source: host.source_probe()?,
        }))
}

const PROBE_REASONS: &[(HlsProbeIssue, &str)] = &[
    (HlsProbeIssue::Offline, "liveclip_probe_offline"),
    (HlsProbeIssue::Ended, "liveclip_probe_ended"),
    (HlsProbeIssue::EmptyMedia, "liveclip_probe_empty"),
    (HlsProbeIssue::InvalidQuery, "liveclip_probe_invalid_query"),
    (
        HlsProbeIssue::InvalidPlaylist,
        "liveclip_probe_invalid_playlist",
    ),
    (
        HlsProbeIssue::UnsupportedPlaylist,
        "liveclip_probe_unsupported_playlist",
    ),
    (
        HlsProbeIssue::BroadcastHeaderInvalid,
        "liveclip_probe_invalid_broadcast_header",
    ),
    (
        HlsProbeIssue::BroadcastIdentityConflict,
        "liveclip_probe_broadcast_conflict",
    ),
    (
        HlsProbeIssue::RedirectRejected,
        "liveclip_probe_redirect_rejected",
    ),
    (HlsProbeIssue::DnsLookupFailed, "liveclip_probe_dns_failed"),
    (
        HlsProbeIssue::AddressRejected,
        "liveclip_probe_address_rejected",
    ),
    (
        HlsProbeIssue::AuthorizationRequired,
        "liveclip_probe_authorization_required",
    ),
    (HlsProbeIssue::RateLimited, "liveclip_probe_rate_limited"),
    (HlsProbeIssue::Unavailable, "liveclip_probe_unavailable"),
];

pub(crate) fn probe_reason(message: &str) -> Option<&'static str> {
    PROBE_REASONS
        .iter()
        .find_map(|(_, reason)| (*reason == message).then_some(*reason))
}

fn probe_error(issue: HlsProbeIssue, retry_at_ms: Option<i64>) -> TaskError {
    TaskError {
        code: if issue == HlsProbeIssue::RateLimited {
            ErrorCode::SourceRateLimited
        } else {
            ErrorCode::SourceUnavailable
        },
        message: PROBE_REASONS
            .iter()
            .find(|(kind, _)| *kind == issue)
            .map_or("liveclip_probe_unavailable", |(_, reason)| *reason)
            .into(),
        retryable: retry_at_ms.is_some(),
        retry_at_ms,
    }
}

impl NativeSourceProvider for SessionUrlProvider {
    fn verify_room(
        &self,
        room: &RoomIdentity,
        pasted_url: Option<&str>,
    ) -> TaskResult<RoomIdentity> {
        let url = pasted_url
            .filter(|url| {
                url.starts_with("https://") || (cfg!(test) && url.starts_with("http://127.0.0.1:"))
            })
            .ok_or_else(|| probe_error(HlsProbeIssue::AddressRejected, None))?;
        let query = SourceQuery {
            room: room.clone(),
            source_ref: url.into(),
            preferred_quality: None,
        };
        match self.source.probe_live_hls(&query) {
            Ok(HlsLiveProbe::ProviderStable(_) | HlsLiveProbe::WithoutStableId(_)) => {
                Ok(room.clone())
            }
            Err(failure) => Err(probe_error(failure.issue, failure.error.retry_at_ms)),
        }
    }

    fn can_reacquire(&self, _: &RoomIdentity) -> bool {
        false
    }

    fn fetch_url(&self, _: &RoomIdentity) -> TaskResult<String> {
        // SourceAuthority owns the volatile SessionOnly URL and serves it by revision.
        Err(probe_error(HlsProbeIssue::AuthorizationRequired, None))
    }
}
// The pinned media registry installed by LiveclipHost is the effective MediaReferencePort.
// desktop_call routes rebind to that same instance, including the durable replay path.
pub(crate) struct DesktopSession {
    preview: PreviewSession,
    selections: SelectionSession,
    listener: HostActivity,
}

impl DesktopSession {
    pub(crate) fn new(host: &LiveclipInstance) -> TaskResult<Self> {
        let listener = host.scheduler().register_listener()?;
        match PreviewSession::bind() {
            Ok(preview) => Ok(Self {
                preview,
                selections: SelectionSession::default(),
                listener,
            }),
            Err(_) => {
                listener.complete();
                Err(TaskError {
                    code: ErrorCode::CapabilityUnavailable,
                    message: "liveclip_preview_listener_unavailable".into(),
                    retryable: false,
                    retry_at_ms: None,
                })
            }
        }
    }

    pub(crate) fn shutdown(self) {
        drop(self.preview);
        self.listener.complete();
    }

    // Run on a blocking worker, with the window and session scoped to the caller.
    pub(crate) fn call(
        &mut self,
        host: &LiveclipInstance,
        window: &WebviewWindow,
        project_id: Option<&str>,
        method: &str,
        args: &[Value],
    ) -> BridgeReply {
        if self.listener.stop_requested() {
            return BridgeReply::failure(BridgeErrorCode::Busy, "liveclip_draining", None);
        }
        let confirm = || {
            rfd::MessageDialog::new()
                .set_parent(window)
                .set_title("确认导入旧资料")
                .set_description("确认所选资料来自已停止写入的离线副本。")
                .set_buttons(rfd::MessageButtons::OkCancel)
                .show()
                == rfd::MessageDialogResult::Ok
        };
        let mut ports = DesktopPorts {
            selections: &mut self.selections,
            dialog_parent: window,
            video_dialogs: &VideoDialog(window),
            local_import_lane_enabled: host.resources().media_tools().is_ok(),
            speech_lane_enabled: true,
            rules_lane_enabled: true,
            legacy_lane_enabled: true,
            confirm_offline_copy: Some(&confirm),
            project_id,
        };
        desktop_call(host, &mut self.preview, &mut ports, method, args)
    }
}

struct VideoDialog<'a>(&'a WebviewWindow);

impl ChooseVideo for VideoDialog<'_> {
    fn pick_video(&self) -> Option<PathBuf> {
        rfd::FileDialog::new()
            .set_parent(self.0)
            .add_filter("视频", &["mp4", "mov", "mkv", "ts", "webm", "avi"])
            .pick_file()
    }
}

// Separate from the generic bridge and its argument logging. Never derive Debug/Serialize here.
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum AuthorizationInput {
    Grant {
        command: RevisionRequest,
        room_id: String,
        url: String,
    },
    Reauthorize {
        command: RevisionRequest,
        room_id: String,
        url: String,
    },
    Revoke {
        command: RevisionRequest,
        room_id: String,
    },
    List,
}

fn authorization_operation(
    host: &LiveclipInstance,
    input: AuthorizationInput,
) -> TaskResult<Vec<SourceAuthorizationView>> {
    let authority = host.source_authorization();
    if host.source_capabilities()[0].state != "available" {
        return Err(TaskError {
            code: ErrorCode::CapabilityUnavailable,
            message: "liveclip_source_provider_unavailable".into(),
            retryable: false,
            retry_at_ms: None,
        });
    }
    let _source_slot = if matches!(
        &input,
        AuthorizationInput::Grant { .. } | AuthorizationInput::Reauthorize { .. }
    ) {
        Some(
            host.scheduler()
                .try_reserve_source()
                .ok_or_else(|| TaskError {
                    code: ErrorCode::StorageBusy,
                    message: "liveclip_source_busy".into(),
                    retryable: true,
                    retry_at_ms: None,
                })?,
        )
    } else {
        None
    };
    match input {
        AuthorizationInput::List => authority.list(),
        AuthorizationInput::Grant {
            command,
            room_id,
            url,
        } => authority
            .grant(&command, &room_id, NativeSourceGrant::SessionUrl(url))
            .map(|view| vec![view]),
        AuthorizationInput::Reauthorize {
            command,
            room_id,
            url,
        } => authority
            .reauthorize(&command, &room_id, NativeSourceGrant::SessionUrl(url))
            .map(|view| vec![view]),
        AuthorizationInput::Revoke { command, room_id } => authority
            .revoke(&command, &room_id, SourceRevocationReason::Operator)
            .map(|view| vec![view]),
    }
}

pub(crate) fn authorize(host: &LiveclipInstance, input: AuthorizationInput) -> BridgeReply {
    match authorization_operation(host, input) {
        Ok(views) => BridgeReply::success(json!(views)),
        Err(error) => {
            let reason = probe_reason(&error.message).unwrap_or(match error.code {
                ErrorCode::CapabilityUnavailable => "liveclip_source_provider_unavailable",
                ErrorCode::SourceRateLimited => "liveclip_source_rate_limited",
                ErrorCode::StorageBusy => "liveclip_source_busy",
                _ => "liveclip_source_authorization_failed",
            });
            BridgeReply::failure(
                BridgeErrorCode::InvalidArgs,
                "授权操作未完成。",
                Some(json!({"code": reason})),
            )
        }
    }
}

type DispatchWorker = tauri::async_runtime::JoinHandle<TaskResult<()>>;

/// Start each reserved lane on the blocking executor. The caller can schedule
/// another round while long-running capture or export work is still active.
pub(crate) fn dispatch(host: &std::sync::Arc<LiveclipInstance>) -> TaskResult<Vec<DispatchWorker>> {
    // Import shares a lane with legacy work, whose inputs need no media tools.
    let mut enabled = vec![TaskKind::Rules, TaskKind::Import];
    if host.recording().is_ok() {
        enabled.push(TaskKind::Recording);
    }
    if host
        .export()
        .is_ok_and(|export| export.write_ready().is_ok())
    {
        enabled.push(TaskKind::Export);
    }
    if !matches!(
        host.speech().capability(),
        crate::liveclip_host::speech::SpeechCapability::Unavailable(_)
    ) {
        enabled.push(TaskKind::Transcribe);
    }
    let round = host.scheduler().dispatch_round(&enabled)?;
    let mut workers = Vec::with_capacity(round.claims.len() + 2);
    for work in round.claims {
        let host = host.clone();
        workers.push(tauri::async_runtime::spawn_blocking(move || {
            run_claim(&host, work?)
        }));
    }
    if let Some(pass) = round.export {
        let host = host.clone();
        workers.push(tauri::async_runtime::spawn_blocking(move || {
            let (_, work) = pass.run()?;
            if let Some(work) = work {
                run_claim(&host, work)?;
            }
            Ok(())
        }));
    }
    workers.push(tauri::async_runtime::spawn_blocking(move || {
        if let Some(recovery) = round.capture {
            recovery?;
        }
        round.other?;
        if let Some(expiry) = round.media_expiry {
            expiry?;
        }
        Ok(())
    }));
    Ok(workers)
}

pub(crate) fn poll_resumable(host: &LiveclipInstance) -> TaskResult<()> {
    for room_id in host.source_authorization().resumable_rooms()? {
        host.poll_authorized_room(&room_id, &uuid::Uuid::new_v4().simple().to_string())?;
    }
    Ok(())
}

fn run_claim(host: &LiveclipInstance, work: ClaimedWork) -> TaskResult<()> {
    match work.task.request.kind {
        TaskKind::Recording => host.run_authorized_capture(work).map(|_| ()),
        TaskKind::Import if work.task.request.input["media_refs"].is_array() => {
            host.run_local_import(work).map(|_| ())
        }
        TaskKind::Import => host.legacy().run(work).map(|_| ()),
        TaskKind::Rules => host.run_rules(work).map(|_| ()),
        TaskKind::Transcribe => host.speech().run(work).map(|_| ()),
        TaskKind::Export => host.export()?.run(work).map(|_| ()),
        TaskKind::Monitor => Err(worker_failed()),
    }
}

fn worker_failed() -> TaskError {
    TaskError {
        code: ErrorCode::CapabilityUnavailable,
        message: "liveclip_dispatch_worker_failed".into(),
        retryable: false,
        retry_at_ms: None,
    }
}

const AUTHORIZATION_COMMAND: &str = "liveclip_authorization";

// Only the isolated harness registers this handler in step 1.
pub(crate) fn handle_authorization<R: tauri::Runtime>(
    invoke: tauri::ipc::Invoke<R>,
    host: &std::sync::Arc<LiveclipInstance>,
) -> bool {
    if invoke.message.command() != AUTHORIZATION_COMMAND {
        return false;
    }
    if invoke.message.webview().label() != "main" {
        invoke.resolver.resolve(invalid_authorization_input());
        return true;
    }
    let body = invoke.message.payload().clone();
    let host = host.clone();
    invoke
        .resolver
        .respond_async(async move { Ok(authorization_ipc(host, body).await) });
    true
}

/// Dedicated IPC handler. The isolated caller supplies the entered instance.
/// Raw requests avoid reflecting a malformed secret value in Serde diagnostics.
pub(crate) async fn authorization_ipc(
    host: std::sync::Arc<LiveclipInstance>,
    body: tauri::ipc::InvokeBody,
) -> BridgeReply {
    let tauri::ipc::InvokeBody::Json(value) = body else {
        return invalid_authorization_input();
    };
    let Ok(input) = serde_json::from_value(value) else {
        return invalid_authorization_input();
    };
    tauri::async_runtime::spawn_blocking(move || authorize(&host, input))
        .await
        .unwrap_or_else(|_| invalid_authorization_input())
}

fn invalid_authorization_input() -> BridgeReply {
    BridgeReply::failure(
        BridgeErrorCode::InvalidArgs,
        "授权请求无效。",
        Some(json!({"code": "liveclip_source_invalid_command"})),
    )
}

use crate::{
    handlers::Context,
    liveclip_host::{
        HostPorts, LiveclipHost, WallClock,
        resources::{ResourceFailure, ResourceManifest},
    },
};
use liveclip_service::{EventWake, LiveclipManagement};
use std::{
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

pub(crate) struct Runtime {
    pub(crate) douyin: Arc<crate::douyin::Recorder>,
    pub(crate) quick: Arc<crate::quick_cut::Runner>,
    pub(crate) host: LiveclipHost,
    preview: Mutex<Option<PreviewSession>>,
    desktop: Mutex<Option<DesktopSession>>,
    scheduler_started: AtomicBool,
    closing: AtomicBool,
    preview_prepared: AtomicBool,
}

struct PollWake;
impl EventWake for PollWake {
    fn wake(&self) {}
}

impl Runtime {
    pub(crate) fn new(root: &Path) -> std::io::Result<Self> {
        let install = std::env::current_exe()?
            .parent()
            .ok_or_else(|| std::io::Error::other("missing executable parent"))?
            .to_path_buf();
        Ok(Self::with_manifest(
            root,
            install,
            ResourceManifest::release(),
        ))
    }

    /// Production passes the EXE directory and `ResourceManifest::release()` (empty without
    /// `release-bundle`). Tests inject an install root and manifest through the same path.
    pub(crate) fn with_manifest(root: &Path, install: PathBuf, manifest: ResourceManifest) -> Self {
        Self {
            douyin: crate::douyin::Recorder::new(root, &install),
            quick: crate::quick_cut::Runner::new(root, &install),
            host: LiveclipHost::new(root.to_owned(), install, manifest, |_, _, _| {
                Ok(HostPorts {
                    clock: Arc::new(WallClock),
                    wake: Arc::new(PollWake),
                    media_references: Arc::new(
                        crate::liveclip_host::media_registry::NoExternalMedia,
                    ),
                    #[cfg(test)]
                    ownership: Arc::new(private_test_ports()),
                    #[cfg(test)]
                    export_directories: Arc::new(private_test_ports()),
                    #[cfg(test)]
                    capture_recovery: None,
                })
            })
            .with_session_url_provider(),
            preview: Mutex::new(None),
            desktop: Mutex::new(None),
            scheduler_started: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            preview_prepared: AtomicBool::new(false),
        }
    }

    pub(crate) fn prepare_preview(&self) -> Option<String> {
        let mut preview = self.preview.lock().ok()?;
        let session = PreviewSession::bind().ok()?;
        let directive = session.media_src();
        *preview = Some(session);
        self.preview_prepared.store(true, Ordering::Release);
        Some(directive)
    }

    pub(crate) fn needs_confirmation(&self) -> bool {
        if (self.douyin.active() || self.quick.active()) && !self.closing.load(Ordering::Acquire) {
            return true;
        }
        self.host.entered().ok().flatten().is_some_and(|instance| {
            instance.scheduler().drain_progress().is_ok_and(|p| {
                p.accepting_work
                    && (p.service.recordings_pending > 0
                        || p.service.workers_pending > 0
                        || p.occupied_slots > 0
                        || p.critical_writes_pending > 0)
            })
        })
    }

    pub(crate) fn can_force(&self) -> bool {
        self.closing.load(Ordering::Acquire)
    }

    pub(crate) fn begin_shutdown(&self) -> TaskResult<()> {
        self.closing.store(true, Ordering::Release);
        self.quick.shutdown();
        self.douyin.shutdown();
        if let Some(host) = self.host.entered()? {
            host.scheduler().begin_drain()?;
        }
        Ok(())
    }

    pub(crate) fn shutdown_ready(&self) -> bool {
        if !self.douyin.stopped() || self.quick.active() {
            return false;
        }
        if let Ok(mut desktop) = self.desktop.try_lock()
            && let Some(session) = desktop.take()
        {
            session.shutdown();
        }
        if let Ok(mut preview) = self.preview.try_lock() {
            drop(preview.take());
        }
        self.host.entered().is_ok_and(|host| {
            host.is_none_or(|host| {
                host.scheduler()
                    .drain_progress()
                    .is_ok_and(|progress| progress.complete)
            })
        })
    }

    pub(crate) fn enter(&self, native_window: bool) -> TaskResult<Arc<LiveclipInstance>> {
        if self.closing.load(Ordering::Acquire) {
            return Err(worker_failed());
        }
        let host = self.host.enter()?;
        if self.closing.load(Ordering::Acquire) {
            host.scheduler().begin_drain()?;
            return Err(worker_failed());
        }
        if native_window && !self.scheduler_started.swap(true, Ordering::AcqRel) {
            let instance = host.clone();
            std::thread::spawn(move || {
                while instance
                    .scheduler()
                    .drain_progress()
                    .is_ok_and(|progress| progress.accepting_work)
                {
                    let _ = poll_resumable(&instance);
                    let _ = dispatch(&instance);
                    std::thread::sleep(Duration::from_millis(500));
                }
            });
        }
        Ok(host)
    }
}

#[tauri::command]
pub(crate) async fn liveclip_douyin(
    window: WebviewWindow,
    request: Value,
) -> Result<Value, String> {
    use tauri::Manager;
    if window.label() != "main" {
        return Err("请从工具箱主窗口打开录制功能".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let state = window.state::<crate::ShellState>();
        let runtime = runtime(&state).ok_or("未加载录制模块")?;
        if request["action"] == "task_center" {
            let monitor = crate::douyin::background::status(&state.info.data_root);
            let publisher = window
                .state::<crate::douyin_publish::Publisher>()
                .overview();
            return Ok(
                json!({"monitor":monitor,"quick":runtime.quick.overview(),"publish":publisher,
              "inference":crate::inference_queue::overview()}),
            );
        }
        let host = runtime.enter(true).map_err(|_| "录制工作区暂不可用")?;
        if crate::douyin::background::enabled() {
            return runtime.douyin.remote(request);
        }
        runtime.douyin.command(host, request)
    })
    .await
    .map_err(|_| "录制操作意外中断")?
}

pub(crate) fn runtime(state: &crate::ShellState) -> Option<&Runtime> {
    state.registry.modules.get("liveclip")
}

pub(crate) fn entered(context: &Context<'_>) -> Option<Arc<LiveclipInstance>> {
    runtime(context.state)?.host.entered().ok().flatten()
}

pub(crate) fn enter(context: &Context<'_>) -> TaskResult<Arc<LiveclipInstance>> {
    runtime(context.state)
        .ok_or_else(worker_failed)?
        .enter(context.window.is_some())
}

/// L11e: the pinned resources a gated LiveClip lane needs. `capability()` and `call()` both
/// decide through [`lane_gate`], so a feature shown available is never refused here and a
/// refused call carries the same code the feature shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lane {
    /// FFmpeg and FFprobe, verified and held when the instance was assembled.
    Media,
    /// Media plus the lazily verified speech worker and model.
    Speech,
}

/// The single resource verdict. No I/O: FFmpeg/FFprobe were checked at assembly, and the
/// speech artifacts report their lazy state exactly as `prepare_speech` left it (not yet
/// checked counts as usable, as in `submit_speech`; the run verifies before any inference).
/// Without `release-bundle` every pin is absent and this returns
/// `liveclip_resource_pin_unavailable`, the L10b degradation.
pub(crate) fn lane_gate(host: &LiveclipInstance, lane: Lane) -> Result<(), &'static str> {
    host.resources()
        .media_tools()
        .map_err(ResourceFailure::code)?;
    if lane == Lane::Speech
        && let crate::liveclip_host::speech::SpeechCapability::Unavailable(issue) =
            host.speech().capability()
    {
        return Err(issue.reason.code());
    }
    Ok(())
}

/// Features whose availability depends on [`lane_gate`].
const GATED_FEATURES: [(&str, Lane); 7] = [
    ("capture", Lane::Media),
    ("recording_dispatch", Lane::Media),
    ("local_import", Lane::Media),
    ("choose_local_media", Lane::Media),
    ("export", Lane::Media),
    ("choose_export_directory", Lane::Media),
    ("speech", Lane::Speech),
];

/// Calls refused by [`lane_gate`]; the same set the L10b interception covered.
fn method_lane(method: &str, args: &[Value]) -> Option<Lane> {
    match method {
        "liveclip_start_recording"
        | "liveclip_choose_local_media"
        | "liveclip_choose_export_directory"
        | "liveclip_submit_export" => Some(Lane::Media),
        "liveclip_submit" => match args.first().and_then(|input| input["kind"].as_str()) {
            Some("import") => Some(Lane::Media),
            Some("transcribe") => Some(Lane::Speech),
            _ => None,
        },
        _ => None,
    }
}

/// A gated feature once its resources are present: the remaining runtime conditions, as
/// `DesktopPorts::capability` and the scheduler lanes in `dispatch` decide them.
fn gated_feature(host: &LiveclipInstance, key: &str) -> Value {
    let available = json!({"state": "available"});
    let unavailable = |code: &str| json!({"state": "unavailable", "code": code});
    match key {
        "capture" | "recording_dispatch" if host.recording().is_err() => {
            unavailable("capture_resources_unavailable")
        }
        "export"
            if !host
                .export()
                .is_ok_and(|export| export.write_ready().is_ok()) =>
        {
            unavailable("capability_unavailable")
        }
        "choose_export_directory" if host.export().is_err() => {
            unavailable("capability_unavailable")
        }
        _ => available,
    }
}

pub(crate) fn capability(host: &LiveclipInstance, state: &crate::ShellState) -> Value {
    let mut value = crate::liveclip_api::host::capability(host);
    let features = &mut value["features"];
    if host.export().is_ok()
        && runtime(state).is_some_and(|r| r.preview_prepared.load(Ordering::Acquire))
    {
        features["preview_media"] = json!({"state":"available"});
    }
    features["authorization"] = json!({"state": host.source_capabilities()[0].state, "code": host.source_capabilities()[0].code});
    features["douyin_recorder"] = json!({"state":"available"});
    features["quick_cut"] = json!({"state":"available"});
    features["task_history"] = json!({"state":"available"});
    features["automatic_monitoring"] =
        json!({"state":"unavailable","code":"liveclip_session_only"});
    for key in [
        "choose_rebind_file",
        "choose_legacy_root",
        "legacy_import",
        "rules",
        "rename_project",
        "rename_media",
        "product_marks",
    ] {
        features[key] = json!({"state": "available"});
    }
    for (key, lane) in GATED_FEATURES {
        features[key] = match lane_gate(host, lane) {
            Ok(()) => gated_feature(host, key),
            Err(code) => json!({"state": "unavailable", "code": code}),
        };
    }
    value
}

pub(crate) fn call(context: &Context<'_>, method: &str, args: &[Value]) -> BridgeReply {
    let Some(runtime) = runtime(context.state) else {
        return crate::handlers::liveclip::unavailable("liveclip_entry_unavailable");
    };
    let Ok(host) = enter(context) else {
        return crate::handlers::liveclip::unavailable("liveclip_entry_unavailable");
    };
    if let Some(lane) = method_lane(method, args)
        && let Err(code) = lane_gate(&host, lane)
    {
        return crate::handlers::liveclip::unavailable(code);
    }
    if method == "liveclip_observe_room" && host.recording().is_err() {
        return observe_without_capture(&host, args[0].as_str().unwrap_or_default());
    }
    if matches!(
        method,
        "liveclip_rename_project"
            | "liveclip_rename_media"
            | "liveclip_add_product_mark"
            | "liveclip_delete_product_mark"
    ) {
        return metadata(&host, method, args);
    }
    let Some(window) = context.window else {
        return crate::liveclip_api::call(host.service(), method, args);
    };
    let Ok(mut desktop) = runtime.desktop.lock() else {
        return crate::handlers::liveclip::unavailable("liveclip_entry_unavailable");
    };
    if desktop.is_none() {
        let preview = runtime
            .preview
            .lock()
            .ok()
            .and_then(|mut preview| preview.take());
        let Some(preview) = preview else {
            return crate::handlers::liveclip::unavailable("liveclip_preview_listener_unavailable");
        };
        let Ok(listener) = host.scheduler().register_listener() else {
            return crate::handlers::liveclip::unavailable("liveclip_draining");
        };
        *desktop = Some(DesktopSession {
            preview,
            listener,
            selections: SelectionSession::default(),
        });
    }
    desktop
        .as_mut()
        .unwrap()
        .call(&host, window, None, method, args)
}

fn observe_without_capture(host: &LiveclipInstance, room_id: &str) -> BridgeReply {
    use crate::liveclip_host::recording::SourceAuthorization;
    let result = (|| {
        let _slot = host
            .scheduler()
            .try_reserve_source()
            .ok_or_else(worker_failed)?;
        let room = host
            .service()
            .rooms(false)?
            .into_iter()
            .find(|room| room.room_id == room_id)
            .ok_or_else(|| probe_error(HlsProbeIssue::InvalidQuery, None))?;
        let identity = RoomIdentity {
            provider: room.settings.provider,
            room_key: room.settings.room_key,
        };
        let authority = host.source_authorization();
        let key = &room.settings.source_ref;
        let source_ref = authority.authorized_url(&identity, key)?;
        let probe = host.source_probe()?.probe_live_hls(&SourceQuery {
            room: identity.clone(),
            source_ref,
            preferred_quality: None,
        });
        authority.validate_reference(&identity, key)?;
        // Reached only while `host.recording()` fails: report the resource code when the media
        // tools are the cause, otherwise the code the `capture` feature shows for that state.
        let code = lane_gate(host, Lane::Media)
            .err()
            .unwrap_or("capture_resources_unavailable");
        match probe {
            Ok(_) => Ok(
                json!({"state":"live","actual_quality":null,"confirmation_required":true,
                "observation_ref":null,"code":code}),
            ),
            Err(failure)
                if matches!(failure.issue, HlsProbeIssue::Offline | HlsProbeIssue::Ended) =>
            {
                Ok(json!({"state":"offline","confirmation_required":false,"observation_ref":null}))
            }
            Err(failure) => Err(probe_error(failure.issue, failure.error.retry_at_ms)),
        }
    })();
    match result {
        Ok(value) => BridgeReply::success(value),
        Err(error) if error.code == ErrorCode::SourceAuthorizationRequired => BridgeReply::success(
            json!({"state":"reauthorization_required","confirmation_required":false,"observation_ref":null}),
        ),
        Err(error) => BridgeReply::failure(
            BridgeErrorCode::Busy,
            "直播来源检查未完成。",
            Some(json!({
                "code":probe_reason(&error.message).unwrap_or("liveclip_source_unavailable"),
                "retry_at_ms":error.retry_at_ms,
            })),
        ),
    }
}

fn metadata(host: &LiveclipInstance, method: &str, args: &[Value]) -> BridgeReply {
    let Some(command) = serde_json::from_value::<RevisionRequest>(args[0].clone()).ok() else {
        return crate::handlers::liveclip::unavailable("invalid_input");
    };
    let (Some(id), Some(text)) = (args[1].as_str(), args[2].as_str()) else {
        return crate::handlers::liveclip::unavailable("invalid_input");
    };
    let service = host.service();
    let result = match method {
        "liveclip_rename_project" => service.rename_project(&command, id, text).map(|v| json!(v)),
        "liveclip_rename_media" => service.rename_media(&command, id, text).map(|v| json!(v)),
        "liveclip_add_product_mark" => {
            let Some(at) = args[3].as_u64() else {
                return crate::handlers::liveclip::unavailable("invalid_input");
            };
            service
                .add_product_mark(&command, id, text, at)
                .map(|v| json!(v))
        }
        _ => service
            .delete_product_mark(&command, id, text)
            .map(|v| json!(v)),
    };
    match result {
        Ok(value) => BridgeReply::success(value),
        Err(error) => BridgeReply::failure(
            BridgeErrorCode::InvalidArgs,
            "无法更新直播资料。",
            Some(json!({"code":error.code})),
        ),
    }
}

#[cfg(test)]
fn private_test_ports() -> tests::FixturePorts {
    tests::FixturePorts
}

pub(crate) fn route_authorization(invoke: tauri::ipc::Invoke<tauri::Wry>) -> bool {
    use tauri::Manager;
    let window = invoke.message.webview();
    if window.label() != "main" {
        invoke.resolver.resolve(invalid_authorization_input());
        return true;
    }
    let body = invoke.message.payload().clone();
    invoke.resolver.respond_async(async move {
        let instance = tauri::async_runtime::spawn_blocking(move || {
            let state = window.state::<crate::ShellState>();
            runtime(&state).ok_or_else(worker_failed)?.enter(true)
        })
        .await;
        Ok(match instance {
            Ok(Ok(host)) => authorization_ipc(host, body).await,
            _ => invalid_authorization_input(),
        })
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::liveclip_host::{
        HostPorts, LiveclipHost, WallClock, media_registry::NoExternalMedia,
        resources::ResourceManifest, source_authorization::NativeSourceProvider,
    };
    use liveclip_service::{
        CheckedExportItem, EventWake, ExportDirectoryPort, ExportPublication, FileFingerprint,
        LiveclipManagement, MonitorChange, RoomIdentity, RoomSettings, WriteScope, WriterGuard,
        WriterOwnershipPort,
    };
    use std::sync::Arc;

    pub(super) struct FixturePorts;

    impl EventWake for FixturePorts {
        fn wake(&self) {}
    }

    // The host uses the real ownership and publication adapters when recovery is None.
    impl WriterOwnershipPort for FixturePorts {
        fn acquire(&self, _: &WriteScope) -> TaskResult<Box<dyn WriterGuard>> {
            unreachable!("test should use the host writer adapter")
        }
    }

    impl ExportDirectoryPort for FixturePorts {
        fn allocate_staging(&self, _: &str, _: &str) -> TaskResult<(String, PathBuf)> {
            unreachable!("test should use the host publication adapter")
        }
        fn verify_staging(&self, _: &str, _: &[CheckedExportItem]) -> TaskResult<FileFingerprint> {
            unreachable!("test should use the host publication adapter")
        }
        fn final_fingerprint(&self, _: &ExportPublication) -> TaskResult<Option<FileFingerprint>> {
            unreachable!("test should use the host publication adapter")
        }
        fn publish_no_replace(&self, _: &ExportPublication) -> TaskResult<()> {
            unreachable!("test should use the host publication adapter")
        }
    }

    fn host(root: &std::path::Path) -> Arc<LiveclipInstance> {
        LiveclipHost::new(
            root.into(),
            root.into(),
            ResourceManifest::default(),
            |_, _, _| {
                Ok(HostPorts {
                    clock: Arc::new(WallClock),
                    wake: Arc::new(FixturePorts),
                    ownership: Arc::new(FixturePorts),
                    export_directories: Arc::new(FixturePorts),
                    media_references: Arc::new(NoExternalMedia),
                    capture_recovery: None,
                })
            },
        )
        .enter()
        .unwrap()
    }

    // Same I contract as the phase I synthetic provider, with reacquisition disabled.
    struct SessionFixture;
    const SECRET: &str = "https://fixture.invalid/live.m3u8?test=secret-9123";

    impl NativeSourceProvider for SessionFixture {
        fn verify_room(&self, room: &RoomIdentity, url: Option<&str>) -> TaskResult<RoomIdentity> {
            if url == Some(SECRET) {
                return Ok(room.clone());
            }
            Err(TaskError {
                code: ErrorCode::SourceUnavailable,
                message: SECRET.into(),
                retryable: false,
                retry_at_ms: None,
            })
        }

        fn can_reacquire(&self, _: &RoomIdentity) -> bool {
            false
        }

        fn fetch_url(&self, _: &RoomIdentity) -> TaskResult<String> {
            unreachable!("session authorization obtains its URL from the in-memory grant")
        }
    }

    fn request(host: &Arc<LiveclipInstance>, value: Value) -> Value {
        // The mock app keeps its invoke handler alive after this call returns, so the
        // handler must not own the instance; otherwise the store handles outlive the test.
        let host = Arc::downgrade(host);
        let app = tauri::test::mock_builder()
            .invoke_handler(move |invoke| {
                let host = host.upgrade().expect("instance dropped before its request");
                handle_authorization(invoke, &host)
            })
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let value: Value = tauri::test::get_ipc_response(
            &window,
            tauri::webview::InvokeRequest {
                cmd: AUTHORIZATION_COMMAND.into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: "http://tauri.localhost".parse().unwrap(),
                body: tauri::ipc::InvokeBody::Json(value),
                headers: Default::default(),
                invoke_key: tauri::test::INVOKE_KEY.into(),
            },
        )
        .unwrap()
        .deserialize()
        .unwrap();
        assert!(!value.to_string().contains("secret-9123"));
        value
    }

    #[test]
    fn isolated_authorization_ipc_keeps_source_secret_and_sessions_private() {
        let root = tempfile::tempdir().unwrap();
        let instance = host(root.path());
        let room = instance
            .service()
            .mutate_room(
                &RevisionRequest {
                    request_id: "create-fixture".into(),
                    expected_revision: 0,
                },
                &MonitorChange::Create(RoomSettings {
                    provider: "direct-hls".into(),
                    room_key: "user-confirmed".into(),
                    display_name: "fixture".into(),
                    source_ref: "not-yet-authorized".into(),
                    media_settings: json!({}),
                    route_settings: json!([]),
                }),
            )
            .unwrap();
        let grant = json!({
            "action":"grant","room_id":room.room_id,"url":SECRET,
            "command":{"request_id":"grant-fixture","expected_revision":0}
        });
        let denied = request(&instance, grant.clone());
        assert_eq!(
            denied["diagnostic"]["code"],
            "liveclip_source_provider_unavailable"
        );
        instance
            .source_authorization()
            .install_provider(Arc::new(SessionFixture))
            .unwrap();
        let mut malformed = grant.clone();
        malformed["url"] = json!([SECRET]);
        assert_eq!(
            request(&instance, malformed)["diagnostic"]["code"],
            "liveclip_source_invalid_command"
        );
        let mut rejected = grant.clone();
        rejected["url"] = json!("https://fixture.invalid/rejected");
        assert_eq!(
            request(&instance, rejected)["diagnostic"]["code"],
            "liveclip_source_authorization_failed"
        );
        assert_eq!(request(&instance, grant)["data"][0]["state"], "active");
        assert_eq!(
            request(&instance, json!({"action":"list"}))["data"][0]["revision"],
            1
        );
        let reauthorize = json!({
            "action":"reauthorize","room_id":room.room_id,"url":SECRET,
            "command":{"request_id":"renew-fixture","expected_revision":1}
        });
        assert_eq!(request(&instance, reauthorize)["data"][0]["revision"], 2);
        poll_resumable(&instance).unwrap();
        for worker in dispatch(&instance).unwrap() {
            tauri::async_runtime::block_on(worker).unwrap().unwrap();
        }
        DesktopSession::new(&instance).unwrap().shutdown();
        drop(instance);
        let instance = host(root.path());
        instance
            .source_authorization()
            .install_provider(Arc::new(SessionFixture))
            .unwrap();
        assert_eq!(
            request(&instance, json!({"action":"list"}))["data"][0]["state"],
            "reauthorization_required"
        );
        let revoke = json!({
            "action":"revoke","room_id":room.room_id,
            "command":{"request_id":"revoke-fixture","expected_revision":2}
        });
        assert_eq!(request(&instance, revoke)["data"][0]["state"], "revoked");
        // Release the store first so a handle that outlives the instance fails here
        // instead of leaking the directory through TempDir's silent drop.
        drop(instance);
        root.close().unwrap();
    }

    #[test]
    fn entered_runtime_keeps_session_save_and_normal_close_writable() {
        let root = tempfile::Builder::new()
            .prefix("直播 关窗 保存 ")
            .tempdir()
            .unwrap();
        let runtime = Runtime::new(root.path()).unwrap();
        let _ = runtime.prepare_preview();
        // Two main-window activations share the one instance and its scheduler.
        let instance = runtime.enter(true).unwrap();
        assert!(Arc::ptr_eq(&instance, &runtime.enter(true).unwrap()));
        // The real publication directories stay held for the instance lifetime.
        assert!(instance.export().is_ok());

        let session = root.path().join("session.json");
        let save = |tool: &str| {
            crate::handlers::settings::write(
                &session,
                &json!({"items":[],"output":"","session":{"schema_version":2,"tool":tool}}),
            )
        };
        // Leaving the page and returning saves the session while LiveClip stays entered.
        save("home").unwrap();
        save("liveclip").unwrap();

        // Normal close: drain the entered instance, then the final session save.
        runtime.begin_shutdown().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !runtime.shutdown_ready() {
            assert!(std::time::Instant::now() < deadline, "drain did not finish");
            std::thread::sleep(Duration::from_millis(50));
        }
        save("home").unwrap();
        let saved: Value = serde_json::from_slice(&std::fs::read(&session).unwrap()).unwrap();
        assert_eq!(saved["session"]["tool"], "home");

        // The scheduler loop releases its clone after the drain starts.
        while Arc::strong_count(&instance) > 2 {
            assert!(
                std::time::Instant::now() < deadline,
                "scheduler kept the instance"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        drop(instance);
        drop(runtime);
    }

    /// L11e: the resource gate as seen through the real `call` / `capability` entry, with the
    /// liveclip module state replaced by a runtime built on a synthetic, pinned install root.
    mod gate {
        use super::super::*;
        use crate::{
            AppInfo, ShellState,
            data_root::DataRootGuard,
            handlers::{AssetContext, Registry, TaskEvents},
            liveclip_host::resources::ArtifactPin,
            modules::{Assembly, Host},
        };
        use aixkom_contracts::ShutdownCoordinator;
        use sha2::{Digest, Sha256};
        use std::fs;
        use tempfile::TempDir;

        const FFMPEG: &str = "runtime/liveclip/bin/ffmpeg.exe";
        const FFPROBE: &str = "runtime/liveclip/bin/ffprobe.exe";
        const MODEL: &str = "runtime/liveclip/models/whisper/ggml-model.bin";
        const ARTIFACTS: [(&str, &[u8]); 4] = [
            (FFMPEG, b"mpeg"),
            (FFPROBE, b"probe"),
            ("runtime/liveclip/bin/liveclip-asr-worker.exe", b"worker"),
            (MODEL, b"model"),
        ];

        fn pin(bytes: &[u8]) -> ArtifactPin {
            ArtifactPin {
                bytes: bytes.len() as u64,
                sha256: Sha256::digest(bytes).into(),
            }
        }

        /// Writes the four synthetic artifacts and pins all of them.
        fn pinned_install(root: &Path) -> ResourceManifest {
            for (relative, data) in ARTIFACTS {
                let path = root.join(relative);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, data).unwrap();
            }
            let [ffmpeg, ffprobe, speech_worker, speech_model] =
                ARTIFACTS.map(|(_, data)| Some(pin(data)));
            ResourceManifest {
                ffmpeg,
                ffprobe,
                speech_worker,
                speech_model,
            }
        }

        /// The shell state is dropped before both directories it holds files in.
        struct Fixture {
            state: ShellState,
            _data: TempDir,
            _install: TempDir,
        }

        fn fixture(configure: impl FnOnce(&Path) -> ResourceManifest) -> Fixture {
            let data = tempfile::tempdir().unwrap();
            let install = tempfile::tempdir().unwrap();
            let assembly = Assembly::production().unwrap();
            let guard = DataRootGuard::new(data.path(), data.path()).unwrap();
            let root = guard.resolve(Some(&data.path().join("data"))).unwrap();
            fs::create_dir_all(&root).unwrap();
            let mut registry = Registry::new(&assembly, &root, Host::Isolated).unwrap();
            let runtime =
                Runtime::with_manifest(&root, install.path().into(), configure(install.path()));
            assert!(registry.modules.replace("liveclip", runtime));
            let methods = assembly.methods;
            Fixture {
                state: ShellState {
                    registry,
                    assets: AssetContext::new(root.join("r5-assets"), guard).unwrap(),
                    info: AppInfo::from_methods(root, &methods),
                    methods,
                    events: TaskEvents::default(),
                    shutdown: Mutex::new(ShutdownCoordinator::new(Duration::from_secs(10))),
                },
                _data: data,
                _install: install,
            }
        }

        /// Every call the gate covers, with valid arguments, and the feature that announces it.
        fn gated_calls() -> Vec<(&'static str, Vec<Value>, Lane, &'static str)> {
            let submission = |kind: &str, input: Value| {
                json!({"request_id": format!("l11e-{kind}"), "kind": kind,
                    "input_version": 1, "max_attempts": 1, "input": input})
            };
            vec![
                (
                    "liveclip_start_recording",
                    vec![json!("room-1"), json!("intent-1"), Value::Null],
                    Lane::Media,
                    "capture",
                ),
                (
                    "liveclip_choose_local_media",
                    vec![],
                    Lane::Media,
                    "choose_local_media",
                ),
                (
                    "liveclip_choose_export_directory",
                    vec![],
                    Lane::Media,
                    "choose_export_directory",
                ),
                (
                    "liveclip_submit_export",
                    vec![
                        json!({"request_id": "l11e-export", "expected_revision": 0}),
                        json!({}),
                    ],
                    Lane::Media,
                    "export",
                ),
                (
                    "liveclip_submit",
                    vec![submission("import", json!({"media_refs": ["ref-1"]}))],
                    Lane::Media,
                    "local_import",
                ),
                (
                    "liveclip_submit",
                    vec![submission(
                        "transcribe",
                        json!({"media_id": "media-1", "force": false}),
                    )],
                    Lane::Speech,
                    "speech",
                ),
            ]
        }

        /// Checks `call` against `capability` for every gated call and returns the features.
        /// A refused call carries the code its feature shows; an allowed call reaches the
        /// windowless API unchanged, exactly as if the gate did not exist.
        fn check_entry(fixture: &Fixture) -> Value {
            let context = Context {
                state: &fixture.state,
                window: None,
            };
            let host = enter(&context).unwrap();
            let features = capability(&host, &fixture.state)["features"].clone();
            for (method, args, lane, feature) in gated_calls() {
                let reply = serde_json::to_value(call(&context, method, &args)).unwrap();
                match lane_gate(&host, lane) {
                    Err(code) => {
                        assert_eq!(reply["diagnostic"]["code"], code, "{method}");
                        assert_eq!(features[feature]["state"], "unavailable", "{feature}");
                        assert_eq!(features[feature]["code"], code, "{feature}");
                    }
                    Ok(()) => {
                        let direct = crate::liveclip_api::call(host.service(), method, &args);
                        assert_eq!(reply, serde_json::to_value(direct).unwrap(), "{method}");
                        assert!(
                            !reply.to_string().contains("liveclip_resource_"),
                            "{method}: {reply}"
                        );
                    }
                }
            }
            features
        }

        fn assert_features(features: &Value, keys: &[&str], expected: &Value) {
            for key in keys {
                assert_eq!(&features[*key], expected, "{key}");
            }
        }

        const MEDIA_FEATURES: [&str; 6] = [
            "capture",
            "recording_dispatch",
            "local_import",
            "choose_local_media",
            "export",
            "choose_export_directory",
        ];

        fn unavailable(code: &str) -> Value {
            json!({"state": "unavailable", "code": code})
        }

        #[test]
        fn pinned_resources_open_recording_import_transcription_and_export() {
            let fixture = fixture(pinned_install);
            let features = check_entry(&fixture);
            assert_features(&features, &MEDIA_FEATURES, &json!({"state": "available"}));
            assert_features(&features, &["speech"], &json!({"state": "available"}));
            let context = Context {
                state: &fixture.state,
                window: None,
            };
            let host = enter(&context).unwrap();
            for (_, args, lane, _) in gated_calls() {
                assert_eq!(lane_gate(&host, lane), Ok(()), "{args:?}");
            }
        }

        #[test]
        fn without_pins_every_lane_keeps_the_l10b_degradation() {
            // Exercise the no-pin case even when the test binary embeds a release manifest.
            let fixture = fixture(|_| ResourceManifest::default());
            let features = check_entry(&fixture);
            let expected = unavailable("liveclip_resource_pin_unavailable");
            assert_features(&features, &MEDIA_FEATURES, &expected);
            assert_features(&features, &["speech"], &expected);
        }

        #[test]
        fn tampered_or_missing_media_tools_report_their_own_code() {
            let mismatch = fixture(|root| {
                let manifest = pinned_install(root);
                fs::write(root.join(FFMPEG), b"MPEG").unwrap();
                manifest
            });
            let expected = unavailable("liveclip_resource_hash_mismatch");
            let features = check_entry(&mismatch);
            assert_features(&features, &MEDIA_FEATURES, &expected);
            assert_features(&features, &["speech"], &expected);

            let missing = fixture(|root| {
                let manifest = pinned_install(root);
                fs::remove_file(root.join(FFPROBE)).unwrap();
                manifest
            });
            let expected = unavailable("liveclip_resource_missing");
            let features = check_entry(&missing);
            assert_features(&features, &MEDIA_FEATURES, &expected);
            assert_features(&features, &["speech"], &expected);
        }

        #[test]
        fn speech_follows_its_own_lazy_pins_without_closing_media_lanes() {
            let no_model = fixture(|root| ResourceManifest {
                speech_model: None,
                ..pinned_install(root)
            });
            let features = check_entry(&no_model);
            assert_features(&features, &MEDIA_FEATURES, &json!({"state": "available"}));
            assert_features(
                &features,
                &["speech"],
                &unavailable("liveclip_resource_pin_unavailable"),
            );

            // A pinned but altered model is not read by capability(); like prepare_speech it
            // stays usable until the lazy check runs, then reports the real reason.
            let altered = fixture(|root| {
                let manifest = pinned_install(root);
                fs::write(root.join(MODEL), b"MODEL").unwrap();
                manifest
            });
            let features = check_entry(&altered);
            assert_features(&features, &["speech"], &json!({"state": "available"}));
            {
                let context = Context {
                    state: &altered.state,
                    window: None,
                };
                let host = enter(&context).unwrap();
                assert_eq!(
                    host.resources().speech_checks(),
                    (0, 0),
                    "capability() must not verify the speech artifacts"
                );
                assert!(host.speech().retry_resources().is_err());
            }
            let features = check_entry(&altered);
            assert_features(&features, &MEDIA_FEATURES, &json!({"state": "available"}));
            assert_features(
                &features,
                &["speech"],
                &unavailable("liveclip_resource_hash_mismatch"),
            );
        }
    }
}
