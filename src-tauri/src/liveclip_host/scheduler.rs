use super::{
    drain::{ActivityKind, DrainGate, HostActivity, HostDrainProgress, shutting_down},
    export::PublishedSweep,
    fault,
    media_expiry::{MediaExpirySummary, MediaExpirySweep},
    storage_error,
};
use liveclip_capture::recover_recording_jobs_batch_with_held_evidence;
use liveclip_service::{
    CaptureRecoveryPort, ClaimedTask, DrainProgress, ErrorCode, ExpiredLeaseCursor,
    LiveclipService, NonCaptureRecoveryScope, RecoveryBatch, ShutdownHook, TaskKind, TaskResult,
};
use std::{
    sync::{
        Arc, Mutex, TryLockError,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};

const RECOVERY_PAGE: u32 = 8;
pub(crate) const CAPTURE_LEASE: Duration = Duration::from_secs(120);
pub(super) const WORK_LEASE: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Cursor {
    next: Option<ExpiredLeaseCursor>,
}

impl Cursor {
    fn step(
        &mut self,
        recover: impl FnOnce(Option<&ExpiredLeaseCursor>, u32) -> TaskResult<RecoveryBatch>,
    ) -> TaskResult<RecoveryBatch> {
        let batch = recover(self.next.as_ref(), RECOVERY_PAGE)?;
        self.next.clone_from(&batch.next);
        Ok(batch)
    }
}

#[derive(Default)]
struct RoundState {
    capture: Cursor,
    other: Cursor,
}

const IDLE: u8 = 0;
const ACTIVE: u8 = 1;
const UNVERIFIED: u8 = 2;

#[derive(Default)]
struct Slot(Arc<AtomicU8>);

impl Slot {
    fn reserve(&self) -> Option<ExecutionSlot> {
        self.0
            .compare_exchange(IDLE, ACTIVE, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| ExecutionSlot {
                active: Arc::clone(&self.0),
            })
    }
}

/// Keep this reservation alive until the worker and all of its process and I/O work have ended.
pub(crate) struct ExecutionSlot {
    active: Arc<AtomicU8>,
}

impl ExecutionSlot {
    pub(super) fn retain_unverified(&mut self) {
        self.active.store(UNVERIFIED, Ordering::Release);
    }
}

impl Drop for ExecutionSlot {
    fn drop(&mut self) {
        let _ = self
            .active
            .compare_exchange(ACTIVE, IDLE, Ordering::AcqRel, Ordering::Acquire);
    }
}

pub(crate) struct ClaimedWork {
    pub task: ClaimedTask,
    pub slot: ExecutionSlot,
}

pub(crate) struct DispatchRound {
    pub capture: Option<TaskResult<RecoveryBatch>>,
    pub other: TaskResult<RecoveryBatch>,
    pub export: Option<ExportPass>,
    pub claims: Vec<TaskResult<ClaimedWork>>,
    pub media_expiry: Option<TaskResult<MediaExpirySummary>>,
}

/// Run on an independent blocking executor. Owning this ticket reserves the only export slot.
/// An outstanding recovery page is resolved before this pass attempts an export claim.
pub(crate) struct ExportPass {
    service: Arc<LiveclipService>,
    owner_id: String,
    sweep: Option<Arc<PublishedSweep>>,
    claim_enabled: bool,
    gate: Arc<DrainGate>,
    cursor: Arc<Mutex<ExportCursor>>,
    slot: ExecutionSlot,
}

impl ExportPass {
    pub(crate) fn run(self) -> TaskResult<(RecoveryBatch, Option<ClaimedWork>)> {
        if self.gate.stop_requested() {
            return Ok((RecoveryBatch::default(), None));
        }
        let mut cursor = self
            .cursor
            .lock()
            .map_err(|_| storage_error("liveclip_export_recovery_lock_failed"))?;
        let batch = cursor.recovery.step(|after, limit| {
            self.service.recover_non_capture_expired_batch(
                NonCaptureRecoveryScope::Export,
                after,
                limit,
            )
        })?;
        if !self.gate.stop_requested()
            && batch.next.is_none()
            && let Some(sweep) = &self.sweep
        {
            cursor.published = sweep.page(cursor.published.as_deref(), RECOVERY_PAGE)?;
        }
        let work = if !self.gate.stop_requested() && batch.next.is_none() && self.claim_enabled {
            self.service
                .claim_kinds(&self.owner_id, WORK_LEASE, &[TaskKind::Export])?
                .map(|task| ClaimedWork {
                    task,
                    slot: self.slot,
                })
        } else {
            None
        };
        Ok((batch, work))
    }
}

#[derive(Default)]
struct ExportCursor {
    recovery: Cursor,
    published: Option<String>,
}

pub(crate) struct Scheduler {
    service: Arc<LiveclipService>,
    capture_recovery: Option<Arc<dyn CaptureRecoveryPort>>,
    state: Mutex<RoundState>,
    export_cursor: Arc<Mutex<ExportCursor>>,
    published_sweep: Option<Arc<PublishedSweep>>,
    media_expiry: Option<Arc<MediaExpirySweep>>,
    gate: Arc<DrainGate>,
    round: Slot,
    recording: Slot,
    speech: Slot,
    export: Slot,
    short_work: Slot,
    source: Slot,
    owner_id: String,
}

impl Scheduler {
    pub(super) fn new(
        service: Arc<LiveclipService>,
        capture_recovery: Option<Arc<dyn CaptureRecoveryPort>>,
    ) -> Self {
        Self {
            service,
            capture_recovery,
            state: Mutex::default(),
            export_cursor: Arc::default(),
            published_sweep: None,
            media_expiry: None,
            gate: Arc::default(),
            round: Slot::default(),
            recording: Slot::default(),
            speech: Slot::default(),
            export: Slot::default(),
            short_work: Slot::default(),
            source: Slot::default(),
            owner_id: uuid::Uuid::new_v4().to_string(),
        }
    }

    pub(super) fn with_export_sweep(mut self, sweep: PublishedSweep) -> Self {
        self.published_sweep = Some(Arc::new(sweep));
        self
    }

    pub(super) fn with_media_expiry_sweep(mut self, sweep: Arc<MediaExpirySweep>) -> Self {
        self.media_expiry = Some(sweep);
        self
    }

    /// The initial dispatch runs the startup sweep. Later rounds run it when the interval elapses.
    /// A round is single-flight. The caller supplies only kinds with attached, enabled runners.
    /// Capture and Other each advance one page, then the independent export pass is reserved.
    pub(crate) fn dispatch_round(&self, enabled: &[TaskKind]) -> TaskResult<DispatchRound> {
        let _round = self
            .gate
            .admitting(|| self.round.reserve())
            .ok_or_else(|| {
                if self.gate.stop_requested() {
                    shutting_down()
                } else {
                    fault(ErrorCode::StorageBusy, "liveclip_dispatch_busy", true)
                }
            })?;
        let mut state = match self.state.try_lock() {
            Ok(state) => state,
            Err(TryLockError::WouldBlock) => {
                return Err(fault(
                    ErrorCode::StorageBusy,
                    "liveclip_dispatch_busy",
                    true,
                ));
            }
            Err(TryLockError::Poisoned(_)) => {
                return Err(storage_error("liveclip_dispatch_lock_failed"));
            }
        };

        let capture = self.capture_recovery.as_ref().map(|adapter| {
            state.capture.step(|after, limit| {
                recover_recording_jobs_batch_with_held_evidence(
                    &self.service,
                    adapter.as_ref(),
                    after,
                    limit,
                )
            })
        });
        let other = state.other.step(|after, limit| {
            self.service.recover_non_capture_expired_batch(
                NonCaptureRecoveryScope::Other,
                after,
                limit,
            )
        });
        let claim_enabled = enabled.contains(&TaskKind::Export);
        let export = if claim_enabled || self.published_sweep.is_some() {
            self.gate
                .admitting(|| self.export.reserve())
                .map(|slot| ExportPass {
                    service: Arc::clone(&self.service),
                    owner_id: self.owner_id.clone(),
                    cursor: Arc::clone(&self.export_cursor),
                    sweep: self.published_sweep.clone(),
                    claim_enabled,
                    gate: Arc::clone(&self.gate),
                    slot,
                })
        } else {
            None
        };
        let mut claims = Vec::with_capacity(4);
        if capture.as_ref().is_some_and(Result::is_ok) {
            claims.extend(self.claim(
                &self.recording,
                enabled,
                &[TaskKind::Recording],
                CAPTURE_LEASE,
            ));
        }
        if other.is_ok() {
            claims.extend(self.claim(&self.source, enabled, &[TaskKind::Monitor], WORK_LEASE));
            claims.extend(self.claim(
                &self.short_work,
                enabled,
                &[TaskKind::Import, TaskKind::Rules],
                WORK_LEASE,
            ));
            claims.extend(self.claim(&self.speech, enabled, &[TaskKind::Transcribe], WORK_LEASE));
        }
        // The sweep's store transitions are durable and recoverable once it returns, so the
        // activity completes on Ok and Err alike; only an unwinding sweep stays unverified.
        let media_expiry = self.media_expiry.as_ref().and_then(|sweep| {
            let activity = self.register_critical_write().ok()?;
            let outcome = sweep.run_if_due();
            activity.complete();
            outcome
        });
        Ok(DispatchRound {
            media_expiry,
            capture,
            other,
            export,
            claims,
        })
    }

    /// Observation and Monitor tasks share the bounded source executor.
    pub(crate) fn try_reserve_source(&self) -> Option<ExecutionSlot> {
        self.gate.admitting(|| self.source.reserve())
    }

    pub(crate) fn register_listener(&self) -> TaskResult<HostActivity> {
        self.gate.register(ActivityKind::Listener)
    }

    pub(crate) fn register_critical_write(&self) -> TaskResult<HostActivity> {
        self.gate.register(ActivityKind::CriticalWrite)
    }

    pub(crate) fn begin_drain(&self) -> TaskResult<HostDrainProgress> {
        self.gate.close()?;
        self.aggregate(self.service.begin_drain()?)
    }

    pub(crate) fn drain_progress(&self) -> TaskResult<HostDrainProgress> {
        self.aggregate(self.service.drain_progress()?)
    }

    fn aggregate(&self, service: DrainProgress) -> TaskResult<HostDrainProgress> {
        let slots = [
            &self.round,
            &self.recording,
            &self.speech,
            &self.export,
            &self.short_work,
            &self.source,
        ];
        let mut occupied = 0;
        let mut unverified = 0;
        for slot in slots {
            let state = slot.0.load(Ordering::Acquire);
            occupied += usize::from(state != IDLE);
            unverified += usize::from(state == UNVERIFIED);
        }
        self.gate.progress(service, occupied, unverified)
    }

    fn claim(
        &self,
        lane: &Slot,
        enabled: &[TaskKind],
        lane_kinds: &[TaskKind],
        lease: Duration,
    ) -> Option<TaskResult<ClaimedWork>> {
        let kinds: Vec<_> = lane_kinds
            .iter()
            .copied()
            .filter(|kind| enabled.contains(kind))
            .collect();
        if kinds.is_empty() {
            return None;
        }
        let slot = self.gate.admitting(|| lane.reserve())?;
        self.service
            .claim_kinds(&self.owner_id, lease, &kinds)
            .map(|claim| claim.map(|task| ClaimedWork { task, slot }))
            .transpose()
    }
}
