use super::*;
use liveclip_service::{
    Checkpoint, ExportCleanupPermit, ExportReceipt, ExportScratch, ExportScratchAllocation,
    ExportScratchGuard, ExportScratchRecord, IntentState, PreviousOwnerStatus,
    PublishedExportScratch, TaskState,
};
use media_process::{
    PublicationParent, WriterIdentity, check_publication_streams, guarded_directory_path,
    open_exclusive_export_lock, publication_child_name, rename_export_directory,
};
use std::{ffi::OsStr, path::PathBuf};

#[derive(Serialize, Deserialize)]
struct Registration {
    export_id: String,
    plan_sha256: String,
    object: Identity,
    volume_path: PathBuf,
    path_sha256: String,
}

pub(super) struct ScratchGuard {
    directories: ExportDirectories,
    export_id: String,
    parent: PublicationParent,
    active: Arc<Mutex<ActiveScratch>>,
    _lock: File,
}

impl ExportDirectories {
    pub(super) fn acquire_scratch(&self, export_id: &str) -> TaskResult<ScratchGuard> {
        checked_key(export_id)?;
        let name = format!("export-{export_id}");
        let root = fixed_child(&self.0.scratch, &name)?;
        let path = guarded_directory_path(&root).map_err(storage)?;
        let lock =
            open_exclusive_export_lock(&root, OsStr::new("scratch.lock")).map_err(storage)?;
        let parent = PublicationParent::open(&path).map_err(storage)?;
        let active = Arc::new(Mutex::new(ActiveScratch::default()));
        let mut registry = locked(&self.0.active)?;
        registry.retain(|_, value| value.strong_count() != 0);
        registry.insert(export_id.into(), Arc::downgrade(&active));
        Ok(ScratchGuard {
            directories: self.clone(),
            export_id: export_id.into(),
            parent,
            _lock: lock,
            active,
        })
    }

    /// The host supplies a known task ID from the published ledger. No filesystem discovery.
    pub(crate) fn sweep_published_scratch(&self, task_id: &str) -> TaskResult<bool> {
        let Some(record) = self.0.store.published_export_scratch(task_id)? else {
            return Ok(false);
        };
        let guard = self.acquire_scratch(&record.export_id)?;
        let Some(current) = self.0.store.published_export_scratch(task_id)? else {
            return Ok(false);
        };
        if record.scratch != current.scratch || record.export_id != current.export_id {
            return Err(error(
                ErrorCode::InsufficientEvidence,
                "published scratch registration changed",
            ));
        }
        let receipt = self.0.store.export_receipt(task_id)?;
        guard.remove_registered(&record, &receipt.plan_sha256, None)
    }
}

impl ScratchGuard {
    fn receipt(&self, owner: &TaskFence) -> TaskResult<ExportReceipt> {
        let state = &self.directories.0;
        state.store.validate_worker(owner, state.clock.now_ms())?;
        self.export_receipt(owner)
    }

    fn export_receipt(&self, owner: &TaskFence) -> TaskResult<ExportReceipt> {
        let receipt = self.directories.0.store.export_receipt(&owner.task_id)?;
        if receipt.export_id != self.export_id {
            return Err(error(
                ErrorCode::InvalidInput,
                "export scratch belongs to another export",
            ));
        }
        Ok(receipt)
    }

    fn registration(&self, key: &str, plan_sha256: &str) -> TaskResult<Registration> {
        checked_key(key)?;
        let allocation: Registration =
            required_record(&self.directories.0.ledger, &format!("scratch-{key}.json"))?;
        if allocation.export_id != self.export_id || allocation.plan_sha256 != plan_sha256 {
            return Err(error(
                ErrorCode::VerificationFailed,
                "export scratch allocation does not match",
            ));
        }
        Ok(allocation)
    }

    fn equal_registration(
        allocation: &Registration,
        expected: &ExportScratchRecord,
    ) -> TaskResult<()> {
        if allocation.path_sha256 != expected.path_sha256 {
            return Err(error(
                ErrorCode::VerificationFailed,
                "export scratch path registration changed",
            ));
        }
        Ok(())
    }

    fn quarantined(&self, key: &str, allocation: &Registration) -> TaskResult<bool> {
        let stored: Option<Identity> = read_record(
            &self.directories.0.ledger,
            &format!("quarantine-{key}.json"),
        )?;
        match stored {
            None => Ok(false),
            Some(id) if id == allocation.object => Ok(true),
            Some(_) => Err(error(
                ErrorCode::VerificationFailed,
                "scratch quarantine evidence differs",
            )),
        }
    }

