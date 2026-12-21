use crate::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NonCaptureRecoveryScope {
    All,
    Export,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeferredRecovery {
    pub task_id: String,
    pub code: ErrorCode,
}

#[derive(Default)]
pub struct RecoveryBatch {
    pub recovered: Vec<TaskView>,
    pub deferred: Vec<DeferredRecovery>,
    pub next: Option<ExpiredLeaseCursor>,
}

pub struct LiveclipService {
    pub(crate) store: LiveclipStore,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) wake: Arc<dyn EventWake>,
    pub(crate) ownership: Arc<dyn WriterOwnershipPort>,
    pub(crate) directories: Option<Arc<dyn ExportDirectoryPort>>,
    media_references: Option<Arc<dyn MediaReferencePort>>,
    draining: Mutex<bool>,
    pub(crate) unwritten_capture_status: Mutex<BTreeMap<String, u64>>,
}

impl LiveclipService {
    pub fn new(
        store: LiveclipStore,
        clock: Arc<dyn Clock>,
        wake: Arc<dyn EventWake>,
        ownership: Arc<dyn WriterOwnershipPort>,
    ) -> Self {
        Self {
            store,
            clock,
            wake,
            ownership,
            directories: None,
            media_references: None,
            draining: Mutex::new(false),
            unwritten_capture_status: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn with_export_directories(mut self, directories: Arc<dyn ExportDirectoryPort>) -> Self {
        self.directories = Some(directories);
        self
    }

    pub fn with_media_references(mut self, references: Arc<dyn MediaReferencePort>) -> Self {
        self.media_references = Some(references);
        self
    }

    pub(crate) fn media_references(&self) -> TaskResult<&dyn MediaReferencePort> {
        self.media_references.as_deref().ok_or_else(|| {
            fault(
                ErrorCode::CapabilityUnavailable,
                "read-only media resolver unavailable",
            )
        })
    }

    pub(crate) fn lifecycle(&self) -> TaskResult<MutexGuard<'_, bool>> {
        self.draining
            .lock()
            .map_err(|_| fault(ErrorCode::StorageUnavailable, "lifecycle lock unavailable"))
    }

    pub(crate) fn admission(&self) -> TaskResult<MutexGuard<'_, bool>> {
        let guard = self.lifecycle()?;
        if *guard {
            return Err(fault(ErrorCode::ShuttingDown, "LiveClip is draining"));
        }
        Ok(guard)
    }

    pub(crate) fn mutate<T>(&self, action: impl FnOnce(i64) -> TaskResult<T>) -> TaskResult<T> {
        let gate = self.admission()?;
        let result = action(self.clock.now_ms())?;
        drop(gate);
        self.wake.wake();
        Ok(result)
    }

