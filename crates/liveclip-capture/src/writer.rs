use crate::error;
use liveclip_service::{
    ErrorCode, PreviousOwnerStatus, ScopedWriterGuard, TaskFence, TaskResult, WriteScope,
    WriterGuard,
};
use media_process::{WriterSession, WriterSessionReceipt};
use std::{
    io,
    process::{Command, Output},
    time::Duration,
};

pub trait CaptureWriterSession {
    fn begin(&mut self) -> TaskResult<()> {
        Err(unavailable())
    }

    fn guard(&self) -> TaskResult<&dyn ScopedWriterGuard> {
        Err(unavailable())
    }

    fn run_command(
        &mut self,
        _command: &mut Command,
        _timeout: Duration,
        _check: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<Output> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "capture writer commands unavailable",
        ))
    }

    /// Called under the staging lock after capture has closed its in-process writes.
    fn complete(&mut self) -> TaskResult<()> {
        Err(unavailable())
    }
}

struct BoundOwner {
    scope: WriteScope,
    owner: TaskFence,
    receipt: Option<WriterSessionReceipt>,
}

impl WriterGuard for BoundOwner {
    fn previous_owner_status(&self, prior: &TaskFence) -> TaskResult<PreviousOwnerStatus> {
        Ok(if self.receipt.is_some() && self.owner == *prior {
            PreviousOwnerStatus::Reclaimed
        } else {
            PreviousOwnerStatus::Unverified
        })
    }
}

impl ScopedWriterGuard for BoundOwner {
    fn scope(&self) -> TaskResult<&WriteScope> {
        Ok(&self.scope)
    }

    fn owner(&self) -> TaskResult<&TaskFence> {
        Ok(&self.owner)
    }
}

/// The host supplies the broadcast scope from its durable ownership mapping.
pub struct ManagedCaptureWriter<'a> {
    session: Option<WriterSession<'a>>,
    started: bool,
    binding: BoundOwner,
}

impl<'a> ManagedCaptureWriter<'a> {
    pub fn new(
        session: WriterSession<'a>,
        scope: WriteScope,
        owner: TaskFence,
    ) -> TaskResult<Self> {
        let identity = session.identity();
        if !matches!(scope, WriteScope::Broadcast { .. })
            || identity.task_id != owner.task_id
            || identity.owner_id != owner.owner_id
            || identity.generation != owner.generation
            || identity.fence != owner.fence
        {
            return Err(error(
                ErrorCode::WriterUnverified,
                "capture session identity differs from its writer",
            ));
        }
        Ok(Self {
            session: Some(session),
            started: false,
            binding: BoundOwner {
                scope,
                owner,
                receipt: None,
            },
        })
    }

    pub fn receipt(&self) -> Option<&WriterSessionReceipt> {
        self.binding.receipt.as_ref()
    }
}

impl CaptureWriterSession for ManagedCaptureWriter<'_> {
    fn begin(&mut self) -> TaskResult<()> {
        if self.started || self.session.is_none() {
            return Err(error(
                ErrorCode::WriterUnverified,
                "capture writer session is already used",
            ));
        }
        self.started = true;
        Ok(())
    }

    fn guard(&self) -> TaskResult<&dyn ScopedWriterGuard> {
        Ok(&self.binding)
    }

    fn run_command(
        &mut self,
        command: &mut Command,
        timeout: Duration,
        check: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<Output> {
        self.session
            .as_mut()
            .ok_or_else(|| io::Error::other("capture session is closed"))?
            .run_checked(command, timeout, check)
    }

    fn complete(&mut self) -> TaskResult<()> {
        let session = self.session.take().ok_or_else(unavailable)?;
        self.binding.receipt = Some(session.finish().map_err(|_| {
            error(
                ErrorCode::WriterUnverified,
                "capture writer release could not be verified",
            )
        })?);
        Ok(())
    }
}

fn unavailable() -> liveclip_service::TaskError {
    error(
        ErrorCode::CapabilityUnavailable,
        "capture writer session unavailable",
    )
}
