use super::*;
use std::sync::Mutex;

#[derive(Clone, Copy)]
enum RenameMode {
    Normal,
    Foreign,
    DiskFull,
    Busy,
}

struct Directories {
    root: PathBuf,
    capacity: ExportAvailableSpace,
    rename: RenameMode,
    prove_rename: AtomicBool,
    committed_intent: Mutex<Option<String>>,
    on_verified: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    slots: AtomicUsize,
    scratch_held: Arc<AtomicBool>,
    prior: Arc<AtomicU8>,
    wrong_resume_path: Arc<AtomicBool>,
    publish_calls: AtomicUsize,
    retained: Arc<AtomicUsize>,
}

impl Directories {
    fn new(root: PathBuf) -> Self {
        Self {
            root,
            capacity: ExportAvailableSpace {
                scratch_bytes: 200,
                staging_bytes: 200,
                shared_volume: true,
            },
            rename: RenameMode::Normal,
            prove_rename: AtomicBool::new(true),
            committed_intent: Mutex::new(None),
            on_verified: Mutex::new(None),
            slots: AtomicUsize::new(0),
            scratch_held: Arc::new(AtomicBool::new(false)),
            prior: Arc::new(AtomicU8::new(2)),
            wrong_resume_path: Arc::new(AtomicBool::new(false)),
            publish_calls: AtomicUsize::new(0),
            retained: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl ExportDirectoryPort for Directories {
    fn allocate_staging(&self, _: &str, _: &str) -> TaskResult<(String, PathBuf)> {
        let key = format!("stage-{}", self.slots.fetch_add(1, Ordering::SeqCst));
        let directory = self.root.join(&key);
        fs::create_dir(&directory).unwrap();
        Ok((key, directory))
    }

    fn verify_staging(
        &self,
        key: &str,
        items: &[CheckedExportItem],
    ) -> TaskResult<FileFingerprint> {
        if let Some(action) = self.on_verified.lock().unwrap().take() {
            action();
        }
        let directory = self.root.join(key);
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 3);
        Ok(TestDirectories::fingerprint(&directory, items))
    }

    fn final_fingerprint(
        &self,
        publication: &ExportPublication,
    ) -> TaskResult<Option<FileFingerprint>> {
        let dir = self.root.join(&publication.destination_key);
        Ok(dir
            .is_dir()
            .then(|| TestDirectories::fingerprint(&dir, &publication.items)))
    }

    fn publish_no_replace(&self, publication: &ExportPublication) -> TaskResult<()> {
        let directory = self.root.join(&publication.destination_key);
        assert!(!directory.exists());
        fs::rename(self.root.join(&publication.staging_key), directory).unwrap();
        Ok(())
    }

    fn acquire_export_scratch(&self, export_id: &str) -> TaskResult<Box<dyn ExportScratchGuard>> {
        assert!(!self.scratch_held.swap(true, Ordering::SeqCst));
        Ok(Box::new(Scratch {
            root: self.root.join(export_id),
            held: self.scratch_held.clone(),
            prior: self.prior.clone(),
            wrong_resume_path: self.wrong_resume_path.clone(),
            retained: self.retained.clone(),
        }))
    }

    fn available_export_space(
        &self,
        scratch: &Path,
        staging: &Path,
    ) -> TaskResult<ExportAvailableSpace> {
        assert!(scratch.is_dir() && staging.is_dir() && scratch != staging);
        Ok(self.capacity)
    }

    fn publish_export_intent(
        &self,
        intent_id: &str,
        publication: &ExportPublication,
    ) -> TaskResult<()> {
        self.publish_calls.fetch_add(1, Ordering::SeqCst);
        match self.rename {
            RenameMode::Normal => {
                self.publish_no_replace(publication)?;
                *self.committed_intent.lock().unwrap() = Some(intent_id.into());
                Ok(())
            }
            RenameMode::Foreign => {
                let destination = self.root.join(&publication.destination_key);
                fs::create_dir(&destination).unwrap();
                for item in &publication.items {
                    fs::copy(
                        self.root
                            .join(&publication.staging_key)
                            .join(&item.relative_path),
                        destination.join(&item.relative_path),
                    )
                    .unwrap();
                }
                Err(problem(ErrorCode::PublicationConflict))
            }
            RenameMode::DiskFull => Err(problem(ErrorCode::DiskFull)),
            RenameMode::Busy => Err(problem(ErrorCode::StorageBusy)),
        }
    }

    fn export_publication_evidence(
        &self,
        intent_id: &str,
        publication: &ExportPublication,
    ) -> TaskResult<ExportPublicationEvidence> {
        if !self.prove_rename.load(Ordering::SeqCst) {
            return Err(problem(ErrorCode::CapabilityUnavailable));
        }
        Ok(match self.rename {
            RenameMode::Normal
                if self.committed_intent.lock().unwrap().as_deref() == Some(intent_id) =>
            {
                ExportPublicationEvidence::Published(self.final_fingerprint(publication)?.unwrap())
            }
            RenameMode::Normal => ExportPublicationEvidence::Unknown,
            RenameMode::Foreign => ExportPublicationEvidence::ForeignDestination,
            RenameMode::DiskFull | RenameMode::Busy => ExportPublicationEvidence::NotRenamed,
        })
    }
}

struct Scratch {
    root: PathBuf,
    held: Arc<AtomicBool>,
    prior: Arc<AtomicU8>,
    wrong_resume_path: Arc<AtomicBool>,
    retained: Arc<AtomicUsize>,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        assert!(self.held.swap(false, Ordering::SeqCst));
    }
}

impl ExportScratchGuard for Scratch {
    fn previous_owner_status(&self, _: &TaskFence) -> TaskResult<PreviousOwnerStatus> {
        Ok(match self.prior.load(Ordering::SeqCst) {
            1 => PreviousOwnerStatus::Active,
            2 => PreviousOwnerStatus::Reclaimed,
            _ => PreviousOwnerStatus::Unverified,
        })
    }