    fn open_generation(
        &self,
        key: &str,
        allocation: &Registration,
        retired: bool,
    ) -> TaskResult<Option<DirectoryGuard>> {
        let name = if retired {
            retired_name(key)
        } else {
            generation_name(key)
        };
        let parent = self.parent.directory().map_err(storage)?;
        let directory = match parent.open_child_directory(Path::new(&name)) {
            Ok(directory) => directory,
            Err(failure) => {
                let failure = storage(failure);
                return if failure.code == ErrorCode::NotFound {
                    Ok(None)
                } else {
                    Err(failure)
                };
            }
        };
        if Identity::from(directory.identity()) != allocation.object
            || directory.volume().guid_root() != allocation.volume_path
            || (!retired && allocation.path_sha256 != path_hash(&directory)?)
        {
            return Err(error(
                ErrorCode::VerificationFailed,
                "export scratch directory changed",
            ));
        }
        check_publication_streams(directory.file(), true).map_err(storage)?;
        Ok(Some(directory))
    }

    fn bind(
        &self,
        key: &str,
        directory: DirectoryGuard,
        owner: &TaskFence,
        resume: bool,
    ) -> TaskResult<ExportScratchAllocation> {
        let path = guarded_directory_path(&directory).map_err(storage)?;
        let mut state = locked(&self.active)?;
        if state.owner.is_some() {
            return Err(error(
                ErrorCode::StorageBusy,
                "export scratch is already allocated by this guard",
            ));
        }
        state.owner = Some(owner.clone());
        state.directory = Some((key.into(), directory));
        let output = ExportScratch {
            key: key.into(),
            directory: path,
        };
        Ok(if resume {
            ExportScratchAllocation::Resume(output)
        } else {
            ExportScratchAllocation::Fresh(output)
        })
    }

    fn published(
        &self,
        permit: &ExportCleanupPermit,
    ) -> TaskResult<(PublishedExportScratch, ExportReceipt)> {
        let registered = permit.registration();
        let state = &self.directories.0;
        let receipt = self.export_receipt(&registered.scratch.owner)?;
        let current = state
            .store
            .published_export_scratch(&registered.scratch.owner.task_id)?
            .ok_or_else(|| {
                error(
                    ErrorCode::InsufficientEvidence,
                    "export has no settled scratch evidence",
                )
            })?;
        if current.export_id != self.export_id
            || current.export_id != registered.export_id
            || current.scratch != registered.scratch
        {
            return Err(error(
                ErrorCode::VerificationFailed,
                "export cleanup belongs to another scratch generation",
            ));
        }
        Ok((current, receipt))
    }

    fn remove_registered(
        &self,
        published: &PublishedExportScratch,
        plan_sha256: &str,
        permit: Option<&ExportCleanupPermit>,
    ) -> TaskResult<bool> {
        let key = &published.scratch.key;
        let allocation = self.registration(key, plan_sha256)?;
        Self::equal_registration(&allocation, &published.scratch)?;
        let mut active = locked(&self.active)?;
        if active
            .owner
            .as_ref()
            .is_some_and(|owner| owner != &published.scratch.owner)
            || active
                .directory
                .as_ref()
                .is_some_and(|(active_key, _)| active_key != key)
        {
            return Err(error(
                ErrorCode::StorageBusy,
                "scratch has another active writer",
            ));
        }
        if self.previous_owner_status(&published.scratch.owner)? != PreviousOwnerStatus::Reclaimed {
            return Err(error(
                ErrorCode::WriterUnverified,
                "scratch writer reclamation is unverified",
            ));
        }
        if let Some(permit) = permit {
            permit.consume(&self.export_id, key, &published.scratch.owner)?;
        }
        let generation = self.open_generation(key, &allocation, false)?;
        let retired = self.open_generation(key, &allocation, true)?;
        let directory = match (generation, retired) {
            (Some(generation), None) => {
                let names = cleanup_entries(&generation)?;
                drop(generation);
                active.directory.take();
                let retired = rename_export_directory(
                    &self.parent,
                    OsStr::new(&generation_name(key)),
                    allocation.object.into(),
                    &self.parent,
                    OsStr::new(&retired_name(key)),
                )
                .map_err(storage)?;
                remove_entries(&retired, &names)?;
                retired
            }
            (None, Some(retired)) => {
                let names = cleanup_entries(&retired)?;
                remove_entries(&retired, &names)?;
                retired
            }
            (None, None) => return Ok(false),
            (Some(_), Some(_)) => {
                return Err(error(
                    ErrorCode::VerificationFailed,
                    "ambiguous scratch retirement",
                ));
            }
        };
        let path = guarded_directory_path(&directory).map_err(storage)?;
        drop(directory);
        fs::remove_dir(path).map_err(io_error)?;
        Ok(true)
    }
}

