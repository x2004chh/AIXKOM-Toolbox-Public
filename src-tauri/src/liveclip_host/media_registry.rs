use super::{LiveclipInstance, drain::HostActivity, fault, storage_error};
use liveclip_service::{
    Clock, ErrorCode, ExportMediaLocator, ExportMediaReference, FileFingerprint, HeldExportMedia,
    LiveclipService, LiveclipStore, MEDIA_REFERENCE_PREFIX, MediaReferencePort,
    MediaReferencePurpose, ProjectRebind, ProjectView, RegisteredMediaReference, RevisionRequest,
    StoredPreviewLocator, StoredPreviewSource, TaskError, TaskResult, valid_registered_media_ref,
};
use media_process::{FileGuard, PublicationParent, check_publication_streams, guarded_file_path};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use uuid::Uuid;

pub(super) const SOURCE_FILE: &str = "source.bin";
const SELECTION_TTL_MS: i64 = 300_000;

enum Registration {
    Fresh(MediaReferencePurpose),
    SelectedImport,
}

pub(super) struct MediaRegistry {
    store: LiveclipStore,
    root: PathBuf,
    clock: Arc<dyn Clock>,
    fallback: Arc<dyn MediaReferencePort>,
    copying: Mutex<()>,
}

pub(super) struct PinnedMedia {
    pub(super) path: PathBuf,
    pub(super) guard: FileGuard,
}

impl HeldExportMedia for PinnedMedia {
    fn readonly_path(&self) -> &Path {
        &self.path
    }
}

impl MediaRegistry {
    pub(super) fn new(
        store: LiveclipStore,
        root: PathBuf,
        clock: Arc<dyn Clock>,
        fallback: Arc<dyn MediaReferencePort>,
    ) -> Self {
        Self {
            store,
            root,
            clock,
            fallback,
            copying: Mutex::default(),
        }
    }

    fn register(
        &self,
        service: &LiveclipService,
        chosen: &FileGuard,
        registration: Registration,
        display_name: &str,
        activity: &HostActivity,
    ) -> TaskResult<String> {
        if display_name.trim().is_empty()
            || display_name.len() > 512
            || display_name
                .chars()
                .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
        {
            return Err(fault(
                ErrorCode::InvalidInput,
                "liveclip_media_display_name_invalid",
                false,
            ));
        }
        let _copy = self
            .copying
            .try_lock()
            .map_err(|_| fault(ErrorCode::StorageBusy, "liveclip_media_snapshot_busy", true))?;
        let bytes = chosen.file().metadata().map_err(io_error)?.len();
        if bytes == 0 || bytes > i64::MAX as u64 {
            return Err(fault(
                ErrorCode::InvalidInput,
                "liveclip_media_size_invalid",
                false,
            ));
        }
        // Only an explicit drop or picker selection can request reuse. A new
        // token always gets its own workspace, task and publication evidence.
        let (purpose, existing) = match registration {
            Registration::Fresh(purpose) => (purpose, None),
            Registration::SelectedImport => (
                MediaReferencePurpose::LocalImport,
                self.matching_snapshot(chosen, bytes, activity)?,
            ),
        };
        if activity.stop_requested() {
            return Err(super::drain::shutting_down());
        }
        // Keep a parent that permits writes in the private directory, while pinning its name.
        // Reused private copies must stay on the same volume for hard links.
        let base = existing
            .as_ref()
            .and_then(|(_, source)| source.path.parent()?.parent())
            .unwrap_or(self.root.as_path());
        let parent = PublicationParent::open(base).map_err(|_| io_error(()))?;
        if existing.is_none()
            && parent
                .directory()
                .and_then(|directory| directory.disk_space())
                .map_err(|_| io_error(()))?
                .caller_available_bytes
                < bytes.saturating_add(256 * 1024 * 1024)
        {
            return Err(fault(
                ErrorCode::DiskLow,
                "liveclip_media_snapshot_disk_low",
                false,
            ));
        }
        let reference = format!("{MEDIA_REFERENCE_PREFIX}{}", Uuid::new_v4().simple());
        let workspace = base.join(&reference);
        fs::create_dir(&workspace).map_err(io_error)?;
        let path = workspace.join(SOURCE_FILE);
        let copied = match &existing {
            Some((sha, source)) => {
                Self::link_snapshot(source, &workspace).map(|guard| (sha.clone(), guard))
            }
            None => self.copy_snapshot(chosen, &workspace, bytes, activity),
        };
        let (sha256, pinned) = match copied {
            Ok(value) => value,
            Err(error) => {
                // Only names created within the fresh, host-private workspace are eligible.
                if existing.is_none() {
                    let _ = fs::remove_file(&path);
                }
                let _ = fs::remove_dir(&workspace);
                return Err(error);
            }
        };
        let entry=RegisteredMediaReference {
            reference: reference.clone(),
            purpose,
            object_key: object_key(&pinned),
            sha256,
            file_bytes: bytes,
            display_name: display_name.to_owned(),
            expires_at_ms: self.clock.now_ms().saturating_add(SELECTION_TTL_MS),
            consumed_task_id: None,
        };
        #[cfg(test)]
        let registration=if display_name=="synthetic-failed-registration.mp4" {Err(unavailable())}else{service.register_media_reference(&entry)};
        #[cfg(not(test))]
        let registration=service.register_media_reference(&entry);
        if let Err(error)=registration {
            let identity=pinned.identity();
            drop(pinned);
            // Only unlink this newly allocated name, never a reused source or a replacement.
            if let Ok(dir)=PublicationParent::open(&workspace)
                && let Ok(guard)=dir.directory()
                && media_process::probe_export_file_removal(&guard,std::ffi::OsStr::new(SOURCE_FILE),identity).is_ok()
                && let Ok(root)=dir.path() {
                let removed=fs::remove_file(root.join(SOURCE_FILE)).is_ok();
                drop(guard);drop(dir);
                if removed { let _=fs::remove_dir(&workspace); }
                else {return Err(fault(ErrorCode::StorageBusy,"liveclip_media_snapshot_cleanup_pending",true));}
            } else {return Err(fault(ErrorCode::StorageBusy,"liveclip_media_snapshot_cleanup_pending",true));}
            return Err(error)
        }
        Ok(reference)
    }

