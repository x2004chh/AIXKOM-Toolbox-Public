// L11e: release builds are GUI programs: no console window on launch, and closing a terminal
// does not end them. Debug builds keep the console subsystem for development output.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod console;
mod edition;
mod data_root;
mod douyin;
mod douyin_publish;
mod handlers;
mod inference_queue;
mod liveclip_ai;
mod liveclip_api;
mod liveclip_desktop;
mod liveclip_drop;
mod liveclip_entry;
mod liveclip_host;
mod liveclip_publication;
mod modules;
mod notice;
mod quick_cut;
mod self_test;
mod task_history;
mod records;

use aixkom_contracts::{
    BridgeErrorCode, BridgeReply, BridgeRequest, EventCursor, EventSnapshot, EventSource,
    MethodSpec, MigrationStatus, ShutdownCoordinator, ShutdownStatus,
};
use data_root::{DataRootGuard, known_local_app_data};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    env,
    error::Error,
    ffi::OsString,
    fs, io,
    path::PathBuf,
    process::ExitCode,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};
use tauri::{
    Emitter, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
    webview::NewWindowResponse,
};
#[cfg(feature = "test-doubles")]
use tauri_plugin_single_instance as _;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const PRODUCT_NAME: &str = "AIXKOM电商工具箱（自用版）";
const DOMAINS: &[handlers::Domain] = &[
    handlers::dedicated_reads::METHODS,
    handlers::dedicated_session::METHODS,
    handlers::upgrade_import::METHODS,
    handlers::qianchuan::METHODS,
    handlers::uid::METHODS,
    handlers::doudian::METHODS,
    handlers::desktop::METHODS,
    handlers::assets::METHODS,
    handlers::compression::METHODS,
    handlers::grade::METHODS,
    handlers::settings::METHODS,
    handlers::export::METHODS,
    handlers::watermark::METHODS,
    handlers::dedicated_roi::METHODS,
    handlers::dedicated_receipts::METHODS,
    handlers::dedicated_form::METHODS,
    handlers::dedicated_existing::METHODS,
    handlers::dedicated_workbench_batch::METHODS,
];
const SHUTDOWN_EVENT: &str = "bridge-shutdown";
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Options {
    monitor: bool,
    resume_publish: bool,
    root: Option<PathBuf>,
    self_test: bool,
    #[cfg(feature = "test-doubles")]
    background: bool,
}

impl Options {
    fn parse(args: impl IntoIterator<Item = OsString>) -> io::Result<Self> {
        let mut options = Self::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--resume-publish") if !options.resume_publish => options.resume_publish=true,
                Some("--monitor-service") if !options.monitor => options.monitor = true,
                Some("--self-test") => options.self_test = true,
                #[cfg(feature = "test-doubles")]
                Some("--r05-background") if !options.background => options.background = true,
                Some("--data-root") if options.root.is_none() => {
                    let path = args
                        .next()
                        .filter(|value| {
                            !value.is_empty() && !value.to_string_lossy().starts_with("--")
                        })
                        .ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::InvalidInput,
                                "--data-root 需要目录参数。",
                            )
                        })?;
                    options.root = Some(path.into());
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "启动参数无效或重复。",
                    ));
                }
            }
        }
        Ok(options)
    }
}

#[derive(Clone, Serialize)]
struct AppInfo {
    edition: Option<edition::Edition>,
    version: &'static str,
    data_root: PathBuf,
    migrated_method_count: usize,
    transitional_method_count: usize,
}

impl AppInfo {
    fn from_methods(data_root: PathBuf, methods: &[MethodSpec]) -> Self {
        let count = |status| {
            methods
                .iter()
                .filter(|method| method.status == status)
                .count()
        };
        Self {
            version: VERSION,
            edition: edition::running(),
            data_root,
            migrated_method_count: count(MigrationStatus::Migrated),
            transitional_method_count: count(MigrationStatus::Transitional),
        }
    }
}

struct ShellState {
    info: AppInfo,
    methods: Vec<MethodSpec>,
    registry: handlers::Registry,
    assets: handlers::AssetContext,
    events: handlers::TaskEvents,
    shutdown: Mutex<ShutdownCoordinator>,
}

#[tauri::command]
fn ping() -> &'static str {
    "pong"
}

#[tauri::command]
fn app_info(state: State<'_, ShellState>) -> AppInfo {
    state.info.clone()
}

