pub(crate) mod assets;
pub(crate) mod compression;
mod dedicated_batch_archive;
mod dedicated_batch_guidance;
mod dedicated_batch_journal;
pub(crate) mod dedicated_existing;
pub(crate) mod dedicated_form;
mod dedicated_legacy;
pub(crate) mod dedicated_reads;
pub(crate) mod dedicated_receipts;
pub(crate) mod dedicated_roi;
pub(crate) mod dedicated_roster;
pub(crate) mod dedicated_session;
pub(crate) mod dedicated_workbench_batch;
pub(crate) mod desktop;
pub(crate) mod doudian;
pub(crate) mod export;
pub(crate) mod grade;
pub(crate) mod liveclip;
pub(crate) mod qianchuan;
mod qianchuan_oauth;
pub(crate) mod qianchuan_write_policy;
pub(crate) mod settings;
mod tasks;
pub(crate) mod uid;
pub(crate) mod upgrade_import;
pub(crate) mod watermark;

#[cfg(test)]
mod tests;

pub use tasks::TaskEvents;

use crate::{
    ShellState,
    data_root::DataRootGuard,
    modules::{Assembly, Host, States},
};
use aixkom_assets::{AssetRepository, AssetState, JsonAssetRepository, canonical_path, path_key};
use aixkom_contracts::{BridgeErrorCode, BridgeReply, BridgeRequest, MethodSpec, MigrationStatus};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::{Builder, Manager, WebviewWindow, WebviewWindowBuilder, Wry};
use tauri_plugin_aixkom_assets::media::PreviewMedia;

type Handler = fn(&Context<'_>, &[Value]) -> BridgeReply;
pub(crate) type Domain = &'static [(&'static str, Handler)];

pub struct Registry {
    pub(crate) import_source: upgrade_import::Source,
    qianchuan_write_policy: qianchuan_write_policy::WritePolicy,
    dedicated_reads: dedicated_reads::Readers,
    dedicated: dedicated_session::Dedicated,
    workbench_batch_progress: dedicated_workbench_batch::Progress,
    pub(crate) notice: Arc<std::sync::OnceLock<Arc<dyn crate::notice::NoticeSink>>>,
    uid: uid::Uid,
    doudian: doudian::Doudian,
    pub(crate) modules: States,
    qianchuan: qianchuan::Qianchuan,
    handlers: HashMap<&'static str, Handler>,
}

impl Registry {
    #[cfg(feature = "test-doubles")]
    pub fn offline_test_registry(assembly: &Assembly, root: &Path) -> io::Result<Self> {
        let mut registry = Self::new(assembly, root, Host::Runtime)?;
        registry.qianchuan_write_policy = qianchuan_write_policy::WritePolicy::offline_allowed();
        Ok(registry)
    }
    pub(crate) fn set_qianchuan_legacy_roster_reader(
        &self,
        root: &Path,
        reader: Option<Arc<dyn aixkom_qianchuan_http::jobs::LegacyRosterReader>>,
    ) -> Result<(), String> {
        self.qianchuan.engine(root)?.set_legacy_reader(reader);
        Ok(())
    }
    /// R15b host ports; never registered as credential-bearing bridge methods.
    #[allow(dead_code)]
    pub(crate) fn qianchuan_primary(&self) -> Arc<dyn Fn() -> Option<String> + Send + Sync> {
        self.qianchuan.primary_provider()
    }
    #[allow(dead_code)]
    pub(crate) fn qianchuan_lookup_plans(
        &self,
        root: &Path,
        payload: &Value,
    ) -> Result<Value, aixkom_qianchuan_http::http::Error> {
        self.qianchuan.lookup_plans_read(root, payload)
    }
    #[allow(dead_code)]
    pub(crate) fn set_qianchuan_web_roster_reader(
        &self,
        root: &Path,
        reader: Option<Arc<dyn aixkom_qianchuan_http::jobs::WebRosterReader>>,
    ) -> Result<(), String> {
        self.qianchuan.set_web_reader(root, reader)
    }
    pub fn new(assembly: &Assembly, root: &Path, host: Host) -> io::Result<Self> {
        let handlers = Self::validated_handlers(&assembly.methods, &assembly.domains)?;
        Ok(Self {
            import_source: Default::default(),
            qianchuan_write_policy: Default::default(),
            dedicated_reads: Default::default(),
            dedicated: Default::default(),
            workbench_batch_progress: Default::default(),
            notice: Default::default(),
            handlers,
            uid: Default::default(),
            doudian: Default::default(),
            modules: assembly.initialize(root, host)?,
            qianchuan: Default::default(),
        })
    }