    fn matching_snapshot(
        &self,
        chosen: &FileGuard,
        bytes: u64,
        activity: &HostActivity,
    ) -> TaskResult<Option<(String, PinnedMedia)>> {
        let candidates = self.store.local_snapshot_candidates(bytes)?;
        if candidates.is_empty() {
            return Ok(None);
        }
        let pulse = || {
            if activity.stop_requested() {
                Err(super::drain::shutting_down())
            } else {
                Ok(())
            }
        };
        let mut input = chosen.file();
        input.seek(SeekFrom::Start(0)).map_err(io_error)?;
        let sha = fingerprint(&mut input, bytes, |_| pulse())?;
        for entry in candidates {
            pulse()?;
            if entry.sha256 != sha {
                continue;
            }
            // Authenticate the private FileId and rehash its full contents.
            // A missing, replaced or damaged copy is never used as a source.
            match self.pin_snapshot(&entry, pulse) {
                Ok(source) if !chosen.same_file(&source.guard) => return Ok(Some((sha, source))),
                Err(error) if error.code == ErrorCode::ShuttingDown => return Err(error),
                _ => continue,
            }
        }
        Ok(None)
    }

    fn link_snapshot(source: &PinnedMedia, workspace: &Path) -> TaskResult<FileGuard> {
        // Never link the external selection itself. Both parent chains and the
        // authenticated private object stay pinned until the new name is checked.
        let parent = PublicationParent::open(workspace).map_err(io_error)?;
        let target = parent.path().map_err(io_error)?.join(SOURCE_FILE);
        fs::hard_link(guarded_file_path(&source.guard).map_err(io_error)?, &target)
            .map_err(io_error)?;
        let linked = parent
            .directory()
            .and_then(|directory| directory.open_file(Path::new(SOURCE_FILE)))
            .map_err(io_error)?;
        if !linked.same_file(&source.guard) {
            return Err(unavailable());
        }
        Ok(linked)
    }

