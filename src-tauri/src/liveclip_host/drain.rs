use super::{fault, storage_error};
use liveclip_service::{DrainProgress, ErrorCode, TaskResult};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub(super) struct DrainGate(Mutex<LocalActivity>);

#[derive(Default)]
struct LocalActivity {
    draining: bool,
    listeners: usize,
    critical_writes: usize,
    unverified: usize,
}

#[derive(Clone, Copy)]
pub(super) enum ActivityKind {
    Listener,
    CriticalWrite,
}

impl LocalActivity {
    fn pending(&mut self, kind: ActivityKind) -> &mut usize {
        match kind {
            ActivityKind::Listener => &mut self.listeners,
            ActivityKind::CriticalWrite => &mut self.critical_writes,
        }
    }
}

impl DrainGate {
    pub(super) fn close(&self) -> TaskResult<()> {
        self.0.lock().map_err(|_| lock_error())?.draining = true;
        Ok(())
    }

    /// The action only reserves an in-memory execution slot. It must not do I/O.
    pub(super) fn admitting<T>(&self, reserve: impl FnOnce() -> Option<T>) -> Option<T> {
        let state = self.0.lock().ok()?;
        if state.draining { None } else { reserve() }
    }

    pub(super) fn stop_requested(&self) -> bool {
        self.0.lock().map_or(true, |state| state.draining)
    }

    pub(super) fn register(self: &Arc<Self>, kind: ActivityKind) -> TaskResult<HostActivity> {
        let mut state = self.0.lock().map_err(|_| lock_error())?;
        if state.draining {
            return Err(shutting_down());
        }
        let pending = state.pending(kind);
        *pending = pending
            .checked_add(1)
            .ok_or_else(|| storage_error("liveclip_activity_count_exhausted"))?;
        Ok(HostActivity {
            gate: self.clone(),
            kind,
            complete: false,
        })
    }

    pub(super) fn progress(
        &self,
        service: DrainProgress,
        occupied: usize,
        unverified: usize,
    ) -> TaskResult<HostDrainProgress> {
        let state = self.0.lock().map_err(|_| lock_error())?;
        let unverified = state.unverified.saturating_add(unverified);
        Ok(HostDrainProgress {
            complete: state.draining
                && service.complete
                && occupied == 0
                && state.listeners == 0
                && state.critical_writes == 0
                && unverified == 0,
            accepting_work: !state.draining && service.accepting_tasks,
            service,
            occupied_slots: occupied,
            listeners_pending: state.listeners,
            critical_writes_pending: state.critical_writes,
            unverified,
        })
    }
}

/// A listener owner completes this after joins/EOF. A writer completes after its durable receipt.
pub(crate) struct HostActivity {
    gate: Arc<DrainGate>,
    kind: ActivityKind,
    complete: bool,
}

impl HostActivity {
    pub(crate) fn stop_requested(&self) -> bool {
        self.gate.stop_requested()
    }

    pub(crate) fn complete(mut self) {
        self.complete = true;
    }
}

impl Drop for HostActivity {
    fn drop(&mut self) {
        if let Ok(mut state) = self.gate.0.lock() {
            *state.pending(self.kind) -= 1;
            if !self.complete {
                state.unverified = state.unverified.saturating_add(1);
            }
        }
    }
}

pub(crate) struct HostDrainProgress {
    pub service: DrainProgress,
    pub accepting_work: bool,
    pub occupied_slots: usize,
    pub listeners_pending: usize,
    pub critical_writes_pending: usize,
    pub unverified: usize,
    pub complete: bool,
}

pub(super) fn shutting_down() -> liveclip_service::TaskError {
    fault(ErrorCode::ShuttingDown, "liveclip_host_draining", false)
}

fn lock_error() -> liveclip_service::TaskError {
    storage_error("liveclip_drain_activity_unavailable")
}