impl ExportScratchGuard for ScratchGuard {
    fn previous_owner_status(&self, prior: &TaskFence) -> TaskResult<PreviousOwnerStatus> {
        self.export_receipt(prior)?;
        if let Some(resolve) = &self.directories.1 {
            return resolve(&self.export_id, prior);
        }
        let scope = (self.directories.0.writer_scope)(&self.export_id)?;
        let Some(guard) = scope.try_acquire().map_err(io_error)? else {
            return Ok(PreviousOwnerStatus::Active);
        };
        Ok(
            match guard.previous_owner_status(&WriterIdentity {
                task_id: prior.task_id.clone(),
                owner_id: prior.owner_id.clone(),
                generation: prior.generation,
                fence: prior.fence.clone(),
            }) {
                WriterStatus::Active(_) => PreviousOwnerStatus::Active,
                WriterStatus::Reclaimed(_) => PreviousOwnerStatus::Reclaimed,
                WriterStatus::Unverified => PreviousOwnerStatus::Unverified,
            },
        )
    }

    fn allocate(
        &self,
        owner: &TaskFence,
        recorded: Option<&ExportScratchRecord>,
        checkpoint: Option<&Checkpoint>,
    ) -> TaskResult<ExportScratchAllocation> {
        let receipt = self.receipt(owner)?;
        let store = &self.directories.0.store;
        if store.export_intent(&owner.task_id)?.is_some() {
            return Err(error(
                ErrorCode::StorageBusy,
                "pending export publication requires recovery first",
            ));
        }
        if store.task(&owner.task_id)?.checkpoint.as_ref() != checkpoint {
            return Err(error(
                ErrorCode::InvalidInput,
                "invalid recorded export checkpoint",
            ));
        }
        if let Some(checkpoint) = checkpoint {
            let approved = store.approved_plan(&receipt.review_id, receipt.review_revision)?;
            let position = &checkpoint.position;
            if checkpoint.version != 1
                || position.as_object().is_none_or(|keys| keys.len() != 4)
                || position["export_id"].as_str() != Some(&receipt.export_id)
                || position["plan_sha256"].as_str() != Some(&receipt.plan_sha256)
                || position["strategy"].as_u64() != Some(1)
                || position["next_segment"].as_u64().is_none_or(|next| {
                    approved.plan["segments"]
                        .as_array()
                        .is_none_or(|segments| next > segments.len() as u64)
                })
            {
                return Err(error(
                    ErrorCode::InvalidInput,
                    "invalid export scratch checkpoint",
                ));
            }
        }
        if let Some(recorded) = recorded {
            if self.previous_owner_status(&recorded.owner)? != PreviousOwnerStatus::Reclaimed {
                return Err(error(
                    ErrorCode::WriterUnverified,
                    "previous export Job is unverified",
                ));
            }
            let registration = self.registration(&recorded.key, &receipt.plan_sha256)?;
            Self::equal_registration(&registration, recorded)?;
            if checkpoint.is_some() && !self.quarantined(&recorded.key, &registration)? {
                let directory = self
                    .open_generation(&recorded.key, &registration, false)?
                    .ok_or_else(|| {
                        error(
                            ErrorCode::VerificationFailed,
                            "registered export scratch is missing",
                        )
                    })?;
                return self.bind(&recorded.key, directory, owner, true);
            }
        } else if checkpoint.is_some() {
            return Err(error(
                ErrorCode::InvalidInput,
                "checkpoint has no export scratch registration",
            ));
        }
        let key = opaque();
        let name = generation_name(&key);
        let path = self.parent.path().map_err(storage)?.join(&name);
        fs::create_dir(&path).map_err(io_error)?;
        let directory = self
            .parent
            .directory()
            .map_err(storage)?
            .open_child_directory(Path::new(&name))
            .map_err(storage)?;
        let allocation = Registration {
            export_id: self.export_id.clone(),
            plan_sha256: receipt.plan_sha256,
            object: directory.identity().into(),
            volume_path: directory.volume().guid_root().into(),
            path_sha256: path_hash(&directory)?,
        };
        record(
            &self.directories.0.ledger,
            &format!("scratch-{key}.json"),
            &allocation,
        )?;
        self.bind(&key, directory, owner, false)
    }

