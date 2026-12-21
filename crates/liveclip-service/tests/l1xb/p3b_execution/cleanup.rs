use super::*;

#[derive(Clone, Copy)]
enum Cleanup {
    Unavailable,
    ProbeError,
    ReclaimError,
    AcquireError,
    ReopenError,
}

impl Cleanup {
    fn support(self) -> TaskResult<()> {
        match self {
            Self::Unavailable => Err(problem(ErrorCode::CapabilityUnavailable)),
            Self::ProbeError => Err(problem(ErrorCode::StorageBusy)),
            _ => Ok(()),
        }
    }
}

#[derive(Default)]
struct Trace {
    legacy_reclaim: AtomicUsize,
    recovery_probe: AtomicUsize,
    settled_reclaim: AtomicUsize,
    held: AtomicBool,
    allocated: Mutex<Option<PathBuf>>,
}

struct Hold(Arc<Trace>);
impl Drop for Hold {
    fn drop(&mut self) {
        assert!(self.0.held.swap(false, Ordering::SeqCst));
    }
}

struct CleanupDirectories {
    inner: Arc<Directories>,
    store: LiveclipStore,
    owner: TaskFence,
    mode: Cleanup,
    trace: Arc<Trace>,
}

impl ExportDirectoryPort for CleanupDirectories {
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

    fn publish_export_intent(&self, id: &str, publication: &ExportPublication) -> TaskResult<()> {
        self.inner.publish_export_intent(id, publication)
    }

    fn hold_export_publication_evidence(
        &self,
        id: &str,
        publication: &ExportPublication,
    ) -> TaskResult<HeldExportPublicationEvidence> {
        let evidence = self.inner.export_publication_evidence(id, publication)?;
        assert!(!self.trace.held.swap(true, Ordering::SeqCst));
        Ok(HeldExportPublicationEvidence::new(
            evidence,
            Hold(self.trace.clone()),
        ))
    }

    fn supports_export_settled_reclaim(&self, export_id: &str) -> TaskResult<()> {
        assert!(self.trace.held.load(Ordering::SeqCst));
        assert!(!self.inner.scratch_held.load(Ordering::SeqCst));
        self.trace.recovery_probe.fetch_add(1, Ordering::SeqCst);
        assert_eq!(
            self.store.export_receipt(&self.owner.task_id)?.export_id,
            export_id
        );
        assert_eq!(
            self.store
                .export_intent(&self.owner.task_id)?
                .unwrap()
                .state,
            IntentState::Prepared
        );
        self.mode.support()
    }

    fn acquire_export_scratch(&self, id: &str) -> TaskResult<Box<dyn ExportScratchGuard>> {
        assert!(!self.trace.held.load(Ordering::SeqCst));
        if matches!(self.mode, Cleanup::AcquireError)
            && self
                .store
                .published_export_scratch(&self.owner.task_id)?
                .is_some()
        {
            return Err(problem(ErrorCode::StorageBusy));
        }
        Ok(Box::new(CleanupScratch {
            inner: self.inner.acquire_export_scratch(id)?,
            store: self.store.clone(),
            mode: self.mode,
            trace: self.trace.clone(),
        }))
    }
}

struct CleanupScratch {
    inner: Box<dyn ExportScratchGuard>,
    store: LiveclipStore,
    mode: Cleanup,
    trace: Arc<Trace>,
}

impl ExportScratchGuard for CleanupScratch {
    fn allocate(
        &self,
        owner: &TaskFence,
        recorded: Option<&ExportScratchRecord>,
        checkpoint: Option<&Checkpoint>,
    ) -> TaskResult<ExportScratchAllocation> {
        let allocation = self.inner.allocate(owner, recorded, checkpoint)?;
        let directory = match &allocation {
            ExportScratchAllocation::Fresh(value) | ExportScratchAllocation::Resume(value) => {
                &value.directory
            }
        };
        *self.trace.allocated.lock().unwrap() = Some(directory.clone());
        Ok(allocation)
    }

    fn reclaim(&self, owner: &TaskFence, scratch: &ExportScratch) -> TaskResult<()> {
        assert_eq!(
            self.store.export_intent(&owner.task_id)?.unwrap().state,
            IntentState::Prepared
        );
        self.trace.legacy_reclaim.fetch_add(1, Ordering::SeqCst);
        self.inner.reclaim(owner, scratch)
    }

    fn supports_settled_reclaim(&self) -> TaskResult<()> {
        self.mode.support()
    }

    fn reopen_settled(&self, permit: &ExportCleanupPermit) -> TaskResult<ExportScratch> {
        assert!(!self.trace.held.load(Ordering::SeqCst));
        if matches!(self.mode, Cleanup::ReopenError) {
            return Err(problem(ErrorCode::StorageBusy));
        }
        let registered = &permit.registration().scratch;
        Ok(ExportScratch {
            key: registered.key.clone(),
            directory: self.trace.allocated.lock().unwrap().clone().unwrap(),
        })
    }

    fn reclaim_settled(&self, permit: &ExportCleanupPermit, _: &ExportScratch) -> TaskResult<()> {
        assert!(!self.trace.held.load(Ordering::SeqCst));
        let registration = permit.registration();
        assert_eq!(
            self.store
                .export_intent(&registration.scratch.owner.task_id)?
                .unwrap()
                .state,
            IntentState::Published
        );
        let persisted = self
            .store
            .published_export_scratch(&registration.scratch.owner.task_id)?
            .unwrap();
        assert_eq!(persisted.export_id, registration.export_id);
        assert!(persisted.scratch == registration.scratch);
        self.trace.settled_reclaim.fetch_add(1, Ordering::SeqCst);
        Err(problem(ErrorCode::StorageBusy))
    }
}