    fn validated_handlers(
        methods: &[MethodSpec],
        domains: &[Domain],
    ) -> io::Result<HashMap<&'static str, Handler>> {
        let mut handlers = HashMap::new();
        for &(name, handler) in domains.iter().flat_map(|domain| domain.iter()) {
            let spec = methods.iter().find(|method| method.name == name);
            if spec.is_none_or(|spec| spec.status == MigrationStatus::NotMigrated) {
                return Err(io::Error::other(format!(
                    "存在未登记为已接入的处理器 {name}。"
                )));
            }
            if handlers.insert(name, handler).is_some() {
                return Err(io::Error::other(format!("存在重复的处理器 {name}。")));
            }
        }
        for spec in methods {
            if spec.status != MigrationStatus::NotMigrated
                && !handlers.contains_key(spec.name.as_str())
            {
                return Err(io::Error::other(format!(
                    "已登记迁移的方法缺少处理函数 {}。",
                    spec.name
                )));
            }
        }
        Ok(handlers)
    }

    pub fn dispatch(&self, context: &Context<'_>, request: &BridgeRequest) -> BridgeReply {
        if request.method == "qianchuan_batch_accounts"
            && let Ok(engine) = self.qianchuan.engine(&context.state.info.data_root)
        {
            let notice = self.notice.clone();
            engine.set_batch_notify(Arc::new(move |title, message| {
                if let Some(sink) = notice.get() {
                    sink.notify(title, message);
                }
            }));
        }
        let Some(spec) = context
            .state
            .methods
            .iter()
            .find(|spec| spec.name == request.method)
        else {
            return invalid("请求的桥接方法未注册。");
        };
        let Some(handler) = self.handlers.get(spec.name.as_str()) else {
            return BridgeReply::failure(
                BridgeErrorCode::NotMigrated,
                "该方法尚未迁移到 Rust 开发版。",
                Some(json!({"method": spec.name, "owner_task": spec.owner_task})),
            );
        };
        if !(spec.required_args..=spec.params.len()).contains(&request.args.len()) {
            return invalid(if spec.name == "bootstrap" {
                "启动参数无效。"
            } else {
                "桥接方法的参数数量无效。"
            });
        }
        if let Some(reply) = self
            .modules
            .denial(&spec.name, &context.state.info.data_root)
        {
            return reply;
        }
        handler(context, &request.args)
    }
}

pub struct Context<'a> {
    pub state: &'a ShellState,
    pub window: Option<&'a WebviewWindow>,
}

pub struct AssetContext {
    pub index: Mutex<AssetState>,
    repository: Box<dyn AssetRepository>,
    guard: DataRootGuard,
    pub media: Arc<PreviewMedia>,
    drop_grants: Mutex<HashMap<String, Instant>>,
}