    fn retain(&self, owner: &TaskFence, scratch: &ExportScratch) -> TaskResult<()> {
        let receipt = self.receipt(owner)?;
        let registered = self.registration(&scratch.key, &receipt.plan_sha256)?;
        let directory = self
            .open_generation(&scratch.key, &registered, false)?
            .ok_or_else(|| error(ErrorCode::VerificationFailed, "export scratch is absent"))?;
        if guarded_directory_path(&directory).map_err(storage)? != scratch.directory {
            return Err(error(
                ErrorCode::VerificationFailed,
                "export scratch path differs",
            ));
        }
        Ok(())
    }

    fn reclaim(&self, owner: &TaskFence, directory: &ExportScratch) -> TaskResult<()> {
        self.quarantine(owner, &directory.key)
    }

    fn quarantine(&self, owner: &TaskFence, key: &str) -> TaskResult<()> {
        let receipt = self.receipt(owner)?;
        let state = &self.directories.0;
        if state
            .store
            .export_intent(&owner.task_id)?
            .is_some_and(|intent| intent.state == IntentState::Prepared)
        {
            return Err(error(
                ErrorCode::StorageBusy,
                "pending publication retains scratch",
            ));
        }
        let allocation = self.registration(key, &receipt.plan_sha256)?;
        if self.quarantined(key, &allocation)? {
            return Ok(());
        }
        record(
            &state.ledger,
            &format!("quarantine-{key}.json"),
            &allocation.object,
        )
    }

    fn supports_settled_reclaim(&self) -> TaskResult<()> {
        Ok(())
    }

    fn reopen_settled(&self, permit: &ExportCleanupPermit) -> TaskResult<ExportScratch> {
        let (registration, receipt) = self.published(permit)?;
        let key = registration.scratch.key;
        self.registration(&key, &receipt.plan_sha256)?;
        Ok(ExportScratch {
            directory: self
                .parent
                .path()
                .map_err(storage)?
                .join(generation_name(&key)),
            key,
        })
    }

    fn reclaim_settled(
        &self,
        permit: &ExportCleanupPermit,
        directory: &ExportScratch,
    ) -> TaskResult<()> {
        let (published, receipt) = self.published(permit)?;
        if directory.key != published.scratch.key
            || directory.directory
                != self
                    .parent
                    .path()
                    .map_err(storage)?
                    .join(generation_name(&directory.key))
        {
            return Err(error(
                ErrorCode::InvalidInput,
                "export cleanup target does not match",
            ));
        }
        let task = self.directories.0.store.task(&receipt.task_id)?;
        if task.state != TaskState::Succeeded {
            return Err(error(
                ErrorCode::InsufficientEvidence,
                "export cleanup requires a settled task",
            ));
        }
        super::publish::publication_hook("after-settle");
        self.remove_registered(&published, &receipt.plan_sha256, Some(permit))?;
        Ok(())
    }
}

fn path_hash(directory: &DirectoryGuard) -> TaskResult<String> {
    let path = guarded_directory_path(directory).map_err(storage)?;
    let canonical = fs::canonicalize(path).map_err(io_error)?;
    Ok(digest(canonical.as_os_str().as_encoded_bytes()))
}

fn generation_name(key: &str) -> String {
    format!("generation-{key}")
}

fn retired_name(key: &str) -> String {
    format!("retired-{key}")
}

fn cleanup_entries(
    directory: &DirectoryGuard,
) -> TaskResult<Vec<(std::ffi::OsString, FileIdentity)>> {
    let path = guarded_directory_path(directory).map_err(storage)?;
    let mut names = Vec::new();
    for entry in fs::read_dir(path).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let name = entry.file_name();
        publication_child_name(&name).map_err(storage)?;
        let file = directory.open_file(Path::new(&name)).map_err(storage)?;
        if file
            .file()
            .metadata()
            .map_err(io_error)?
            .permissions()
            .readonly()
        {
            return Err(error(
                ErrorCode::StorageUnavailable,
                "scratch cleanup encountered a read-only file",
            ));
        }
        check_publication_streams(file.file(), false).map_err(storage)?;
        let id = file.identity();
        drop(file);
        media_process::probe_export_file_removal(directory, &name, id).map_err(storage)?;
        names.push((name, id));
    }
    Ok(names)
}

fn remove_entries(
    directory: &DirectoryGuard,
    names: &[(std::ffi::OsString, FileIdentity)],
) -> TaskResult<()> {
    let path = guarded_directory_path(directory).map_err(storage)?;
    for (name, expected) in names {
        media_process::probe_export_file_removal(directory, name, *expected).map_err(storage)?;
        fs::remove_file(path.join(name)).map_err(io_error)?;
    }
    Ok(())
}