    fn copy_snapshot(
        &self,
        source: &FileGuard,
        workspace: &Path,
        bytes: u64,
        activity: &HostActivity,
    ) -> TaskResult<(String, FileGuard)> {
        let directory = PublicationParent::open(workspace).map_err(|_| io_error(()))?;
        let path = directory
            .path()
            .map_err(|_| io_error(()))?
            .join(SOURCE_FILE);
        let mut target = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path)
            .map_err(io_error)?;
        let mut read = source.file();
        read.seek(SeekFrom::Start(0)).map_err(io_error)?;
        let sha256 = fingerprint(&mut read, bytes, |buffer| {
            if activity.stop_requested() {
                return Err(super::drain::shutting_down());
            }
            target.write_all(buffer).map_err(io_error)
        })?;
        target.sync_all().map_err(io_error)?;
        drop(target);
        let held = directory
            .directory()
            .and_then(|directory| directory.open_file(Path::new(SOURCE_FILE)))
            .map_err(|_| io_error(()))?;
        check_publication_streams(held.file(), false).map_err(|_| unavailable())?;
        Ok((sha256, held))
    }

    pub(super) fn pin_snapshot(
        &self,
        entry: &RegisteredMediaReference,
        mut pulse: impl FnMut() -> TaskResult<()>,
    ) -> TaskResult<PinnedMedia> {
        if !valid_registered_media_ref(&entry.reference) {
            return Err(unavailable());
        }
        let path = self
            .store
            .import_parent(&entry.reference)
            .join("media")
            .join(&entry.reference)
            .join(SOURCE_FILE);
        let guard = FileGuard::open(&path).map_err(|_| unavailable())?;
        if object_key(&guard) != entry.object_key {
            return Err(unavailable());
        }
        let mut read = guard.file();
        let sha = fingerprint(&mut read, entry.file_bytes, |_| pulse())?;
        if sha != entry.sha256 {
            return Err(unavailable());
        }
        Ok(PinnedMedia { path, guard })
    }

    pub(super) fn pin_managed(
        &self,
        relative: &str,
        managed_key: Option<&str>,
    ) -> TaskResult<PinnedMedia> {
        let base = self.store.managed_parent(relative);
        let relative = Path::new(relative);
        let prefix = if managed_key.is_some() {
            "media"
        } else {
            "recordings"
        };
        if !relative.starts_with(prefix)
            || !relative
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)))
        {
            return Err(unavailable());
        }
        let path = base.join(relative);
        let guard = FileGuard::open(&path).map_err(|_| unavailable())?;
        if managed_key.is_some_and(|expected| object_key(&guard) != expected) {
            return Err(unavailable());
        }
        Ok(PinnedMedia { path, guard })
    }

    fn hold_managed(
        &self,
        media_id: &str,
        path: &Path,
        expected: &FileFingerprint,
    ) -> TaskResult<Option<Box<dyn HeldExportMedia>>> {
        let StoredPreviewSource::Ready {
            locator,
            sha256,
            file_bytes,
            ..
        } = self.store.preview_media_source(None, media_id)?
        else {
            return Ok(None);
        };
        if sha256 != expected.sha256 || file_bytes != expected.file_bytes {
            return Err(unavailable());
        }
        let pinned = match locator {
            StoredPreviewLocator::ManagedImport {
                relative_path,
                object_key,
            } => self.pin_managed(&relative_path, Some(&object_key))?,
            StoredPreviewLocator::Recording { relative_path } => {
                self.pin_managed(&relative_path, None)?
            }
            StoredPreviewLocator::ProjectRebind { .. } => return Err(unavailable()),
        };
        if path != pinned.path {
            return Err(unavailable());
        }
        Ok(Some(Box::new(pinned)))
    }
}

impl MediaReferencePort for MediaRegistry {
    fn resolve_readonly(&self, reference: &str) -> TaskResult<PathBuf> {
        if reference.starts_with(MEDIA_REFERENCE_PREFIX) {
            // A one-time selection is consumed through the atomic host entry.
            return Err(unavailable());
        }
        self.fallback.resolve_readonly(reference)
    }

    fn hold_export_media(
        &self,
        request: &ExportMediaReference<'_>,
    ) -> TaskResult<Option<Box<dyn HeldExportMedia>>> {
        match request.locator {
            ExportMediaLocator::Managed(path) => {
                match self.hold_managed(request.media_id, path, request.expected)? {
                    Some(held) => Ok(Some(held)),
                    None if path.starts_with(&self.root)
                        || path.starts_with(self.store.storage_directory().join("media")) =>
                    {
                        Err(unavailable())
                    }
                    None => self.fallback.hold_export_media(request),
                }
            }
            ExportMediaLocator::ProjectRebind(reference)
                if reference.starts_with(MEDIA_REFERENCE_PREFIX) =>
            {
                let Some(entry) = self.store.registered_project_reference(
                    request.project_id,
                    request.media_id,
                    reference,
                )?
                else {
                    return Ok(None);
                };
                if entry.sha256 != request.expected.sha256
                    || entry.file_bytes != request.expected.file_bytes
                {
                    return Err(unavailable());
                }
                Ok(Some(Box::new(self.pin_snapshot(&entry, || Ok(()))?)))
            }
            ExportMediaLocator::OriginalReadonly(reference)
                if reference.starts_with(MEDIA_REFERENCE_PREFIX) =>
            {
                Err(unavailable())
            }
            _ => self.fallback.hold_export_media(request),
        }
    }
}