    fn allocate(
        &self,
        owner: &TaskFence,
        previous: Option<&ExportScratchRecord>,
        checkpoint: Option<&Checkpoint>,
    ) -> TaskResult<ExportScratchAllocation> {
        if let (Some(prior), Some(_)) = (previous, checkpoint) {
            let directory = if self.wrong_resume_path.load(Ordering::SeqCst) {
                let wrong = self.root.join("unregistered");
                fs::create_dir_all(&wrong).unwrap();
                wrong
            } else {
                self.root.join(&prior.key)
            };
            Ok(ExportScratchAllocation::Resume(ExportScratch {
                key: prior.key.clone(),
                directory,
            }))
        } else {
            let key = format!("epoch-{}", owner.generation);
            let directory = self.root.join(&key);
            fs::create_dir_all(&directory).unwrap();
            Ok(ExportScratchAllocation::Fresh(ExportScratch {
                key,
                directory,
            }))
        }
    }

    fn retain(&self, _: &TaskFence, directory: &ExportScratch) -> TaskResult<()> {
        assert!(directory.directory.is_dir());
        self.retained.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn reclaim(&self, _: &TaskFence, directory: &ExportScratch) -> TaskResult<()> {
        assert!(directory.directory.is_dir());
        Ok(())
    }

    fn quarantine(&self, _: &TaskFence, key: &str) -> TaskResult<()> {
        assert!(valid_export_scratch_key(key));
        Ok(())
    }
}

struct Setup {
    fixture: Fixture,
    service: Arc<LiveclipService>,
    directories: Arc<Directories>,
    identity: TaskFence,
    project: String,
    review: String,
}

impl Setup {
    fn new(configure: impl FnOnce(&mut Directories)) -> Self {
        let mut f = ExportFixture::new(false);
        let mut directories = Directories::new(f.fixture.root.path().to_path_buf());
        configure(&mut directories);
        let directories = Arc::new(directories);
        f.service = f.service.with_export_directories(directories.clone());
        f.service.revise(&f.approve).unwrap();
        let identity = f.reserve();
        Self {
            fixture: f.fixture,
            service: Arc::new(f.service),
            directories,
            identity,
            project: f.project.project_id,
            review: f.draft.review_id,
        }
    }

    fn run(&self, adapter: &dyn ExportPort) -> TaskResult<ExportRunOutcome> {
        self.run_as(&self.identity, adapter)
    }

    fn run_as(
        &self,
        identity: &TaskFence,
        adapter: &dyn ExportPort,
    ) -> TaskResult<ExportRunOutcome> {
        self.service
            .run_export_with_context(identity, &self.project, adapter, LEASE)
    }

    fn store(&self) -> LiveclipStore {
        self.fixture.store()
    }

    fn receipt(&self) -> ExportReceipt {
        self.service.export_receipt(&self.identity.task_id).unwrap()
    }

