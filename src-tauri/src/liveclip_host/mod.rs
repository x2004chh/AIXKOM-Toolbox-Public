//! Native LiveClip assembly. The descriptor will register this module in L10b-7.
#![allow(dead_code)]

pub(crate) mod drain;
#[cfg(test)]
mod drain_tests;
pub(crate) mod export;
#[cfg(test)]
mod export_tests;
pub(crate) mod legacy;
pub(crate) mod local_import;
mod media_expiry;
pub(crate) mod media_registry;
mod ownership;
#[cfg(test)]
mod phase_f_tests;
#[cfg(test)]
mod phase_h_tests;
#[cfg(test)]
mod phase_i_tests;
pub(crate) mod preview;
pub(crate) mod recording;
#[cfg(test)]
mod recording_tests;
pub(crate) mod resources;
pub(crate) mod rules;
pub(crate) mod scheduler;
pub(crate) mod source_authorization;
pub(crate) mod speech;
#[cfg(test)]
mod tests;

use export::{ExportRuntime, PublishedSweep};
use liveclip_capture::CaptureRecovery;
use ownership::{CaptureOwnership, ExportDestinationOwnership, WorkspaceWriters};
use recording::{RecordingRecovery, RecordingRuntime};
use resources::{ResourceManifest, Resources};
use scheduler::Scheduler;
use speech::SpeechRuntime;

#[cfg(test)]
use liveclip_service::ExportDirectoryPort;
use liveclip_service::{
    CaptureRecoveryPort, Clock, ErrorCode, EventWake, LiveclipService, LiveclipStore,
    MediaReferencePort, OpenError, TaskError, TaskResult, WriterOwnershipPort,
};
use media_process::DirectoryGuard;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) struct HostDirectories {
    storage: PathBuf,
    recordings: PathBuf,
    exports: PathBuf,
    scratch: PathBuf,
    preview_cache: PathBuf,
    media: PathBuf,
    authorization: PathBuf,
    ownership: PathBuf,
}

#[derive(Clone, Copy)]
pub(crate) enum HostDirectory {
    Storage,
    Recordings,
    Exports,
    Scratch,
    PreviewCache,
    Media,
    Authorization,
    Ownership,
}

impl HostDirectories {
    pub(crate) fn import_cache(&self) -> &Path {
        &self.media
    }

    pub(crate) fn history_path(&self) -> PathBuf {
        self.storage.join("task-history.json")
    }

    /// Reopen the selected managed directory for the duration of the caller's trusted I/O.
    pub(crate) fn open_directory(&self, directory: HostDirectory) -> TaskResult<DirectoryGuard> {
        let path = match directory {
            HostDirectory::Storage => &self.storage,
            HostDirectory::Recordings => &self.recordings,
            HostDirectory::Exports => &self.exports,
            HostDirectory::Scratch => &self.scratch,
            HostDirectory::PreviewCache => &self.preview_cache,
            HostDirectory::Media => &self.media,
            HostDirectory::Authorization => &self.authorization,
            HostDirectory::Ownership => &self.ownership,
        };
        DirectoryGuard::open(path).map_err(|error| storage_error(error.code()))
    }
    fn open(root: &Path, storage: &DirectoryGuard) -> TaskResult<Self> {
        let child = |name| {
            let path = root.join(name);
            match fs::create_dir(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(_) => return Err(storage_error("liveclip_directory_create_failed")),
            }
            storage
                .open_child_directory(Path::new(name))
                .map_err(|error| storage_error(error.code()))?;
            Ok(path)
        };

        Ok(Self {
            storage: root.to_path_buf(),
            recordings: child("recordings")?,
            exports: child("exports")?,
            scratch: child("scratch")?,
            preview_cache: child("preview-cache")?,
            media: child("media")?,
            authorization: child("authorization")?,
            ownership: child("ownership")?,
        })
    }
}

pub(crate) struct HostPorts {
    pub clock: Arc<dyn Clock>,
    pub wake: Arc<dyn EventWake>,
    #[cfg(test)]
    pub ownership: Arc<dyn WriterOwnershipPort>,
    #[cfg(test)]
    pub export_directories: Arc<dyn ExportDirectoryPort>,
    pub media_references: Arc<dyn MediaReferencePort>,
    #[cfg(test)]
    pub capture_recovery: Option<Arc<dyn CaptureRecoveryPort>>,
}

pub(crate) struct WallClock;

impl Clock for WallClock {
    fn now_ms(&self) -> i64 {
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(duration) => i64::try_from(duration.as_millis()).unwrap_or(i64::MAX),
            Err(error) => -i64::try_from(error.duration().as_millis()).unwrap_or(i64::MAX),
        }
    }
}

type Constructor =
    dyn Fn(&LiveclipStore, &HostDirectories, &Resources) -> TaskResult<HostPorts> + Send + Sync;