    pub(crate) fn write_scope(&self, task_id: &str) -> TaskResult<Option<WriteScope>> {
        if let Some((room_id, broadcast_id)) = self.store.recording_scope(task_id)? {
            return Ok(Some(WriteScope::Broadcast {
                room_id,
                broadcast_id,
            }));
        }
        let task = self.store.task(task_id)?;
        if task.kind == TaskKind::Export {
            match self.store.export_receipt(task_id) {
                Ok(receipt) => {
                    return Ok(Some(WriteScope::ExportDestination {
                        destination_key: receipt.destination_key,
                    }));
                }
                Err(error) if error.code == ErrorCode::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }

    /// Reconciliation can be driven at startup and periodically by the scheduler.
    pub fn recover_expired(&self) -> TaskResult<Vec<TaskView>> {
        self.recover_expired_legacy(self.store.expired_leases(self.clock.now_ms())?)
    }

    /// In the mixed scheduler, call after capture recovery and before claiming new work.
    pub fn recover_non_capture_expired(&self) -> TaskResult<Vec<TaskView>> {
        self.recover_expired_legacy(self.store.expired_non_capture_leases(self.clock.now_ms())?)
    }

    /// Run the Export scope on a separate, bounded executor if host evidence probes can block.
    pub fn recover_non_capture_expired_batch(
        &self,
        scope: NonCaptureRecoveryScope,
        after: Option<&ExpiredLeaseCursor>,
        limit: u32,
    ) -> TaskResult<RecoveryBatch> {
        let scope = match scope {
            NonCaptureRecoveryScope::All => ExpiredLeaseScope::NonCapture,
            NonCaptureRecoveryScope::Export => ExpiredLeaseScope::Export,
            NonCaptureRecoveryScope::Other => ExpiredLeaseScope::Other,
        };
        let page = self
            .store
            .expired_lease_page(self.clock.now_ms(), scope, after, limit)?;
        let mut batch = self.recover_leases(page.leases)?;
        batch.next = page.next;
        Ok(batch)
    }

    fn recover_expired_legacy(&self, leases: Vec<TaskLease>) -> TaskResult<Vec<TaskView>> {
        let batch = self.recover_leases(leases)?;
        if batch
            .deferred
            .iter()
            .any(|item| item.code == ErrorCode::VerificationFailed)
        {
            return Err(fault(
                ErrorCode::VerificationFailed,
                "export lease has other pending intents",
            ));
        }
        Ok(batch.recovered)
    }

    fn recover_leases(&self, leases: Vec<TaskLease>) -> TaskResult<RecoveryBatch> {
        let mut batch = RecoveryBatch::default();
        for lease in leases {
            let identity = &lease.identity;
            let deferred = |code| DeferredRecovery {
                task_id: identity.task_id.clone(),
                code,
            };
            let scope = self.write_scope(&identity.task_id)?;
            let guard = scope
                .as_ref()
                .map(|scope| self.ownership.acquire(scope))
                .transpose()?;
            if let Some(guard) = &guard
                && guard.previous_owner_status(identity)? != PreviousOwnerStatus::Reclaimed
            {
                batch.deferred.push(deferred(ErrorCode::WriterUnverified));
                continue;
            }
            let pending = match self.store.pending_intents(identity) {
                Ok(pending) => pending,
                Err(error) if error.code == ErrorCode::StaleFence => continue,
                Err(error) => return Err(error),
            };
            // An export lease owns exactly one export intent, whose settlement also settles the
            // task. Any other combination with an export intent is outside the recovery contract:
            // leave the whole lease untouched for inspection and report it after the sweep.
            let exports = pending
                .iter()
                .filter(|intent| matches!(&intent.publication, Publication::Export(_)))
                .count();
            if exports > 0 {
                if let [intent] = pending.as_slice() {
                    if let Some((view, permit)) = self.recover_export_intent(identity, intent)? {
                        drop(guard);
                        if let Some(permit) = permit {
                            let _ = self.reclaim_settled_export(&permit);
                        }
                        batch.recovered.push(view);
                    } else {
                        batch
                            .deferred
                            .push(deferred(ErrorCode::InsufficientEvidence));
                    }
                } else {
                    batch.deferred.push(deferred(ErrorCode::VerificationFailed));
                }
                continue;
            }
            for intent in pending {
                let state = self.recover_file_state(&intent.publication)?;
                self.store.recover_intent(
                    identity,
                    &intent.intent_id,
                    state,
                    self.clock.now_ms(),
                )?;
            }
            match self.store.release_expired(identity, self.clock.now_ms()) {
                Ok(view) => batch.recovered.push(view),
                Err(error) if error.code == ErrorCode::StaleFence => {}
                Err(error) if error.code == ErrorCode::WriterUnverified => {
                    batch.deferred.push(deferred(error.code));
                }
                Err(error) => return Err(error),
            }
        }
        if !batch.recovered.is_empty() {
            self.wake.wake();
        }
        Ok(batch)
    }
}

impl TaskService for LiveclipService {
    fn submit(&self, request: &TaskSubmission) -> TaskResult<SubmissionReceipt> {
        validate_external_request(&request.request_id)?;
        self.mutate(|now| self.store.submit(request, now))
    }

    fn task(&self, task_id: &str) -> TaskResult<TaskView> {
        self.store.task(task_id)
    }

    fn snapshot(&self) -> TaskResult<LiveclipSnapshot> {
        self.store.snapshot()
    }

    fn events(&self, after: &EventCursor, limit: u32) -> TaskResult<EventRead> {
        self.store.events(after, limit)
    }

    fn cancel(&self, task_id: &str) -> TaskResult<TaskView> {
        // Destination -> short transaction is the suffix of the publish lock order.
        // This path does not take lifecycle after the scope guard.
        let guard = self
            .write_scope(task_id)?
            .map(|scope| self.ownership.acquire(&scope))
            .transpose()?;
        let result = self.store.cancel(task_id, self.clock.now_ms())?;
        drop(guard);
        self.wake.wake();
        Ok(result)
    }

    fn stop_recording(&self, recording_id: &str, mode: StopMode) -> TaskResult<RecordingView> {
        let result =
            self.store
                .stop_recording(recording_id, &wire_string(mode)?, self.clock.now_ms())?;
        self.wake.wake();
        Ok(result)
    }
}

impl BroadcastQueue for LiveclipService {
    fn claim_broadcast(&self, claim: &BroadcastClaim) -> TaskResult<SubmissionReceipt> {
        validate_external_request(&claim.recording_task.request_id)?;
        let (broadcast_id, identity_source) = match &claim.identity {
            BroadcastIdentity::ProviderStable(id) => (id, "provider_stable"),
            BroadcastIdentity::ConfirmedSession(id) => (id, "confirmed_session"),
        };
        let registration = BroadcastRegistration {
            room_id: &claim.room_id,
            broadcast_id,
            identity_source,
            request: &claim.recording_task,
        };
        self.mutate(|now| self.store.claim_broadcast(&registration, now))
    }
}

impl LiveclipService {
    /// Pass only kinds with an available execution slot.
    pub fn claim_kinds(
        &self,
        owner_id: &str,
        lease_for: Duration,
        kinds: &[TaskKind],
    ) -> TaskResult<Option<ClaimedTask>> {
        if kinds.is_empty() {
            return Ok(None);
        }
        self.claim_with(lease_for, |now, deadline| {
            self.store.claim_kinds(owner_id, now, deadline, kinds)
        })
    }

    fn claim_with(
        &self,
        lease_for: Duration,
        claim: impl FnOnce(i64, i64) -> TaskResult<Option<StoredClaim>>,
    ) -> TaskResult<Option<ClaimedTask>> {
        let gate = self.lifecycle()?;
        if *gate {
            return Ok(None);
        }
        let now = self.clock.now_ms();
        let result = claim(now, lease_until(now, lease_for)?)?.map(|claimed| ClaimedTask {
            lease: claimed.lease,
            request: claimed.request,
            checkpoint: claimed.checkpoint,
        });
        drop(gate);
        if result.is_some() {
            self.wake.wake();
        }
        Ok(result)
    }
}

impl WorkerQueue for LiveclipService {
    fn claim(&self, owner_id: &str, lease_for: Duration) -> TaskResult<Option<ClaimedTask>> {
        self.claim_with(lease_for, |now, deadline| {
            self.store.claim(owner_id, now, deadline)
        })
    }

    fn heartbeat(&self, identity: &TaskFence, lease_for: Duration) -> TaskResult<TaskLease> {
        let now = self.clock.now_ms();
        self.store
            .heartbeat(identity, now, lease_until(now, lease_for)?)
    }

    fn checkpoint(
        &self,
        identity: &TaskFence,
        checkpoint: &Checkpoint,
    ) -> TaskResult<CheckpointDecision> {
        let gate = self.lifecycle()?;
        let decision = self
            .store
            .checkpoint(identity, checkpoint, *gate, self.clock.now_ms())?;
        drop(gate);
        self.wake.wake();
        Ok(decision)
    }

    fn finish(&self, identity: &TaskFence, finish: &TaskFinish) -> TaskResult<TaskView> {
        let gate = self.lifecycle()?;
        let guard = self
            .write_scope(&identity.task_id)?
            .map(|scope| self.ownership.acquire(&scope))
            .transpose()?;
        let (completion, error) = match finish {
            TaskFinish::Succeeded => (WorkCompletion::Succeeded, None),
            TaskFinish::Failed(error) => (WorkCompletion::Failed, Some(error)),
            TaskFinish::Cancelled => (WorkCompletion::Cancelled, None),
            TaskFinish::Yielded if *gate => (WorkCompletion::Paused, None),
            TaskFinish::Yielded => (WorkCompletion::Yielded, None),
        };
        let result = self
            .store
            .finish(identity, completion, error, self.clock.now_ms())?;
        drop(guard);
        drop(gate);
        self.wake.wake();
        Ok(result)
    }
}

impl ShutdownHook for LiveclipService {
    fn begin_drain(&self) -> TaskResult<DrainProgress> {
        let mut gate = self.lifecycle()?;
        if !*gate {
            self.store.begin_drain(self.clock.now_ms())?;
            *gate = true;
            drop(gate);
            self.wake.wake();
        } else {
            drop(gate);
        }
        self.drain_progress()
    }

    fn drain_progress(&self) -> TaskResult<DrainProgress> {
        let gate = self.lifecycle()?;
        let snapshot = self.store.snapshot()?;
        let recordings_pending = snapshot
            .active_tasks
            .iter()
            .filter(|task| {
                task.kind == TaskKind::Recording
                    && matches!(
                        task.state,
                        TaskState::Running | TaskState::Stopping | TaskState::Recovering
                    )
            })
            .count() as u64;
        let workers_pending = snapshot.summary.active;
        Ok(DrainProgress {
            accepting_tasks: !*gate,
            recordings_pending,
            workers_pending,
            complete: *gate && workers_pending == 0,
        })
    }
}

impl LiveclipService {
    pub fn legacy_import_progress(&self, task_id: &str) -> TaskResult<LegacyImportProgress> {
        self.store.legacy_import_progress(task_id)
    }

    pub fn legacy_import_mapping(
        &self,
        source: &LegacyImportSource<'_>,
        content_sha256: &str,
    ) -> TaskResult<Option<LegacyImportMapping>> {
        self.store.legacy_import_mapping(source, content_sha256)
    }

    pub fn commit_legacy_import_batch(
        &self,
        identity: &TaskFence,
        expected_next_record: u64,
        limit: u32,
    ) -> TaskResult<LegacyImportProgress> {
        self.mutate(|now| {
            self.store
                .commit_legacy_import_batch(identity, expected_next_record, limit, now)
        })
    }
}

impl LegacyImportService for LiveclipService {
    fn submit_import(
        &self,
        request_id: &str,
        preview: &LegacyPreview,
        selected_record_indices: &[u32],
    ) -> TaskResult<SubmissionReceipt> {
        validate_external_request(request_id)?;
        let mut selection = selected_record_indices.to_vec();
        selection.sort_unstable();
        selection.dedup();
        if selection.is_empty() {
            return Err(fault(
                ErrorCode::InvalidInput,
                "select at least one legacy record",
            ));
        }
        let records = selection
            .iter()
            .map(|index| {
                preview.records.get(*index as usize).ok_or_else(|| {
                    fault(
                        ErrorCode::InvalidInput,
                        "legacy preview selection is invalid",
                    )
                })
            })
            .collect::<TaskResult<Vec<_>>>()?;
        let request = TaskSubmission {
            request_id: request_id.into(),
            kind: TaskKind::Import,
            input_version: 1,
            max_attempts: 3,
            input: json!({"workspace_id":preview.workspace_id,"snapshot_sha256":preview.snapshot_sha256,"records":records}),
        };
        self.mutate(|now| {
            self.store.confirm_import(
                &request,
                &preview.workspace_id,
                &preview.snapshot_sha256,
                now,
            )
        })
    }
}

pub struct EventFollower {
    interval_ms: i64,
    next_poll_ms: Option<i64>,
}

impl EventFollower {
    pub fn new(interval: Duration) -> TaskResult<Self> {
        let interval_ms = i64::try_from(interval.as_millis())
            .ok()
            .filter(|value| *value > 0)
            .ok_or_else(|| fault(ErrorCode::InvalidInput, "invalid event poll interval"))?;
        Ok(Self {
            interval_ms,
            next_poll_ms: None,
        })
    }

    /// The caller owns cursor advancement, after it has applied the returned page.
    pub fn read_if_due(
        &mut self,
        service: &dyn TaskService,
        cursor: &EventCursor,
        limit: u32,
        now_ms: i64,
        woken: bool,
    ) -> TaskResult<Option<EventRead>> {
        if !woken && self.next_poll_ms.is_some_and(|next| now_ms < next) {
            return Ok(None);
        }
        let read = service.events(cursor, limit)?;
        self.next_poll_ms = match &read {
            EventRead::Page(page) if page.next_cursor.sequence < page.high_watermark => {
                Some(now_ms)
            }
            _ => Some(now_ms.saturating_add(self.interval_ms)),
        };
        Ok(Some(read))
    }
}

pub(crate) fn fault(code: ErrorCode, message: &str) -> TaskError {
    TaskError {
        code,
        message: message.into(),
        retryable: false,
        retry_at_ms: None,
    }
}

pub(crate) fn wire_string<T: serde::Serialize>(value: T) -> TaskResult<String> {
    match serde_json::to_value(value)? {
        Value::String(value) => Ok(value),
        _ => Err(fault(ErrorCode::InvalidInput, "invalid enum value")),
    }
}

fn lease_until(now: i64, duration: Duration) -> TaskResult<i64> {
    let millis = i64::try_from(duration.as_millis())
        .ok()
        .filter(|value| *value > 0)
        .ok_or_else(|| fault(ErrorCode::InvalidInput, "invalid lease duration"))?;
    now.checked_add(millis)
        .ok_or_else(|| fault(ErrorCode::InvalidInput, "lease deadline out of range"))
}

pub(crate) fn validate_external_request(request_id: &str) -> TaskResult<()> {
    if request_id.starts_with("segment:") {
        return Err(fault(
            ErrorCode::InvalidInput,
            "request ID uses the internal dispatch namespace",
        ));
    }
    Ok(())
}