    fn task(&self) -> TaskView {
        self.service.task(&self.identity.task_id).unwrap()
    }
}

fn problem(code: ErrorCode) -> TaskError {
    TaskError {
        code,
        message: "private adapter diagnostic".into(),
        retryable: false,
        retry_at_ms: None,
    }
}

struct Adapter<F>(F);
impl<F> ExportPort for Adapter<F>
where
    F: Fn(&FrozenExportInput, &ExportStaging, &ExportStageContext<'_>) -> ExportStageOutcome
        + Send
        + Sync,
{
    fn estimate_export_space(&self, _: &FrozenExportInput) -> TaskResult<ExportSpaceEstimate> {
        Ok(ExportSpaceEstimate {
            scratch_bytes: 60,
            staging_bytes: 70,
        })
    }

    fn stage_with_context(
        &self,
        input: &FrozenExportInput,
        staging: &ExportStaging,
        context: &ExportStageContext<'_>,
    ) -> ExportStageOutcome {
        (self.0)(input, staging, context)
    }
}

fn ready(
    input: &FrozenExportInput,
    staging: &ExportStaging,
    context: &ExportStageContext<'_>,
) -> ExportStageOutcome {
    ExportStageOutcome::Ready(
        TestExporter
            .stage(&input.approved, staging, context.control)
            .unwrap(),
    )
}

fn unreachable_stage(
    _: &FrozenExportInput,
    _: &ExportStaging,
    _: &ExportStageContext<'_>,
) -> ExportStageOutcome {
    panic!("export must stop before entering the adapter")
}

#[test]
fn bridge_uses_legacy_stage_and_default_old_stage_has_stable_error() {
    struct Empty;
    impl ExportPort for Empty {}

    let f = Setup::new(|_| {});
    let input = f
        .service
        .frozen_export_input(&f.identity, &f.project)
        .unwrap();
    let receipt = f.receipt();
    let (key, staging_dir) = f
        .directories
        .allocate_staging(&receipt.export_id, "destination")
        .unwrap();
    let staging = ExportStaging {
        export_id: receipt.export_id.clone(),
        staging_dir,
    };
    let scratch = ExportScratch {
        key,
        directory: f.fixture.root.path().to_path_buf(),
    };
    struct Control;
    impl JobControl for Control {
        fn heartbeat(&self) -> TaskResult<()> {
            Ok(())
        }
        fn checkpoint(&self, _: &Checkpoint) -> TaskResult<CheckpointDecision> {
            Ok(CheckpointDecision::Continue)
        }
    }
    let context = ExportStageContext {
        scratch: &scratch,
        checkpoint: None,
        capacity: f.directories.capacity,
        control: &Control,
    };
    assert!(
        matches!(TestExporter.stage_with_context(&input, &staging, &context), ExportStageOutcome::Ready(items) if items.len() == 3)
    );
    assert_eq!(
        Empty
            .stage(&input.approved, &staging, &Control)
            .unwrap_err()
            .code,
        ErrorCode::CapabilityUnavailable
    );
    assert!(
        matches!(Empty.stage_with_context(&input, &staging, &context), ExportStageOutcome::Failed { error, items } if error.code == ErrorCode::CapabilityUnavailable && items.is_empty())
    );
}

#[test]
fn suspended_cancel_yield_and_drain_settle_and_continue_is_invalid() {
    for (decision, state, event_kind) in [
        (
            CheckpointDecision::Cancel,
            TaskState::Cancelled,
            "cancelled",
        ),
        (CheckpointDecision::Yield, TaskState::Queued, "queued"),
        (CheckpointDecision::Drain, TaskState::Paused, "paused"),
        (CheckpointDecision::Continue, TaskState::Failed, "failed"),
    ] {
        let f = Setup::new(|_| {});
        let result = f.run(&Adapter(
            move |_: &FrozenExportInput, _: &ExportStaging, _: &ExportStageContext<'_>| {
                ExportStageOutcome::Suspended(decision)
            },
        ));
        if decision == CheckpointDecision::Continue {
            assert_eq!(result.unwrap_err().code, ErrorCode::InvalidInput);
        } else {
            assert_eq!(result.unwrap(), ExportRunOutcome::Suspended(decision));
        }
        assert_eq!(f.task().state, state);
        let store = f.store();
        let cursor = EventCursor {
            sequence: 0,
            ..store.snapshot().unwrap().cursor
        };
        let EventRead::Page(page) = store.events(&cursor, 1000).unwrap() else {
            panic!("missing events")
        };
        assert!(
            page.events
                .iter()
                .any(|event| event.job_id == f.identity.task_id
                    && event.kind == "task_state"
                    && event.payload["state"] == event_kind)
        );
        assert!(store.export_intent(&f.identity.task_id).unwrap().is_none());
    }
}

#[test]
fn both_cancellations_and_drain_win_after_ready_before_intent() {
    for request in ["task", "management", "drain"] {
        let f = Setup::new(|_| {});
        let service = f.service.clone();
        let task_id = f.identity.task_id.clone();
        *f.directories.on_verified.lock().unwrap() = Some(Box::new(move || match request {
            "task" => {
                service.cancel(&task_id).unwrap();
            }
            "management" => {
                let revision = service.task(&task_id).unwrap().revision;
                service
                    .cancel_checked(&rev("cancel-checked", revision), &task_id)
                    .unwrap();
            }
            _ => {
                service.begin_drain().unwrap();
            }
        }));
        let (decision, state) = if request == "drain" {
            (CheckpointDecision::Drain, TaskState::Paused)
        } else {
            (CheckpointDecision::Cancel, TaskState::Cancelled)
        };
        assert_eq!(
            f.run(&Adapter(ready)).unwrap(),
            ExportRunOutcome::Suspended(decision)
        );
        assert_eq!(f.task().state, state);
        assert_eq!(f.directories.publish_calls.load(Ordering::SeqCst), 0);
        assert!(
            f.store()
                .export_intent(&f.identity.task_id)
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn stale_fence_cannot_replace_items_or_finish() {
    let f = Setup::new(|_| {});
    let interrupted = Adapter(
        |input: &FrozenExportInput, staging: &ExportStaging, context: &ExportStageContext<'_>| {
            let staged = ready(input, staging, context);
            f.fixture.expire();
            staged
        },
    );
    assert_eq!(
        f.run(&interrupted).unwrap_err().code,
        ErrorCode::LeaseExpired
    );
    assert!(f.receipt().items.iter().all(|item| item.state == "pending"));
    assert_eq!(f.task().state, TaskState::Running);
    f.service.recover_non_capture_expired().unwrap();
    let current = f
        .service
        .claim("next", LEASE)
        .unwrap()
        .unwrap()
        .lease
        .identity;
    let store = f.store();
    let before = store.snapshot().unwrap().cursor;
    let record = store
        .export_execution_state(&current, &f.project, f.fixture.clock.now_ms())
        .unwrap()
        .scratch
        .unwrap();
    assert_eq!(
        store
            .begin_export_attempt(&f.identity, &record, true, f.fixture.clock.now_ms())
            .unwrap_err()
            .code,
        ErrorCode::StaleFence
    );
    assert_eq!(
        store
            .complete_unpublished_export(
                &f.identity,
                &[ExportFileResult::Failed {
                    kind: "video".into(),
                    error: problem(ErrorCode::VerificationFailed)
                }],
                WorkCompletion::Failed,
                Some(&problem(ErrorCode::VerificationFailed)),
                false,
                f.fixture.clock.now_ms(),
            )
            .unwrap_err()
            .code,
        ErrorCode::StaleFence
    );
    assert_eq!(store.snapshot().unwrap().cursor, before);
    assert!(f.receipt().items.iter().all(|item| item.state == "pending"));
    assert_eq!(f.task().state, TaskState::Running);
}

fn retain_prefix(f: &Setup) -> TaskFence {
    let first = Adapter(
        |input: &FrozenExportInput, staging: &ExportStaging, context: &ExportStageContext<'_>| {
            assert!(context.checkpoint.is_none());
            fs::write(
                context.scratch.directory.join("segment-0"),
                b"verified prefix",
            )
            .unwrap();
            let mut progress = Checkpoint {
                version: 1,
                position: json!({"strategy":1,"export_id":staging.export_id,
                "plan_sha256":input.approved.plan_sha256,"next_segment":1}),
            };
            progress.position["path"] = json!("private value");
            assert_eq!(
                context.control.checkpoint(&progress).unwrap_err().code,
                ErrorCode::InvalidInput
            );
            progress.position.as_object_mut().unwrap().remove("path");
            assert_eq!(
                context.control.checkpoint(&progress).unwrap(),
                CheckpointDecision::Continue
            );
            ExportStageOutcome::Suspended(CheckpointDecision::Yield)
        },
    );
    assert_eq!(
        f.run(&first).unwrap(),
        ExportRunOutcome::Suspended(CheckpointDecision::Yield)
    );
    let claim = f.service.claim("resumed", LEASE).unwrap().unwrap();
    assert_eq!(claim.checkpoint.unwrap().position["next_segment"], 1);
    assert_eq!(f.directories.retained.load(Ordering::SeqCst), 1);
    claim.lease.identity
}

#[test]
fn scratch_takeover_requires_reclaimed_job_and_exact_registered_directory() {
    let f = Setup::new(|_| {});
    let resumed = retain_prefix(&f);
    for status in [1, 0] {
        f.directories.prior.store(status, Ordering::SeqCst);
        assert_eq!(
            f.run_as(&resumed, &Adapter(unreachable_stage))
                .unwrap_err()
                .code,
            ErrorCode::WriterUnverified
        );
        assert_eq!(f.task().state, TaskState::Running);
    }
    f.directories.prior.store(2, Ordering::SeqCst);
    f.directories
        .wrong_resume_path
        .store(true, Ordering::SeqCst);
    assert_eq!(
        f.run_as(&resumed, &Adapter(unreachable_stage))
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(f.task().state, TaskState::Failed);
    assert_eq!(f.directories.publish_calls.load(Ordering::SeqCst), 0);
}

#[test]
fn resumes_only_the_verified_prefix_and_publishes_staging_alone() {
    let f = Setup::new(|_| {});
    let resumed = retain_prefix(&f);
    let renderer = Adapter(
        |input: &FrozenExportInput, staging: &ExportStaging, context: &ExportStageContext<'_>| {
            let checkpoint = context.checkpoint.unwrap();
            assert_eq!(checkpoint.position["next_segment"], 1);
            assert_eq!(
                checkpoint.position["plan_sha256"],
                input.approved.plan_sha256
            );
            assert_eq!(
                fs::read(context.scratch.directory.join("segment-0")).unwrap(),
                b"verified prefix"
            );
            ready(input, staging, context)
        },
    );
    let ExportRunOutcome::Published(receipt) = f.run_as(&resumed, &renderer).unwrap() else {
        panic!("export did not publish")
    };
    assert_eq!(receipt, f.receipt());
    assert_eq!(receipt.request_id, "export");
    assert_eq!(receipt.task_id, f.identity.task_id);
    assert_eq!(receipt.state, "published");
    assert_eq!(f.task().state, TaskState::Succeeded);
    assert!(!f.fixture.root.path().join("destination/segment-0").exists());
}

#[test]
fn same_volume_combines_capacity_and_separate_volumes_check_each_budget() {
    for capacity in [
        ExportAvailableSpace {
            scratch_bytes: 120,
            staging_bytes: 120,
            shared_volume: true,
        },
        ExportAvailableSpace {
            scratch_bytes: 59,
            staging_bytes: 1000,
            shared_volume: false,
        },
        ExportAvailableSpace {
            scratch_bytes: 1000,
            staging_bytes: 69,
            shared_volume: false,
        },
    ] {
        let f = Setup::new(|directories| directories.capacity = capacity);
        assert_eq!(
            f.run(&Adapter(unreachable_stage)).unwrap_err().code,
            ErrorCode::DiskFull
        );
        assert_eq!(f.task().state, TaskState::Failed);
        assert!(f.receipt().items.iter().all(|item| item.state == "pending"));
    }
}

#[test]
fn file_failure_ledger_is_durable_and_successful_retry_replaces_it() {
    let f = Setup::new(|_| {});
    let fail = Adapter(
        |input: &FrozenExportInput, staging: &ExportStaging, context: &ExportStageContext<'_>| {
            let ExportStageOutcome::Ready(mut items) = ready(input, staging, context) else {
                unreachable!()
            };
            ExportStageOutcome::Failed {
                error: problem(ErrorCode::VerificationFailed),
                items: vec![
                    ExportStageItem::Verified(items.remove(0)),
                    ExportStageItem::Failed(
                        ExportItemKind::Subtitles,
                        problem(ErrorCode::DiskFull),
                    ),
                    ExportStageItem::Pending(ExportItemKind::Manifest),
                ],
            }
        },
    );
    assert_eq!(
        f.run(&fail).unwrap_err().code,
        ErrorCode::VerificationFailed
    );
    let receipt = f.store().export_receipt(&f.identity.task_id).unwrap();
    assert_eq!(receipt.state, "failed");
    assert_eq!(
        receipt
            .items
            .iter()
            .map(|item| item.state.as_str())
            .collect::<Vec<_>>(),
        ["verified", "failed", "pending"]
    );
    assert_eq!(
        receipt.items[0].verification,
        Some(json!({"source":"fixture"}))
    );
    assert!(receipt.items[0].sha256.is_some() && receipt.items[0].file_bytes.unwrap() > 0);
    let error = receipt.items[1].error.as_ref().unwrap();
    assert_eq!(error.code, ErrorCode::DiskFull);
    assert!(!error.message.contains("private adapter"));
    assert_eq!(f.task().state, TaskState::Failed);

    f.service
        .retry_task(&rev("retry-export", f.task().revision), &f.identity.task_id)
        .unwrap();
    let newer = f
        .service
        .claim("retry", LEASE)
        .unwrap()
        .unwrap()
        .lease
        .identity;
    assert!(matches!(
        f.run_as(&newer, &Adapter(ready)).unwrap(),
        ExportRunOutcome::Published(_)
    ));
    assert!(
        f.receipt()
            .items
            .iter()
            .all(|item| item.state == "published" && item.error.is_none())
    );
    assert_eq!(f.receipt().items.len(), 3);
}

#[test]
fn occupied_destination_is_terminal_without_intent_even_if_the_bytes_match() {
    let f = Setup::new(|_| {});
    let existing = f.fixture.root.path().join("destination");
    fs::create_dir(&existing).unwrap();
    let collision = Adapter(
        |input: &FrozenExportInput, staging: &ExportStaging, context: &ExportStageContext<'_>| {
            let ready = ready(input, staging, context);
            for file in fs::read_dir(&staging.staging_dir).unwrap() {
                let file = file.unwrap();
                fs::copy(file.path(), existing.join(file.file_name())).unwrap();
            }
            ready
        },
    );
    assert_eq!(
        f.run(&collision).unwrap_err().code,
        ErrorCode::PublicationConflict
    );
    assert_eq!(f.task().state, TaskState::Failed);
    assert!(
        f.store()
            .export_intent(&f.identity.task_id)
            .unwrap()
            .is_none()
    );
    assert!(
        f.receipt()
            .items
            .iter()
            .all(|item| item.state == "failed" && item.sha256.is_some() && item.error.is_some())
    );
    assert_eq!(
        fs::read(existing.join("clip.mp4")).unwrap(),
        b"fixture-video"
    );
}

#[test]
fn proven_no_rename_finishes_conflict_busy_or_disk_full_with_the_intent_preserved() {
    for (rename, code, state) in [
        (
            RenameMode::Foreign,
            ErrorCode::PublicationConflict,
            IntentState::Conflict,
        ),
        (
            RenameMode::DiskFull,
            ErrorCode::DiskFull,
            IntentState::Partial,
        ),
        (
            RenameMode::Busy,
            ErrorCode::StorageBusy,
            IntentState::Partial,
        ),
    ] {
        let f = Setup::new(|directories| directories.rename = rename);
        assert_eq!(f.run(&Adapter(ready)).unwrap_err().code, code);
        assert_eq!(f.task().state, TaskState::Failed);
        assert_eq!(
            f.store()
                .export_intent(&f.identity.task_id)
                .unwrap()
                .unwrap()
                .state,
            state
        );
        assert!(
            f.receipt()
                .items
                .iter()
                .all(|item| item.state == "failed" && item.error.as_ref().unwrap().code == code)
        );
        assert_eq!(
            f.service
                .retry_task(&rev("wrong-target", f.task().revision), &f.identity.task_id)
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
    }
}

#[test]
fn unknown_rename_preserves_intent_and_identical_foreign_tree_cannot_complete() {
    let f = Setup::new(|directories| {
        directories.rename = RenameMode::Foreign;
        directories.prove_rename.store(false, Ordering::SeqCst);
    });
    assert_eq!(
        f.run(&Adapter(ready)).unwrap_err().code,
        ErrorCode::PublicationConflict
    );
    let store = f.store();
    let prepared = store.export_intent(&f.identity.task_id).unwrap().unwrap();
    assert_eq!(prepared.state, IntentState::Prepared);
    assert_eq!(f.task().state, TaskState::Recovering);
    assert!(
        f.receipt()
            .items
            .iter()
            .all(|item| item.state == "verified")
    );
    let Publication::Export(publication) = &prepared.publication else {
        panic!("wrong intent")
    };
    assert_eq!(
        f.directories
            .final_fingerprint(publication)
            .unwrap()
            .unwrap()
            .sha256,
        publication.sha256
    );
    assert!(f.service.recover_non_capture_expired().unwrap().is_empty());
    let still_pending = store.export_intent(&f.identity.task_id).unwrap().unwrap();
    assert_eq!(still_pending.intent_id, prepared.intent_id);
    assert_eq!(still_pending.publication, prepared.publication);
    assert_eq!(still_pending.state, IntentState::Prepared);
    f.directories.prove_rename.store(true, Ordering::SeqCst);
    f.fixture.ownership.status.store(1, Ordering::SeqCst);
    assert!(f.service.recover_non_capture_expired().unwrap().is_empty());
    f.fixture.ownership.status.store(2, Ordering::SeqCst);
    assert_eq!(
        f.service.recover_non_capture_expired().unwrap()[0].state,
        TaskState::Failed
    );
    assert_eq!(
        store
            .export_intent(&f.identity.task_id)
            .unwrap()
            .unwrap()
            .state,
        IntentState::Conflict
    );
    assert_eq!(f.receipt().state, "failed");
}

#[test]
fn delayed_no_rename_evidence_preserves_the_original_storage_error() {
    let f = Setup::new(|directories| {
        directories.rename = RenameMode::DiskFull;
        directories.prove_rename.store(false, Ordering::SeqCst);
    });
    assert_eq!(
        f.run(&Adapter(ready)).unwrap_err().code,
        ErrorCode::DiskFull
    );
    assert_eq!(f.task().state, TaskState::Recovering);
    f.directories.prove_rename.store(true, Ordering::SeqCst);
    let recovered = f.service.recover_non_capture_expired().unwrap();
    assert_eq!(recovered[0].state, TaskState::Failed);
    assert_eq!(
        recovered[0].error.as_ref().unwrap().code,
        ErrorCode::DiskFull
    );
    assert!(
        f.receipt()
            .items
            .iter()
            .all(|item| item.error.as_ref().unwrap().code == ErrorCode::DiskFull)
    );
}

#[test]
fn successful_rename_without_identity_waits_for_recovery_evidence() {
    let f = Setup::new(|directories| directories.prove_rename.store(false, Ordering::SeqCst));
    assert_eq!(
        f.run(&Adapter(ready)).unwrap_err().code,
        ErrorCode::InsufficientEvidence
    );
    assert_eq!(f.task().state, TaskState::Recovering);
    assert_eq!(f.receipt().state, "generating");
    assert!(f.service.recover_non_capture_expired().unwrap().is_empty());
    f.directories.prove_rename.store(true, Ordering::SeqCst);
    assert_eq!(
        f.service.recover_non_capture_expired().unwrap()[0].state,
        TaskState::Succeeded
    );
    assert_eq!(f.receipt().state, "published");
    assert_eq!(f.directories.publish_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn active_intent_is_reconciled_before_scratch_and_same_request_replays_its_receipt() {
    let f = Setup::new(|_| {});
    let identity = &f.identity;
    let store = f.store();
    let receipt = f.receipt();
    let (staging_key, staging_dir) = f
        .directories
        .allocate_staging(&receipt.export_id, "destination")
        .unwrap();
    let staging = ExportStaging {
        export_id: receipt.export_id,
        staging_dir,
    };
    let plan = f.service.approved_plan(&f.review, 2).unwrap();
    struct Control;
    impl JobControl for Control {
        fn heartbeat(&self) -> TaskResult<()> {
            Ok(())
        }
        fn checkpoint(&self, _: &Checkpoint) -> TaskResult<CheckpointDecision> {
            Ok(CheckpointDecision::Continue)
        }
    }
    let items = TestExporter
        .stage(&plan, &staging, &Control)
        .unwrap()
        .into_iter()
        .map(|item| CheckedExportItem {
            kind: serde_json::to_value(item.kind)
                .unwrap()
                .as_str()
                .unwrap()
                .into(),
            relative_path: item.relative_path,
            sha256: item.sha256,
            file_bytes: item.file_bytes,
            verification: item.verification,
        })
        .collect::<Vec<_>>();
    let fingerprint = f.directories.verify_staging(&staging_key, &items).unwrap();
    let publication = ExportPublication {
        destination_key: "destination".into(),
        staging_key,
        sha256: fingerprint.sha256,
        file_bytes: fingerprint.file_bytes,
        items,
    };
    let intent = store
        .prepare_export_intent(identity, &publication, f.fixture.clock.now_ms())
        .unwrap();
    f.directories
        .publish_export_intent(&intent.intent_id, &publication)
        .unwrap();
    assert!(matches!(
        f.run(&Adapter(unreachable_stage)).unwrap(),
        ExportRunOutcome::Published(_)
    ));
    assert_eq!(f.directories.slots.load(Ordering::SeqCst), 1);
    let mut export = ExportSubmission {
        review_id: f.review.clone(),
        review_revision: 2,
        destination_key: "destination".into(),
    };
    let replay = f.service.submit_export(&rev("export", 2), &export).unwrap();
    assert_eq!(replay.task_id, f.identity.task_id);
    assert_eq!(
        f.service.export_receipt(&replay.task_id).unwrap().state,
        "published"
    );
    export.destination_key = "another-target".into();
    assert_eq!(
        f.service
            .submit_export(&rev("export", 2), &export)
            .unwrap_err()
            .code,
        ErrorCode::RequestConflict
    );
}

#[test]
fn export_lease_settles_through_its_single_intent_and_the_sweep_still_releases_other_leases() {
    let f = Setup::new(|directories| directories.prove_rename.store(false, Ordering::SeqCst));
    assert_eq!(
        f.run(&Adapter(ready)).unwrap_err().code,
        ErrorCode::InsufficientEvidence
    );
    assert_eq!(f.task().state, TaskState::Recovering);
    let peer = f
        .service
        .submit(&request(TaskKind::Monitor, "sweep-peer"))
        .unwrap();
    let claimed = f.service.claim("sweep-peer", LEASE).unwrap().unwrap();
    assert_eq!(claimed.lease.identity.task_id, peer.task_id);
    f.fixture.expire();
    f.directories.prove_rename.store(true, Ordering::SeqCst);

    let mut recovered = f.service.recover_non_capture_expired().unwrap();
    recovered.sort_by(|a, b| a.task_id.cmp(&b.task_id));
    let mut expected = vec![f.identity.task_id.clone(), peer.task_id.clone()];
    expected.sort();
    assert_eq!(
        recovered
            .iter()
            .map(|task| task.task_id.clone())
            .collect::<Vec<_>>(),
        expected
    );
    let export = recovered
        .iter()
        .find(|task| task.task_id == f.identity.task_id)
        .unwrap();
    assert_eq!(export.state, TaskState::Succeeded);
    assert_eq!(f.receipt().state, "published");
    assert_ne!(
        f.service.task(&peer.task_id).unwrap().state,
        TaskState::Running
    );
    assert!(f.service.recover_non_capture_expired().unwrap().is_empty());
}

#[test]
fn legacy_scratch_reclaim_still_precedes_settlement_without_new_capabilities() {
    struct LegacyDirectories {
        inner: Arc<Directories>,
        store: LiveclipStore,
        reclaimed: Arc<AtomicBool>,
    }

    impl ExportDirectoryPort for LegacyDirectories {
        fn allocate_staging(&self, id: &str, destination: &str) -> TaskResult<(String, PathBuf)> {
            self.inner.allocate_staging(id, destination)
        }

        fn verify_staging(
            &self,
            key: &str,
            items: &[CheckedExportItem],
        ) -> TaskResult<FileFingerprint> {
            self.inner.verify_staging(key, items)
        }

        fn final_fingerprint(
            &self,
            publication: &ExportPublication,
        ) -> TaskResult<Option<FileFingerprint>> {
            self.inner.final_fingerprint(publication)
        }

        fn publish_no_replace(&self, publication: &ExportPublication) -> TaskResult<()> {
            self.inner.publish_no_replace(publication)
        }

        fn available_export_space(
            &self,
            scratch: &Path,
            staging: &Path,
        ) -> TaskResult<ExportAvailableSpace> {
            self.inner.available_export_space(scratch, staging)
        }

        fn publish_export_intent(
            &self,
            intent: &str,
            publication: &ExportPublication,
        ) -> TaskResult<()> {
            self.inner.publish_export_intent(intent, publication)
        }

        fn export_publication_evidence(
            &self,
            intent: &str,
            publication: &ExportPublication,
        ) -> TaskResult<ExportPublicationEvidence> {
            self.inner.export_publication_evidence(intent, publication)
        }

        fn acquire_export_scratch(&self, id: &str) -> TaskResult<Box<dyn ExportScratchGuard>> {
            Ok(Box::new(LegacyScratch {
                inner: self.inner.acquire_export_scratch(id)?,
                store: self.store.clone(),
                reclaimed: self.reclaimed.clone(),
            }))
        }
    }

    struct LegacyScratch {
        inner: Box<dyn ExportScratchGuard>,
        store: LiveclipStore,
        reclaimed: Arc<AtomicBool>,
    }

    impl ExportScratchGuard for LegacyScratch {
        fn allocate(
            &self,
            owner: &TaskFence,
            recorded: Option<&ExportScratchRecord>,
            checkpoint: Option<&Checkpoint>,
        ) -> TaskResult<ExportScratchAllocation> {
            self.inner.allocate(owner, recorded, checkpoint)
        }

        fn reclaim(&self, owner: &TaskFence, directory: &ExportScratch) -> TaskResult<()> {
            let intent = self.store.export_intent(&owner.task_id)?.unwrap();
            assert_eq!(intent.state, IntentState::Prepared);
            assert!(!self.reclaimed.swap(true, Ordering::SeqCst));
            self.inner.reclaim(owner, directory)
        }
    }

    let mut setup = Setup::new(|_| {});
    let reclaimed = Arc::new(AtomicBool::new(false));
    let legacy = LegacyDirectories {
        inner: setup.directories.clone(),
        store: setup.store(),
        reclaimed: reclaimed.clone(),
    };
    let service = Arc::into_inner(setup.service).unwrap();
    setup.service = Arc::new(service.with_export_directories(Arc::new(legacy)));
    let outcome = setup.run(&Adapter(ready)).unwrap();
    assert!(matches!(outcome, ExportRunOutcome::Published(_)));
    assert!(reclaimed.load(Ordering::SeqCst));
    assert_eq!(
        setup
            .store()
            .export_intent(&setup.identity.task_id)
            .unwrap()
            .unwrap()
            .state,
        IntentState::Published
    );
}

#[path = "p3b_execution/cleanup.rs"]
mod p3b_cleanup;