#[tauri::command]
async fn bridge_call(request: BridgeRequest, window: WebviewWindow) -> BridgeReply {
    #[cfg(feature = "test-doubles")]
    if request.method == "r05_test_drop" {
        let [paths] = request.args.as_slice() else {
            return BridgeReply::failure(
                BridgeErrorCode::InvalidArgs,
                "Expected drag paths.",
                None,
            );
        };
        return handlers::desktop::r05_test_drop(&window, paths.clone());
    }
    let bootstrap = request.method == "bootstrap";
    let reply = handlers::grade::dispatch(window, request).await;
    if bootstrap
        && let Ok(mut wire) = serde_json::to_value(&reply)
        && wire["ok"] == true
    {
        wire["data"]["module_capabilities"]["liveclip"]["mode"] = json!("builtin");
        wire["data"]["module_capabilities"]["liveclip"]["ui_contract"] = json!(1);
        return BridgeReply::success(wire["data"].take());
    }
    reply
}

#[tauri::command]
fn bridge_snapshot(
    cursor: Option<EventCursor>,
    state: State<'_, ShellState>,
) -> Result<EventSnapshot, BridgeReply> {
    state.events.snapshot(cursor)
}

#[tauri::command]
fn shutdown_confirm(
    window: WebviewWindow,
    state: State<'_, ShellState>,
    confirmation_id: u64,
    accepted: bool,
    keep_monitor: Option<bool>,
) -> Result<ShutdownStatus, BridgeReply> {
    let now = Instant::now();
    let mut shutdown = state
        .shutdown
        .lock()
        .map_err(|_| BridgeReply::failure(BridgeErrorCode::Internal, "无法取得退出状态。", None))?;
    if !matches!(shutdown.status(now), ShutdownStatus::ConfirmRequired { confirmation_id: pending, .. } if pending == confirmation_id)
    {
        return Err(BridgeReply::failure(
            BridgeErrorCode::InvalidArgs,
            "退出确认已失效。",
            None,
        ));
    }
    shutdown.finish("liveclip-close-confirmation");
    let status = shutdown.confirm(confirmation_id, accepted, now);
    drop(shutdown);
    if accepted {
        if let Some(runtime) = liveclip_entry::runtime(&state) {
            let _ = runtime.begin_shutdown();
        }
        thread::spawn(move || {
            if douyin::background::enabled() && !keep_monitor.unwrap_or(false) {
                let state = window.state::<ShellState>();
                if !douyin::background::stop(&state.info.data_root) {
                    let _ = window.emit_to(
                        "main",
                        "publish-hold",
                        "后台停止结果未确认，请重新打开监控列表核对",
                    );
                    thread::sleep(Duration::from_secs(3));
                }
            }
            wait_for_shutdown(window)
        });
    }
    Ok(status)
}

#[tauri::command]
fn liveclip_force_exit(
    window: WebviewWindow,
    state: State<'_, ShellState>,
) -> Result<(), BridgeReply> {
    if window.label() != "main"
        || !state
            .shutdown
            .lock()
            .is_ok_and(|shutdown| shutdown.status(Instant::now()) == ShutdownStatus::Ready)
        || !liveclip_entry::runtime(&state).is_some_and(liveclip_entry::Runtime::can_force)
    {
        return Err(BridgeReply::failure(
            BridgeErrorCode::InvalidArgs,
            "当前不能强制退出。",
            None,
        ));
    }
    window.app_handle().exit(1);
    Ok(())
}

fn wait_for_shutdown(window: WebviewWindow) {
    let state = window.state::<ShellState>();
    loop {
        let Ok(shutdown) = state.shutdown.lock() else {
            return;
        };
        let status = shutdown.status(Instant::now());
        drop(shutdown);
        match status {
            ShutdownStatus::Ready => {
                if let Some(runtime) = liveclip_entry::runtime(&state)
                    && !runtime.shutdown_ready()
                {
                    let _ =
                        window.emit_to("main", SHUTDOWN_EVENT, json!({"state":"liveclip_waiting"}));
                    thread::sleep(Duration::from_millis(250));
                    continue;
                }
                let _ = window.close();
                return;
            }
            ShutdownStatus::Stopping { .. } => thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = window.emit_to("main", SHUTDOWN_EVENT, status);
                return;
            }
        }
    }
}