impl LiveclipInstance {
    /// Automatic imports and project rebindings always take a fresh snapshot.
    pub(crate) fn register_media_reference(
        &self,
        chosen: FileGuard,
        purpose: MediaReferencePurpose,
        display_name: &str,
    ) -> TaskResult<String> {
        self.register_snapshot(chosen, Registration::Fresh(purpose), display_name)
    }

    /// Called only for native drop events and user-selected local recordings.
    pub(crate) fn register_local_media_selection(
        &self,
        chosen: FileGuard,
        display_name: &str,
    ) -> TaskResult<String> {
        self.register_snapshot(chosen, Registration::SelectedImport, display_name)
    }

    fn register_snapshot(
        &self,
        chosen: FileGuard,
        registration: Registration,
        display_name: &str,
    ) -> TaskResult<String> {
        let activity = self.scheduler.register_critical_write()?;
        let result = self.registry.register(
            &self.service,
            &chosen,
            registration,
            display_name,
            &activity,
        );
        activity.complete();
        result
    }

    pub(crate) fn rebind_project_media(
        &self,
        command: &RevisionRequest,
        binding: &ProjectRebind,
    ) -> TaskResult<ProjectView> {
        let entry = self
            .store
            .registered_media_reference(&binding.readonly_ref)?;
        if entry.consumed_task_id.is_some() {
            // The Store first checks request identity and returns the original durable receipt.
            return self
                .service
                .rebind_registered_project_media(command, binding, None);
        }
        if entry.purpose != MediaReferencePurpose::Rebind
            || entry.expires_at_ms <= self.registry.clock.now_ms()
        {
            return Err(unavailable());
        }
        let pinned = self.registry.pin_snapshot(&entry, || Ok(()))?;
        self.service.rebind_registered_project_media(
            command,
            binding,
            Some(&object_key(&pinned.guard)),
        )
    }
}

pub(super) fn object_key(file: &FileGuard) -> String {
    let mut digest = Sha256::new();
    digest.update(b"liveclip-native-file-v1");
    digest.update(file.volume().guid_root().as_os_str().as_encoded_bytes());
    digest.update(file.identity().volume_serial_number.to_le_bytes());
    digest.update(file.identity().file_id);
    format!("{:x}", digest.finalize())
}

fn fingerprint(
    file: &mut impl Read,
    size: u64,
    mut take_bytes: impl FnMut(&[u8]) -> TaskResult<()>,
) -> TaskResult<String> {
    let mut digest = Sha256::new();
    let mut reader = file.take(size.saturating_add(1));
    let mut buffer = vec![0; 256 * 1024];
    let mut total = 0;
    loop {
        let n = reader.read(&mut buffer).map_err(io_error)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > size {
            return Err(unavailable());
        }
        take_bytes(&buffer[..n])?;
        digest.update(&buffer[..n]);
    }
    if total != size {
        return Err(unavailable());
    }
    Ok(format!("{:x}", digest.finalize()))
}

pub(super) fn unavailable() -> TaskError {
    fault(
        ErrorCode::VerificationFailed,
        "liveclip_media_reference_unavailable",
        false,
    )
}

fn io_error(_: impl Sized) -> TaskError {
    storage_error("liveclip_media_snapshot_io")
}

/// A -7 install with no additional legacy media source still has the host registry.
pub(crate) struct NoExternalMedia;
impl MediaReferencePort for NoExternalMedia {
    fn resolve_readonly(&self, _reference: &str) -> TaskResult<PathBuf> {
        Err(unavailable())
    }

    fn hold_export_media(
        &self,
        _request: &ExportMediaReference<'_>,
    ) -> TaskResult<Option<Box<dyn HeldExportMedia>>> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::liveclip_host::{
        LiveclipHost, WallClock,
        resources::ResourceManifest,
        tests::{ports, temp},
    };
    use liveclip_service::{
        LocalMediaEvidence, LocalMediaFormat, TaskKind, TaskService, TaskSubmission,
    };
    use serde_json::json;

    fn host(root: &Path) -> Arc<LiveclipInstance> {
        LiveclipHost::new(
            root.into(),
            root.into(),
            ResourceManifest::default(),
            |_, _, _| Ok(ports(Arc::new(WallClock))),
        )
        .enter()
        .unwrap()
    }