impl AssetContext {
    pub fn new(directory: PathBuf, guard: DataRootGuard) -> io::Result<Self> {
        if guard.resolve(Some(&directory))? != directory {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "素材索引必须位于应用数据根下。",
            ));
        }
        let repository = Box::new(JsonAssetRepository::new(directory));
        Ok(Self {
            index: Mutex::new(repository.load()?),
            repository,
            guard,
            media: Arc::default(),
            drop_grants: Mutex::new(HashMap::new()),
        })
    }

    fn change(
        &self,
        operation: impl FnOnce(&mut AssetState) -> io::Result<()>,
    ) -> Result<Value, BridgeReply> {
        let mut current = self.index.lock().map_err(lock_error)?;
        let mut next = current.clone();
        operation(&mut next).map_err(io_error)?;
        self.repository
            .save(&next)
            .map_err(|_| internal("无法保存素材索引。"))?;
        if next.items.is_empty() && !current.items.is_empty() {
            self.media.clear();
        }
        *current = next;
        Ok(json!(current.list()))
    }

    fn grant_drop(&self, paths: &[&str]) {
        let Ok(mut grants) = self.drop_grants.lock() else {
            return;
        };
        let now = Instant::now();
        grants.retain(|_, expires| *expires > now);
        if grants.len() + paths.len() > 10_000 {
            grants.clear();
        }
        grants.extend(
            paths
                .iter()
                .take(10_000)
                .map(|path| (path_key(Path::new(path)), now + Duration::from_secs(30))),
        );
    }

    fn bridge_inputs(
        &self,
        data_root: &Path,
        paths: impl IntoIterator<Item = PathBuf>,
    ) -> Result<Vec<PathBuf>, BridgeReply> {
        let root = path_key(data_root);
        let root_prefix = format!("{root}\\");
        let now = Instant::now();
        let mut grants = self.drop_grants.lock().map_err(lock_error)?;
        grants.retain(|_, expires| *expires > now);
        let mut inputs = Vec::new();
        let mut claimed = Vec::new();
        for path in paths {
            let key = path_key(&path);
            if grants.contains_key(&key) {
                inputs.push(path);
                claimed.push(key);
            } else if key == root || key.starts_with(&root_prefix) {
                match self.authorize(&path) {
                    Ok(actual) if actual.starts_with(data_root) => inputs.push(actual),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    _ => return Err(invalid("请通过文件对话框或拖放选择素材。")),
                }
            } else {
                return Err(invalid("请通过文件对话框或拖放选择素材。"));
            }
        }
        for key in claimed {
            grants.remove(&key);
        }
        Ok(inputs)
    }

    fn selected_path(&self, id: &str) -> Result<PathBuf, BridgeReply> {
        let index = self.index.lock().map_err(lock_error)?;
        let item = index
            .find(id)
            .ok_or_else(|| invalid("请选择一张商品图片。"))?;
        self.current_file(&item.path).map_err(io_error)
    }

    fn current_file(&self, path: &Path) -> io::Result<PathBuf> {
        let actual = self.authorize(path)?;
        if aixkom_assets::path_key(&actual) != aixkom_assets::path_key(path) || !actual.is_file() {
            return Err(io::Error::other("素材文件位置已变化，请重新导入。"));
        }
        Ok(actual)
    }

    fn authorize(&self, path: &Path) -> io::Result<PathBuf> {
        let path = std::path::absolute(path)?;
        match self.guard.resolve(Some(&path)) {
            Ok(actual) if actual.exists() => Ok(actual),
            Ok(_) => Err(io::ErrorKind::NotFound.into()),
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
                let parent = self.directory(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
                let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
                if name.to_string_lossy().contains(':') {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                let actual = canonical_path(&parent.join(name))?;
                self.directory(actual.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
                Ok(actual)
            }
            Err(error) => Err(error),
        }
    }

    fn directory(&self, path: &Path) -> io::Result<PathBuf> {
        let actual = self.guard.resolve(Some(path))?;
        if actual.is_dir() {
            Ok(actual)
        } else {
            Err(io::ErrorKind::NotFound.into())
        }
    }
}

pub async fn dispatch(window: WebviewWindow, request: BridgeRequest) -> BridgeReply {
    tasks::blocking(move || {
        let state = window.state::<ShellState>();
        state.registry.dispatch(
            &Context {
                state: &state,
                window: Some(&window),
            },
            &request,
        )
    })
    .await
}

pub fn configure(builder: Builder<Wry>) -> Builder<Wry> {
    builder
        .plugin(desktop::plugin())
        .on_window_event(desktop::handle_drop)
}

pub fn configure_window<'a>(
    builder: WebviewWindowBuilder<'a, Wry, tauri::App<Wry>>,
    media: Arc<PreviewMedia>,
) -> WebviewWindowBuilder<'a, Wry, tauri::App<Wry>> {
    builder.on_web_resource_request(move |request, response| {
        if let Some(media_response) = media.respond(&request) {
            *response = media_response;
        }
    })
}

pub(crate) fn invalid(message: &str) -> BridgeReply {
    BridgeReply::failure(BridgeErrorCode::InvalidArgs, message, None)
}

fn internal(message: &str) -> BridgeReply {
    BridgeReply::failure(BridgeErrorCode::Internal, message, None)
}

fn lock_error<T>(_: std::sync::PoisonError<T>) -> BridgeReply {
    internal("无法取得当前应用状态。")
}

fn io_error(error: io::Error) -> BridgeReply {
    match error.kind() {
        io::ErrorKind::Interrupted => {
            BridgeReply::failure(BridgeErrorCode::Cancelled, "已取消素材操作。", None)
        }
        io::ErrorKind::NotFound => invalid("素材文件或文件夹不存在。"),
        io::ErrorKind::PermissionDenied => invalid("无法访问所选路径。"),
        _ => internal(&error.to_string()),
    }
}

fn reply(result: Result<Value, BridgeReply>) -> BridgeReply {
    match result {
        Ok(value) => BridgeReply::success(value),
        Err(error) => error,
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().unwrap_or_default() != 0.0,
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}