fn run_window(state: ShellState, profile: PathBuf) -> tauri::Result<()> {
    let grade = handlers::grade::Grade::new(&state)?;
    let exports = handlers::export::Export::load(&state.info.data_root);
    let media = state.assets.media.clone();
    let builder = handlers::configure(tauri::Builder::default());
    // The test harness never sends a single-instance activation to a desktop app.
    #[cfg(not(feature = "test-doubles"))]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.show();
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
    }));
    builder
        .manage(grade)
        .manage(exports)
        .manage(handlers::watermark::ChosenMarks::default())
        .manage(liveclip_drop::Drops::default())
        .manage(douyin_publish::Publisher::default())
        .manage(state)
        .invoke_handler({
            let fallback: fn(tauri::ipc::Invoke<tauri::Wry>) -> bool = tauri::generate_handler![
                ping,
                app_info,
                bridge_call,
                bridge_snapshot,
                shutdown_confirm,
                liveclip_force_exit,
                liveclip_ai::liveclip_ai,
                douyin_publish::douyin_publish,
                records::record_center,
                liveclip_drop::liveclip_drop_media,
                quick_cut::liveclip_quick_cut,
                task_history::liveclip_task_history,
                liveclip_entry::liveclip_douyin
            ];
            move |invoke: tauri::ipc::Invoke<tauri::Wry>| {
                if invoke.message.command() == "liveclip_authorization" {
                    return liveclip_entry::route_authorization(invoke);
                }
                fallback(invoke)
            }
        })
        .setup(move |app| {
            fs::create_dir_all(&profile)?;
            let host = app.state::<ShellState>();
            let mut media_src =
                liveclip_entry::runtime(&host).and_then(liveclip_entry::Runtime::prepare_preview);
            if let Some(origin) = app.state::<douyin_publish::Publisher>().prepare_player() {
                let policy = media_src.get_or_insert_with(|| "media-src 'self'".to_owned());
                policy.push(' ');
                policy.push_str(&origin);
            }
            let window =
                WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                    .title(PRODUCT_NAME)
                    .inner_size(1280.0, 820.0)
                    .data_directory(profile)
                    .on_navigation(|url| {
                        url.scheme() == "http"
                            && url.host_str() == Some("tauri.localhost")
                            && url.port().is_none()
                    })
                    .on_new_window(|_, _| NewWindowResponse::Deny);
            let window = if media_src.is_none() {
                handlers::configure_window(window, media)
            } else {
                window.on_web_resource_request(move |request, response| {
                    if let Some(media_response) = media.respond(&request) {
                        *response = media_response;
                        return;
                    }
                    if !matches!(request.uri().path(), "/" | "/index.html") {
                        return;
                    }
                    if let Some(directive) = &media_src
                        && let Some(csp) = response.headers_mut().get_mut("content-security-policy")
                        && let Ok(text) = csp.to_str()
                    {
                        let rendered = text
                            .split(';')
                            .filter(|part| !part.trim_start().starts_with("media-src "))
                            .chain(std::iter::once(directive.as_str()))
                            .collect::<Vec<_>>()
                            .join("; ");
                        if let Ok(value) = rendered.parse() {
                            *csp = value;
                        }
                    }
                })
            };
            #[cfg(feature = "test-doubles")]
            let window = window
                .visible(false)
                .focused(false)
                .focusable(false)
                .position(-32000.0, -32000.0);
            window.build()?;
            douyin_publish::stock::start(&host.info.data_root,Some(&app.state::<douyin_publish::Publisher>()));
            if liveclip_entry::runtime(&host).is_some_and(|runtime| runtime.douyin.initialized()) {
                let handle = app.handle().clone();
                thread::spawn(move || {
                    let state = handle.state::<ShellState>();
                    if let Some(runtime) = liveclip_entry::runtime(&state)
                        && let Ok(instance) = runtime.enter(true)
                    {
                        if douyin::background::enabled() {
                            let _ = runtime.douyin.remote(json!({"action":"list"}));
                        } else {
                            runtime.douyin.launch(instance);
                        }
                    }
                });
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.state::<douyin_publish::Publisher>().syncing_shops() {
                    api.prevent_close();
                    let _ = window.emit_to("main", "publish-hold", "商品库正在同步，请等切回原店后再关闭。");
                    return;
                }
                if window.state::<douyin_publish::Publisher>().waiting_to_publish() {
                    api.prevent_close();
                    let _=window.emit_to("main","publish-hold","正在保存自动提交任务，请稍后再关闭。");
                    return;
                }
                if window.state::<douyin_publish::Publisher>().submitting() {
                    api.prevent_close();
                    let _ = window.emit_to(
                        "main",
                        "publish-hold",
                        "发布正在交接，请等待本条核对完成。",
                    );
                    return;
                }
                let state = window.state::<ShellState>();
                let Ok(mut shutdown) = state.shutdown.lock() else {
                    api.prevent_close();
                    return;
                };
                if liveclip_entry::runtime(&state)
                    .is_some_and(liveclip_entry::Runtime::needs_confirmation)
                {
                    let _ = shutdown.register("liveclip-close-confirmation".into());
                }
                let status = shutdown.request_close(Instant::now());
                drop(shutdown);
                if status == ShutdownStatus::Ready {
                    if let Some(runtime) = liveclip_entry::runtime(&state) {
                        let _ = runtime.begin_shutdown();
                        if !runtime.shutdown_ready() {
                            api.prevent_close();
                            if let Some(webview) = window.get_webview_window("main") {
                                thread::spawn(move || wait_for_shutdown(webview));
                            }
                            return;
                        }
                    }
                    window.state::<handlers::grade::Grade>().close();
                } else {
                    api.prevent_close();
                    let _ = window.emit_to("main", SHUTDOWN_EVENT, status);
                }
            }
        })
        .run(tauri::generate_context!())
}