fn configured(mode: Cleanup, recovery: bool) -> (Setup, Arc<Trace>) {
    let mut f = Setup::new(|inner| inner.prove_rename.store(!recovery, Ordering::SeqCst));
    let trace = Arc::new(Trace::default());
    let directories = CleanupDirectories {
        inner: f.directories.clone(),
        store: f.store(),
        owner: f.identity.clone(),
        mode,
        trace: trace.clone(),
    };
    let service = Arc::into_inner(f.service).unwrap();
    f.service = Arc::new(service.with_export_directories(Arc::new(directories)));
    (f, trace)
}

fn check_diagnostic(f: &Setup, expected: bool) {
    let store = f.store();
    let cursor = EventCursor {
        sequence: 0,
        ..store.snapshot().unwrap().cursor
    };
    let EventRead::Page(page) = store.events(&cursor, 1000).unwrap() else {
        panic!("missing events");
    };
    let entries = page
        .events
        .iter()
        .filter(|event| {
            event.job_id == f.identity.task_id && event.kind == "export_scratch_cleanup_deferred"
        })
        .collect::<Vec<_>>();
    assert_eq!(entries.len(), usize::from(expected));
    if let Some(entry) = entries.first() {
        assert_eq!(
            entry.payload,
            json!({"code":ErrorCode::StorageBusy,"retry_pending":true})
        );
        assert!(
            store
                .published_export_scratch(&f.identity.task_id)
                .unwrap()
                .is_some()
        );
    }
}

#[test]
fn active_capability_gates_permit_and_keeps_legacy_reclaim_order() {
    for (mode, legacy, permit, diagnostic) in [
        (Cleanup::Unavailable, 1, 0, false),
        (Cleanup::ProbeError, 0, 0, true),
        (Cleanup::ReclaimError, 0, 1, true),
    ] {
        let (f, trace) = configured(mode, false);
        assert!(matches!(
            f.run(&Adapter(ready)).unwrap(),
            ExportRunOutcome::Published(_)
        ));
        assert_eq!(f.task().state, TaskState::Succeeded);
        assert_eq!(trace.legacy_reclaim.load(Ordering::SeqCst), legacy);
        assert_eq!(trace.settled_reclaim.load(Ordering::SeqCst), permit);
        assert_eq!(trace.recovery_probe.load(Ordering::SeqCst), 0);
        check_diagnostic(&f, diagnostic);
    }
}

#[test]
fn recovery_probes_before_settlement_and_logs_each_cleanup_failure() {
    for (mode, permit, diagnostic) in [
        (Cleanup::Unavailable, 0, false),
        (Cleanup::ProbeError, 0, true),
        (Cleanup::AcquireError, 0, true),
        (Cleanup::ReopenError, 0, true),
        (Cleanup::ReclaimError, 1, true),
    ] {
        let (f, trace) = configured(mode, true);
        assert_eq!(
            f.run(&Adapter(ready)).unwrap_err().code,
            ErrorCode::InsufficientEvidence
        );
        f.directories.prove_rename.store(true, Ordering::SeqCst);
        assert_eq!(
            f.service.recover_non_capture_expired().unwrap()[0].state,
            TaskState::Succeeded
        );
        assert_eq!(f.receipt().state, "published");
        assert_eq!(trace.legacy_reclaim.load(Ordering::SeqCst), 0);
        assert_eq!(trace.settled_reclaim.load(Ordering::SeqCst), permit);
        assert_eq!(trace.recovery_probe.load(Ordering::SeqCst), 1);
        check_diagnostic(&f, diagnostic);
    }
}

#[test]
fn wrong_export_and_fence_leave_the_prepared_ledger_unchanged() {
    let (f, _) = configured(Cleanup::ReclaimError, true);
    assert_eq!(
        f.run(&Adapter(ready)).unwrap_err().code,
        ErrorCode::InsufficientEvidence
    );
    let store = f.store();
    let task_id = &f.identity.task_id;
    let intent = store.export_intent(task_id).unwrap().unwrap();
    let before = f.receipt();
    let cursor = store.snapshot().unwrap().cursor;
    let now = f.fixture.clock.now_ms();
    let mut wrong = f.identity.clone();
    wrong.fence.push_str("-other");
    for (owner, export_id, code) in [
        (&wrong, before.export_id.as_str(), ErrorCode::StaleFence),
        (&f.identity, "foreign-export", ErrorCode::InvalidInput),
    ] {
        let result = store.settle_export_intent_with_cleanup_for(
            owner,
            &intent.intent_id,
            export_id,
            &ExportIntentResolution::Published,
            true,
            now,
        );
        assert!(matches!(result, Err(error) if error.code == code));
    }
    assert_eq!(
        store.export_intent(task_id).unwrap().unwrap().state,
        IntentState::Prepared
    );
    assert_eq!(f.receipt(), before);
    assert_eq!(store.snapshot().unwrap().cursor, cursor);
    let (published, permit) = store
        .settle_export_intent_with_cleanup_for(
            &f.identity,
            &intent.intent_id,
            &before.export_id,
            &ExportIntentResolution::Published,
            true,
            now,
        )
        .unwrap();
    assert_eq!(published.state, "published");
    assert_eq!(
        permit.unwrap().registration().export_id,
        published.export_id
    );
}