type EntryAttempt = OnceLock<TaskResult<Arc<LiveclipInstance>>>;

pub(crate) struct LiveclipHost {
    data_root: PathBuf,
    install_root: PathBuf,
    manifest: ResourceManifest,
    constructor: Box<Constructor>,
    entry: Mutex<Arc<EntryAttempt>>,
    session_url_provider: bool,
    #[cfg(test)]
    fixture_source_probe: Option<Arc<live_source::HlsSource>>,
}

pub(crate) struct LiveclipInstance {
    clock: Arc<dyn Clock>,
    registry: Arc<media_registry::MediaRegistry>,
    source_authority: Arc<source_authorization::SourceAuthority>,
    source_probe: TaskResult<Arc<live_source::HlsSource>>,
    #[cfg(test)]
    media_expiry: Arc<media_expiry::MediaExpirySweep>,
    store: LiveclipStore,
    media_references: Arc<dyn MediaReferencePort>,
    legacy: legacy::LegacyRuntime,
    directories: HostDirectories,
    resources: Arc<Resources>,
    service: Arc<LiveclipService>,
    scheduler: Scheduler,
    recording: TaskResult<RecordingRuntime>,
    export: TaskResult<ExportRuntime>,
    speech: SpeechRuntime,
}

impl LiveclipHost {
    /// Both roots come from the native host. The host owns the data-root ACL and install trust.
    /// Construction only records configuration. The first authorized entry runs the factory.
    pub(crate) fn new(
        data_root: PathBuf,
        install_root: PathBuf,
        manifest: ResourceManifest,
        constructor: impl Fn(&LiveclipStore, &HostDirectories, &Resources) -> TaskResult<HostPorts>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            data_root,
            install_root,
            manifest,
            constructor: Box::new(constructor),
            entry: Mutex::new(Arc::new(OnceLock::new())),
            session_url_provider: false,
            #[cfg(test)]
            fixture_source_probe: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_source_probe_for_test(
        mut self,
        source: Arc<live_source::HlsSource>,
    ) -> Self {
        self.fixture_source_probe = Some(source);
        self
    }

    pub(crate) fn with_session_url_provider(mut self) -> Self {
        self.session_url_provider = true;
        self
    }

    pub(crate) fn enter(&self) -> TaskResult<Arc<LiveclipInstance>> {
        self.enter_with(false)
    }

    pub(crate) fn retry_entry(&self) -> TaskResult<Arc<LiveclipInstance>> {
        self.enter_with(true)
    }

    /// Does not open storage. Used by lifecycle code when the module was never entered.
    pub(crate) fn entered(&self) -> TaskResult<Option<Arc<LiveclipInstance>>> {
        let entry = self
            .entry
            .lock()
            .map_err(|_| storage_error("liveclip_entry_lock_failed"))?;
        entry.get().cloned().transpose()
    }

    fn enter_with(&self, retry: bool) -> TaskResult<Arc<LiveclipInstance>> {
        let attempt = {
            let mut entry = self
                .entry
                .lock()
                .map_err(|_| storage_error("liveclip_entry_lock_failed"))?;
            if retry && matches!(entry.get(), Some(Err(_))) {
                *entry = Arc::new(OnceLock::new());
            }
            Arc::clone(&entry)
        };
        attempt.get_or_init(|| self.assemble()).clone()
    }

    fn assemble(&self) -> TaskResult<Arc<LiveclipInstance>> {
        let root =
            DirectoryGuard::open(&self.data_root).map_err(|error| storage_error(error.code()))?;
        let store = LiveclipStore::open(&self.data_root).map_err(|error| {
            let code = match error {
                OpenError::UnsupportedVersion { .. } => ErrorCode::SchemaUnsupported,
                OpenError::MigrationChecksumMismatch { .. }
                | OpenError::MissingMigrationRecord { .. } => ErrorCode::MigrationMismatch,
                _ => ErrorCode::StorageUnavailable,
            };
            fault(code, "liveclip_store_open_failed", false)
        })?;
        let storage = root
            .open_child_directory(Path::new("liveclip-v2"))
            .map_err(|error| storage_error(error.code()))?;
        let storage_path = self.data_root.join("liveclip-v2");
        if store.storage_directory() != storage_path {
            return Err(storage_error("liveclip_storage_root_mismatch"));
        }
        let mut directories = HostDirectories::open(&storage_path, &storage)?;
        // Only the self-use package opts into a pre-provisioned private
        // volume. Keep settings, account data, originals and DB in place.
        let store = if let Some(dir) = self
            .install_root
            .parent()
            .filter(|p| {
                p.ends_with("成品")
                    && (self.install_root.ends_with("自用版")
                        || self.install_root.ends_with("自用版-内嵌发布_20261222")
                        || self.install_root.ends_with("自用版-统一转录_20261222")
                        || self.install_root.ends_with("自用版-核心整合_20261222")
                        || self.install_root.ends_with("自用版-后台整合_20261223")
                        || self.install_root.ends_with("自用版-账号登录_20261223")
                        || self.install_root.ends_with("自用版-商品模板_20261223")
                        || self.install_root.ends_with("自用版-商品日检_20261223")
                        || self.install_root.ends_with("自用版-抖店Ego_20261223")
                        || self.install_root.ends_with("自用版-全店商品_20261223")
                        || self.install_root.ends_with("自用版-四店轮巡_20261223")
                        || self.install_root.ends_with("自用版-挂车预览_20261223")
                        || self.install_root.ends_with("自用版-历史风格_20261223")
                        || self.install_root.ends_with("自用版-百条分款_20261223")
                        || self.install_root.ends_with("自用版-口播复核_20261223")
                        || self.install_root.ends_with("自用版-作品核对_20261223")
                        || self.install_root.ends_with("自用版-头像与转录_20261223")
                        || self.install_root.ends_with("自用版-交接核对_20261224")
                        || self.install_root.ends_with("自用版-发布预览_20261224"))
            })
            .and_then(Path::parent)
            .map(|p| p.join("录像库缓存"))
            .filter(|p| p.is_dir())
        {
            let volume = DirectoryGuard::open(&dir).map_err(|error| storage_error(error.code()))?;
            let _media = volume
                .open_child_directory(Path::new("media"))
                .map_err(|error| storage_error(error.code()))?;
            let attached = store
                .with_import_root(dir)
                .map_err(|_| storage_error("liveclip_storage_root_mismatch"))?;
            directories.media = attached.import_directory();
            attached
        } else {
            store
        };
        let resources = Arc::new(Resources::verify(&self.install_root, &self.manifest));
        let ports = (self.constructor)(&store, &directories, &resources)?;
        // Supply a clean first-run rule pack without copying a user database.
        // Hosts for self-test and import do not attach the interactive provider.
        #[cfg(all(feature = "release-bundle", not(test), not(feature = "test-doubles")))]
        if self.session_url_provider && store.rule_versions(None)?.is_empty() {
            let rules = serde_json::from_str(include_str!("menswear-v3.json"))
                .map_err(|_| fault(ErrorCode::InvalidInput, "builtin_rules_invalid", false))?;
            store.write_rule_version(
                &liveclip_service::RevisionRequest {
                    request_id: "builtin-menswear-v3".into(),
                    expected_revision: 0,
                },
                &liveclip_service::RulePackChange::Create {
                    display_name: "男装商品讲解示例".into(),
                    rules,
                },
                ports.clock.now_ms(),
            )?;
        }

        let scopes = WorkspaceWriters::open(&directories.ownership).map(Arc::new);
        let ownership: Arc<dyn WriterOwnershipPort> = Arc::new(CaptureOwnership {
            recordings: scopes.clone(),
            destinations: Arc::new(ExportDestinationOwnership {
                store: store.clone(),
                scopes: scopes.clone(),
            }),
        });
        #[cfg(test)]
        let ownership = if ports.capture_recovery.is_some() {
            ports.ownership
        } else {
            ownership
        };

        let export_directories = scopes.as_ref().map_err(Clone::clone).and_then(|scopes| {
            export::directories(
                &directories.authorization,
                &directories.scratch,
                store.clone(),
                ports.clock.clone(),
                scopes.clone(),
            )
        });

        let registry = Arc::new(media_registry::MediaRegistry::new(
            store.clone(),
            directories.media.clone(),
            ports.clock.clone(),
            ports.media_references,
        ));
        let mut service = LiveclipService::new(
            store.clone(),
            ports.clock.clone(),
            ports.wake.clone(),
            ownership,
        )
        .with_media_references(registry.clone());
        #[cfg(test)]
        if ports.capture_recovery.is_some() {
            service = service.with_export_directories(ports.export_directories);
        } else if let Ok(directories) = &export_directories {
            service = service.with_export_directories(Arc::new(directories.clone()));
        }
        #[cfg(not(test))]
        if let Ok(directories) = &export_directories {
            service = service.with_export_directories(Arc::new(directories.clone()));
        }
        let service = Arc::new(service);
        let source_authority = Arc::new(source_authorization::SourceAuthority::new(
            store.clone(),
            service.clone(),
            ports.clock.clone(),
        ));
        let tools = resources
            .media_tools()
            .map_err(|error| fault(ErrorCode::CapabilityUnavailable, error.code(), false));
        let recovery: Option<Arc<dyn CaptureRecoveryPort>> =
            tools.as_ref().ok().filter(|_| scopes.is_ok()).map(|tools| {
                Arc::new(RecordingRecovery(CaptureRecovery {
                    storage_root: storage_path,
                    tools: tools.clone(),
                })) as _
            });
        #[cfg(test)]
        let recovery = ports.capture_recovery.or(recovery);

        let media_expiry = Arc::new(media_expiry::MediaExpirySweep::new(
            store.clone(),
            directories.media.clone(),
            directories.authorization.clone(),
            ports.clock.clone(),
        ));
        let scheduler =
            Scheduler::new(service.clone(), recovery).with_media_expiry_sweep(media_expiry.clone());
        let scheduler = match &export_directories {
            Ok(directories) => scheduler.with_export_sweep(PublishedSweep {
                directories: directories.clone(),
                store: store.clone(),
                clock: ports.clock.clone(),
                wake: ports.wake,
            }),
            Err(_) => scheduler,
        };
        let export = export_directories.and_then(|directories| {
            Ok(ExportRuntime {
                directories,
                service: service.clone(),
                store: store.clone(),
                scopes: scopes.clone()?,
                media: tools.clone().and_then(liveclip_export::MediaExport::new),
            })
        });
        let speech = SpeechRuntime {
            resources: resources.clone(),
            service: service.clone(),
            store: store.clone(),
            scratch: directories.scratch.clone(),
        };
        let open_public_probe = || live_source::HlsSource::new(ports.clock.clone()).map(Arc::new);
        #[cfg(not(test))]
        let source_probe = open_public_probe();
        #[cfg(test)]
        let source_probe = self
            .fixture_source_probe
            .clone()
            .map_or_else(open_public_probe, Ok);
        let recording = tools.and_then(|tools| {
            Ok(RecordingRuntime::with_source(
                store.clone(),
                service.clone(),
                ports.clock.clone(),
                scopes?,
                tools,
                source_probe.clone()?,
            ))
        });
        let legacy = legacy::LegacyRuntime::new(service.clone());
        let instance = Arc::new(LiveclipInstance {
            store,
            clock: ports.clock,
            media_references: registry.clone(),
            registry,
            source_authority,
            source_probe,
            #[cfg(test)]
            media_expiry,
            legacy,
            directories,
            resources,
            scheduler,
            service,
            recording,
            export,
            speech,
        });
        if self.session_url_provider && instance.source_probe().is_ok() {
            crate::liveclip_entry::install_session_url_provider(&instance)?;
        }
        Ok(instance)
    }
}

impl LiveclipInstance {
    pub(crate) fn source_probe(&self) -> TaskResult<Arc<live_source::HlsSource>> {
        self.source_probe.clone()
    }