// Keep the existing handler regression-test entry point without printing JSON.
#[cfg(test)]
fn self_test(state: &ShellState, production_dir_blocked: bool) -> Result<bool, serde_json::Error> {
    Ok(self_test::contract_ok(state)? && production_dir_blocked)
}

fn run(args: Vec<OsString>) -> Result<bool, Box<dyn Error>> {
    let options = Options::parse(args)?;
    if options.self_test {
        return aixkom_self_test::run(cfg!(feature = "test-doubles"), self_test::run);
    }
    let known_local = known_local_app_data()?;
    let local = env::var_os("LOCALAPPDATA").map_or_else(|| known_local.clone(), PathBuf::from);
    let guard = DataRootGuard::new(&local, &known_local)?;
    let root_override = options
        .root
        .clone()
        .or_else(|| env::var_os("AIXKOM_RUST_DATA_ROOT").map(PathBuf::from));
    let root = guard.resolve(root_override.as_deref())?;
    if options.resume_publish && (cfg!(feature="test-doubles") || !douyin_publish::resume_pending(&root)){return Ok(true)}
    if options.monitor {
        if !douyin::background::enabled() {
            return Err("测试版本禁止启动实际监控".into());
        }
        douyin::background::run(&root)?;
        return Ok(true);
    }
    aixkom_upgrade_import::cleanup_staging(&root)?;
    let profile = guard.resolve(Some(&root.join("rust-dev-webview")))?;
    #[cfg(feature = "test-doubles")]
    if !options.self_test {
        let temporary = guard.resolve(Some(&env::temp_dir()))?;
        if !options.background
            || root_override.is_none()
            || root == temporary
            || !root.starts_with(temporary)
        {
            return Err(io::Error::other(
                "test-doubles requires --r05-background and an explicit temporary data root",
            )
            .into());
        }
        fs::create_dir_all(&root)?;
        let records = root.join("desktop-test-doubles");
        if guard.resolve(Some(&records))? != records {
            return Err(
                io::Error::other("test-doubles records must stay within the data root").into(),
            );
        }
        tauri_plugin_aixkom_assets::test_doubles::initialize(&root)?;
    }
    let assembly = modules::Assembly::production()?;
    handlers::settings::initialize(&root);
    #[cfg(not(feature = "test-doubles"))]
    let registry = handlers::Registry::new(&assembly, &root, modules::Host::Runtime)?;
    #[cfg(feature = "test-doubles")]
    let registry = handlers::Registry::offline_test_registry(&assembly, &root)?;
    let mut registry = registry;
    registry.import_source = handlers::upgrade_import::Source::for_launch(
        options.root.is_some(),
        env::var_os("AIXKOM_RUST_DATA_ROOT").is_some(),
    );
    let methods = assembly.methods;
    let _ = registry.notice.set(notice::sink(root.clone()));
    let state = ShellState {
        registry,
        assets: handlers::AssetContext::new(root.join("r5-assets"), guard)?,
        events: handlers::TaskEvents::default(),
        info: AppInfo::from_methods(root, &methods),
        methods,
        shutdown: Mutex::new(ShutdownCoordinator::new(SHUTDOWN_TIMEOUT)),
    };

    if env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_some() {
        return Err(io::Error::other(
            "请清除 WEBVIEW2_USER_DATA_FOLDER，桌面窗口需要独立的开发版配置目录。",
        )
        .into());
    }
    run_window(state, profile)?;
    Ok(true)
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let output_json = args.iter().any(|arg| arg == "--self-test");
    // Command-line output only: the window path must stay detached from any terminal.
    if output_json {
        console::attach_parent_for_output();
    }
    match run(args) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            let reason = aixkom_contracts::public_reason(&error.to_string());
            if output_json {
                println!(
                    "{}",
                    json!({"ok": false, "version": VERSION, "error": reason})
                );
            } else {
                // Startup failed (e.g. invalid arguments); the window never opened.
                console::attach_parent_for_output();
                eprintln!("{reason}");
            }
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    mod module_framework {
        include!("modules/tests.rs");
    }

    use super::*;

    #[test]
    fn validates_the_cli_and_empty_event_cursor() {
        let args = |values: &[&str]| Options::parse(values.iter().map(OsString::from));
        let options = args(&["--self-test", "--data-root", "development"]).unwrap();
        assert!(options.self_test);
        assert_eq!(options.root.unwrap(), PathBuf::from("development"));
        assert!(args(&["--data-root", "--self-test"]).is_err());
        assert!(handlers::TaskEvents::default().snapshot(Some(1)).is_err());
        assert!(
            handlers::TaskEvents::default()
                .snapshot(Some(0))
                .unwrap()
                .events
                .is_empty()
        );
    }
}
