use crate::{
    runtime::{fault, wire_string},
    *,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureTermination {
    DiskLow,
    DbNoSpace,
    SourceEnded,
    Interrupted { retry_at_ms: Option<i64> },
    Exited(CaptureExit),
}

impl LiveclipService {
    /// Completes a capture with its specific terminal status and preserves the persisted stop decision.
    pub fn finish_capture_with(
        &self,
        identity: &TaskFence,
        terminal: CaptureTermination,
    ) -> TaskResult<()> {
        self.finish_capture_with_binding(identity, terminal, None)
    }

    pub fn finish_capture_with_guard(
        &self,
        identity: &TaskFence,
        terminal: CaptureTermination,
        writer: &dyn ScopedWriterGuard,
    ) -> TaskResult<()> {
        self.finish_capture_with_binding(
            identity,
            terminal,
            Some(crate::files::capture_writer_binding(writer)?),
        )
    }

    fn finish_capture_with_binding(
        &self,
        identity: &TaskFence,
        terminal: CaptureTermination,
        binding: Option<CaptureWriterBinding<'_>>,
    ) -> TaskResult<()> {
        let before = self
            .store
            .recording_work(identity, self.clock.now_ms())?
            .view;
        let finish = |exit| {
            if binding.is_some() {
                self.finish_capture_bound(identity, exit, binding)?;
                self.wake.wake();
                Ok(())
            } else {
                self.finish_capture(identity, exit)
            }
        };
        let outcome = match terminal {
            CaptureTermination::SourceEnded => finish(CaptureExit::NaturalEnd),
            CaptureTermination::Exited(exit) => finish(exit),
            other => {
                if let Some(binding) = binding {
                    self.store
                        .finish_capture_failure_guarded(
                            identity,
                            &terminal_error(other),
                            binding,
                            self.clock.now_ms(),
                        )
                        .map(|_| self.wake.wake())
                } else {
                    self.finish_capture_error(identity, terminal_error(other))
                }
            }
        };
        match outcome {
            Err(error) if error.code == ErrorCode::DiskFull => {
                self.unwritten_capture_status
                    .lock()
                    .map_err(|_| status_lock_error())?
                    .insert(before.recording_id, before.revision);
                self.wake.wake();
                Err(fault(
                    ErrorCode::DbNoSpace,
                    "capture status could not be written because SQLite is out of space",
                ))
            }
            outcome => {
                if outcome.is_ok() {
                    self.unwritten_capture_status
                        .lock()
                        .map_err(|_| status_lock_error())?
                        .remove(&before.recording_id);
                }
                outcome
            }
        }
    }

    fn finish_capture_error(&self, identity: &TaskFence, error: TaskError) -> TaskResult<()> {
        let scope = self
            .write_scope(&identity.task_id)?
            .ok_or_else(|| fault(ErrorCode::InvalidInput, "missing capture write scope"))?;
        let guard = self.ownership.acquire(&scope)?;
        self.store
            .finish_capture_failure(identity, &error, self.clock.now_ms())?;
        drop(guard);
        self.wake.wake();
        Ok(())
    }

    pub fn begin_gap(
        &self,
        identity: &TaskFence,
        key: &str,
        observation: &GapObservation,
    ) -> TaskResult<String> {
        let gap = StoredGap {
            observed_at_ms: observation.observed_at_ms,
            end_ms: observation.end_ms,
            time_basis: wire_string(observation.time_basis)?,
            reason: observation.reason.clone(),
        };
        let id = self
            .store
            .begin_capture_gap(identity, key, &gap, self.clock.now_ms())?;
        self.wake.wake();
        Ok(id)
    }

    pub fn end_gap(&self, identity: &TaskFence, gap_id: &str, end_ms: u64) -> TaskResult<()> {
        self.store
            .end_capture_gap(identity, gap_id, end_ms, self.clock.now_ms())?;
        self.wake.wake();
        Ok(())
    }

    pub fn capture_status(&self, recording_id: &str) -> TaskResult<CaptureReadView> {
        let mut view = self.store.capture_read_view(recording_id)?;
        self.project_unwritten_capture_status(&mut view)?;
        Ok(view)
    }

    pub fn capture_status_with_association(
        &self,
        recording_id: &str,
    ) -> TaskResult<CaptureStatusWithAssociation> {
        let mut status = self.store.capture_status_with_association(recording_id)?;
        self.project_unwritten_capture_status(&mut status.capture)?;
        Ok(status)
    }

    fn project_unwritten_capture_status(&self, view: &mut CaptureReadView) -> TaskResult<()> {
        let recording_id = &view.recording.recording_id;
        let mut unwritten = self
            .unwritten_capture_status
            .lock()
            .map_err(|_| status_lock_error())?;
        if let Some(revision) = unwritten.get(recording_id) {
            if *revision == view.recording.revision {
                view.disk_state = CaptureDiskState::DbNoSpace;
                view.terminal = Some(CaptureTerminalReason::DbNoSpace);
            } else {
                unwritten.remove(recording_id);
            }
        }
        Ok(())
    }

    pub fn recording_gaps(&self, recording_id: &str) -> TaskResult<Vec<CaptureGapView>> {
        Ok(self.capture_status(recording_id)?.gaps)
    }

    pub fn recording_disk_state(&self, recording_id: &str) -> TaskResult<CaptureDiskState> {
        Ok(self.capture_status(recording_id)?.disk_state)
    }
}

fn terminal_error(terminal: CaptureTermination) -> TaskError {
    match terminal {
        CaptureTermination::DiskLow => {
            fault(ErrorCode::DiskLow, "capture stopped on low disk space")
        }
        CaptureTermination::DbNoSpace => fault(
            ErrorCode::DbNoSpace,
            "capture stopped because SQLite is out of space",
        ),
        CaptureTermination::Interrupted { retry_at_ms } => TaskError {
            retryable: retry_at_ms.is_some(),
            retry_at_ms,
            ..fault(ErrorCode::Interrupted, "capture interrupted")
        },
        CaptureTermination::SourceEnded | CaptureTermination::Exited(_) => {
            unreachable!("successful exit is handled separately")
        }
    }
}

fn status_lock_error() -> TaskError {
    fault(
        ErrorCode::StorageUnavailable,
        "capture status lock unavailable",
    )
}