    fn select(host: &LiveclipInstance, path: &Path) -> String {
        host.register_local_media_selection(FileGuard::open(path).unwrap(), "测试录像.mp4")
            .unwrap()
    }

    fn submit(host: &LiveclipInstance, reference: &str) -> String {
        host.submit_local_import(&TaskSubmission {
            request_id: format!("test-{reference}"),
            kind: TaskKind::Import,
            input_version: 1,
            max_attempts: 1,
            input: json!({"media_refs":[reference]}),
        })
        .unwrap()
        .task_id
    }

    // Exercise real publication with synthetic, already-prepared evidence in a disposable host.
    fn publish(host: &LiveclipInstance, reference: &str) -> String {
        let task_id = submit(host, reference);
        let work = host
            .scheduler()
            .dispatch_round(&[TaskKind::Import])
            .unwrap()
            .claims
            .pop()
            .unwrap()
            .unwrap();
        let owner = &work.task.lease.identity;
        assert_eq!(owner.task_id, task_id);
        let item = host
            .service()
            .next_local_media_import(owner)
            .unwrap()
            .unwrap();
        host.service()
            .prepare_local_media_import(
                owner,
                &item.media_id,
                &LocalMediaEvidence {
                    format: LocalMediaFormat::Mp4,
                    duration_ms: 1000,
                    streams: json!([{"index":0,"codec_type":"video"}]),
                    origin: None,
                },
            )
            .unwrap();
        host.run_local_import(work).unwrap().media_ids.remove(0)
    }

    #[test]
    fn self_use_storage_keeps_original_tokens_and_reuses_their_file_ids() {
        verify_self_use_storage("自用版");
    }

    #[test]
    fn embedded_publisher_uses_existing_recording_cache() {
        verify_self_use_storage("自用版-内嵌发布_20261222");
        verify_self_use_storage("自用版-统一转录_20261222");
        verify_self_use_storage("自用版-核心整合_20261222");
        verify_self_use_storage("自用版-后台整合_20261223");
        verify_self_use_storage("自用版-账号登录_20261223");
        verify_self_use_storage("自用版-商品模板_20261223");
        verify_self_use_storage("自用版-商品日检_20261223");
        verify_self_use_storage("自用版-抖店Ego_20261223");
        verify_self_use_storage("自用版-全店商品_20261223");
        verify_self_use_storage("自用版-四店轮巡_20261223");
        verify_self_use_storage("自用版-挂车预览_20261223");
        verify_self_use_storage("自用版-历史风格_20261223");
        verify_self_use_storage("自用版-百条分款_20261223");
        verify_self_use_storage("自用版-口播复核_20261223");
        verify_self_use_storage("自用版-作品核对_20261223");
        verify_self_use_storage("自用版-头像与转录_20261223");
        verify_self_use_storage("自用版-交接核对_20261224");
        verify_self_use_storage("自用版-发布预览_20261224");
    }

    fn verify_self_use_storage(folder: &str) {
        let root = temp();
        let separate = temp();
        let video = separate.path().join("导入.mp4");
        fs::write(&video, b"prior bytes").unwrap();
        let old = host(root.path());
        let first = select(&old, &video);
        let original = publish(&old, &first);
        drop(old);
        let install = separate.path().join("成品").join(folder);
        let cache = separate.path().join("录像库缓存/media");
        fs::create_dir_all(&install).unwrap();
        fs::create_dir_all(&cache).unwrap();
        let app = LiveclipHost::new(
            root.path().into(),
            install,
            ResourceManifest::default(),
            |_, _, _| Ok(ports(Arc::new(WallClock))),
        )
        .enter()
        .unwrap();
        let again = select(&app, &video);
        let second = publish(&app, &again);
        fs::write(&video, b"fresh video input").unwrap();
        let new = select(&app, &video);
        let third = publish(&app, &new);
        let base = app.store.storage_directory();
        let previous =
            FileGuard::open(&base.join("media").join(&first).join("sealed.mp4")).unwrap();
        assert!(previous.same_file(
            &FileGuard::open(&base.join("media").join(&again).join("sealed.mp4")).unwrap()
        ));
        assert!(cache.join(&new).join("sealed.mp4").is_file());
        assert!(!base.join("media").join(&new).exists());
        for (id, key, parent) in [
            (original, first, base),
            (second, again, base),
            (third, new, cache.parent().unwrap()),
        ] {
            let StoredPreviewSource::Ready {
                locator:
                    StoredPreviewLocator::ManagedImport {
                        relative_path,
                        object_key,
                    },
                ..
            } = app.store.preview_media_source(None, &id).unwrap()
            else {
                panic!()
            };
            assert_eq!(app.store.managed_parent(&relative_path), parent);
            let held = app
                .registry
                .pin_managed(&relative_path, Some(&object_key))
                .unwrap();
            assert!(held.path.ends_with(Path::new(&key).join("sealed.mp4")));
        }
        assert_eq!(app.store.managed_parent("media/../x"), base);
        assert_eq!(app.store.managed_parent("recordings/x"), base);
    }

