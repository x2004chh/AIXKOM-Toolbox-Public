use crate::{ErrorCode, TaskResult, error};
use liveclip_service::{PreviousOwnerStatus, TaskFence};
use media_process::{
    Managed, WriterIdentity, WriterScope, WriterScopeGuard, WriterSession, WriterSessionReceipt,
    WriterSessionStatus,
};
use std::{
    io,
    process::{Command, Output},
    sync::Mutex,
    time::{Duration, Instant},
};

/// Command execution for L7. The control callback must be polled during execution.
pub trait ExportMediaExecutor: Send + Sync {
    fn run_checked(
        &self,
        _command: &mut Command,
        _phase: &str,
        _timeout: Duration,
        _check: &mut dyn FnMut() -> io::Result<()>,
    ) -> TaskResult<Output> {
        Err(error(
            ErrorCode::CapabilityUnavailable,
            "export executor unavailable",
        ))
    }

    /// Enables FFmpeg's interactive `q` input when the executor provides a private stdin pipe.
    fn interactive_stdin(&self) -> TaskResult<()> {
        Err(error(
            ErrorCode::CapabilityUnavailable,
            "export interactive stdin unavailable",
        ))
    }
}

pub(crate) struct DefaultExecutor;

impl ExportMediaExecutor for DefaultExecutor {
    fn run_checked(
        &self,
        command: &mut Command,
        phase: &str,
        timeout: Duration,
        check: &mut dyn FnMut() -> io::Result<()>,
    ) -> TaskResult<Output> {
        Managed::spawn(command)
            .map_err(|_| {
                error(
                    ErrorCode::CapabilityUnavailable,
                    "media tool could not start in its Job",
                )
            })?
            .finish_checked(timeout, check)
            .map_err(|_| incomplete(phase))
    }
}

/// One admitted writer for one export fence. The host's persistent scope mapping binds the
/// export ID to its scratch writers for all generations. Acquire it under the scratch guard.
pub struct ManagedExportExecutor {
    state: Mutex<Execution>,
    deadline: Instant,
}

struct Execution {
    writer: Option<WriterSession<'static>>,
    stopped: bool,
}

impl ManagedExportExecutor {
    /// The host reconciles the prior allocation and pending intents before calling `begin`.
    /// The exact preceding receipt is checked again with the scope locked before replacement.
    pub fn begin(
        scope: &WriterScope,
        owner: &TaskFence,
        previous: Option<&TaskFence>,
        deadline: Instant,
    ) -> TaskResult<Self> {
        let guard = scope
            .try_acquire()
            .map_err(|_| unverified())?
            .ok_or_else(|| error(ErrorCode::StorageBusy, "export writer scope is locked"))?;
        let previous = previous.map(writer_identity);
        if let Some(prior) = &previous
            && !matches!(
                guard.previous_session_status(prior),
                WriterSessionStatus::Reclaimed(_)
            )
        {
            return Err(unverified());
        }
        let writer = guard
            .begin_owned_writer_session(writer_identity(owner), previous.as_ref())
            .map_err(|_| unverified())?;
        Ok(Self {
            state: Mutex::new(Execution {
                writer: Some(writer),
                stopped: false,
            }),
            deadline,
        })
    }

    /// Read the exact fence from the persistent scope without overwriting its ledger.
    pub fn previous_status(
        scope: &WriterScope,
        previous: &TaskFence,
    ) -> TaskResult<PreviousOwnerStatus> {
        let Some(guard) = scope.try_acquire().map_err(|_| unverified())? else {
            return Ok(PreviousOwnerStatus::Active);
        };
        Ok(
            match guard.previous_session_status(&writer_identity(previous)) {
                WriterSessionStatus::Reclaimed(_) => PreviousOwnerStatus::Reclaimed,
                WriterSessionStatus::Unverified => PreviousOwnerStatus::Unverified,
            },
        )
    }

    /// Call after all in-process writes have been synchronized and their handles closed.
    /// Hold the returned guard until the checkpoint or terminal transaction returns.
    pub fn finish(&self) -> TaskResult<(WriterSessionReceipt, WriterScopeGuard)> {
        self.state
            .lock()
            .map_err(|_| unverified())?
            .writer
            .take()
            .ok_or_else(unverified)?
            .finish_with_scope()
            .map_err(|_| unverified())
    }
}

impl ExportMediaExecutor for ManagedExportExecutor {
    fn run_checked(
        &self,
        command: &mut Command,
        phase: &str,
        timeout: Duration,
        check: &mut dyn FnMut() -> io::Result<()>,
    ) -> TaskResult<Output> {
        let mut state = self.state.lock().map_err(|_| unverified())?;
        if state.stopped {
            return Err(incomplete(phase));
        }
        let remaining = self
            .deadline
            .saturating_duration_since(Instant::now())
            .min(timeout);
        if remaining.is_zero() {
            state.stopped = true;
            return Err(incomplete(phase));
        }
        let writer = state.writer.as_mut().ok_or_else(unverified)?;
        let result = writer.run_checked(command, remaining, check);
        if result.is_err() {
            state.stopped = true;
        }
        result.map_err(|_| incomplete(phase))
    }

    fn interactive_stdin(&self) -> TaskResult<()> {
        Ok(())
    }
}

fn writer_identity(owner: &TaskFence) -> WriterIdentity {
    WriterIdentity {
        task_id: owner.task_id.clone(),
        owner_id: owner.owner_id.clone(),
        generation: owner.generation,
        fence: owner.fence.clone(),
    }
}

fn incomplete(phase: &str) -> liveclip_service::TaskError {
    error(
        ErrorCode::VerificationFailed,
        format!("{phase} did not complete"),
    )
}

fn unverified() -> liveclip_service::TaskError {
    error(
        ErrorCode::WriterUnverified,
        "export writer reclamation is unverified",
    )
}