    pub(crate) fn directories(&self) -> &HostDirectories {
        &self.directories
    }

    pub(crate) fn resources(&self) -> &Resources {
        &self.resources
    }

    /// Trusted Rust callers only. IPC exposes curated service actions in L10b-6.
    pub(crate) fn service(&self) -> &LiveclipService {
        &self.service
    }

    pub(crate) fn matches_submission(
        &self,
        id: &str,
        request: &liveclip_service::TaskSubmission,
    ) -> TaskResult<bool> {
        self.store.matches_submission(id, request)
    }

    pub(crate) fn snapshot_with_recording_associations(
        &self,
    ) -> TaskResult<liveclip_service::SnapshotWithRecordingAssociations> {
        self.service.snapshot_with_recording_associations()
    }

    pub(crate) fn capture_status_with_association(
        &self,
        recording_id: &str,
    ) -> TaskResult<liveclip_service::CaptureStatusWithAssociation> {
        self.service.capture_status_with_association(recording_id)
    }

    pub(crate) fn recording(&self) -> TaskResult<&RecordingRuntime> {
        self.recording.as_ref().map_err(Clone::clone)
    }

    pub(crate) fn export(&self) -> TaskResult<&ExportRuntime> {
        self.export.as_ref().map_err(Clone::clone)
    }

    pub(crate) fn legacy(&self) -> &legacy::LegacyRuntime {
        &self.legacy
    }

    pub(crate) fn preview_reader<'a>(
        &'a self,
        project_id: Option<&'a str>,
    ) -> preview::PreviewReader<'a> {
        preview::PreviewReader {
            host: self,
            project_id,
        }
    }

    pub(crate) fn speech(&self) -> &SpeechRuntime {
        &self.speech
    }

    pub(crate) fn scheduler(&self) -> &Scheduler {
        &self.scheduler
    }
}

fn fault(code: ErrorCode, message: &'static str, retryable: bool) -> TaskError {
    TaskError {
        code,
        message: message.into(),
        retryable,
        retry_at_ms: None,
    }
}

fn storage_error(message: &'static str) -> TaskError {
    fault(ErrorCode::StorageUnavailable, message, false)
}