    #[test]
    fn failed_registration_removes_only_private_copy(){
        let root=temp();let external=temp();let app=host(root.path());
        let input=external.path().join("test.mp4");
        fs::write(&input,b"synthetic").unwrap();
        let result=app.register_local_media_selection(FileGuard::open(&input).unwrap(),"synthetic-failed-registration.mp4");
        assert!(result.is_err());
        assert_eq!(fs::read(&input).unwrap(),b"synthetic");
        let dir=app.store.storage_directory().join("media");
        assert_eq!(fs::read_dir(dir).unwrap().filter_map(Result::ok).filter(|e|e.path().join(SOURCE_FILE).exists()).count(),0);
    }
    #[test]
    fn reimport_has_independent_receipts_and_links_only_the_private_snapshot() {
        let root = temp();
        let external = temp();
        let app = host(root.path());
        let input = external.path().join("原录像.mp4");
        let bytes = b"same synthetic video";
        fs::write(&input, bytes).unwrap();
        let first = select(&app, &input);
        let first_id = publish(&app, &first);
        let second = select(&app, &input);
        let second_id = publish(&app, &second);
        assert_ne!(first, second);
        assert_ne!(first_id, second_id);
        let auto = app
            .register_media_reference(
                FileGuard::open(&input).unwrap(),
                MediaReferencePurpose::LocalImport,
                "自动入库.mp4",
            )
            .unwrap();
        let dir = |id: &str| app.store.storage_directory().join("media").join(id);
        let snapshot = FileGuard::open(&dir(&first).join(SOURCE_FILE)).unwrap();
        assert!(!snapshot.same_file(&FileGuard::open(&input).unwrap()));
        assert!(!snapshot.same_file(&FileGuard::open(&dir(&auto).join(SOURCE_FILE)).unwrap()));
        fs::write(&input, b"new user data").unwrap();
        for id in [&first, &second] {
            for name in [SOURCE_FILE, "sealed.mp4"] {
                let file = dir(id).join(name);
                assert!(snapshot.same_file(&FileGuard::open(&file).unwrap()));
                assert_eq!(fs::read(&file).unwrap(), bytes);
            }
        }
    }

    #[test]
    fn reimport_checks_both_bytes_and_file_identity_before_linking() {
        let root = temp();
        let external = temp();
        let app = host(root.path());
        let input = external.path().join("样片.mp4");
        fs::write(&input, b"original").unwrap();
        let first = select(&app, &input);
        app.service().cancel(&submit(&app, &first)).unwrap();
        let path = |id: &str| {
            app.store
                .storage_directory()
                .join("media")
                .join(id)
                .join(SOURCE_FILE)
        };
        let original = path(&first);
        let same = select(&app, &input);
        assert!(
            FileGuard::open(&original)
                .unwrap()
                .same_file(&FileGuard::open(&path(&same)).unwrap())
        );

        // Same size, different selection. Unconsumed picker entries are not candidates.
        fs::write(&input, b"changed!").unwrap();
        let different = select(&app, &input);
        assert_eq!(fs::read(path(&different)).unwrap(), b"changed!");
        assert_eq!(fs::read(&original).unwrap(), b"original");

        // Corrupt the private test fixture without changing its object identity or size.
        fs::write(&input, b"original").unwrap();
        fs::write(&original, b"damaged!").unwrap();
        let recovered = select(&app, &input);
        assert_eq!(fs::read(path(&recovered)).unwrap(), b"original");
        assert_eq!(fs::read(&original).unwrap(), b"damaged!");

        // The other hard link keeps the old FileId alive while replacing this fixture.
        assert!(original.starts_with(root.path()));
        fs::remove_file(&original).unwrap();
        fs::write(&original, b"original").unwrap();
        let replaced = select(&app, &input);
        assert!(
            !FileGuard::open(&original)
                .unwrap()
                .same_file(&FileGuard::open(&path(&replaced)).unwrap())
        );
    }
}
