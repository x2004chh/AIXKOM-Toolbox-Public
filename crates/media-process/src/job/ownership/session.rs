use std::{
    io,
    process::{Command, Output},
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use super::{
    State, WriterIdentity, WriterScopeGuard, active_processes, invalid_journal, job_members,
};
use crate::job::{Job, Managed};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriterSessionReceipt {
    pub identity: WriterIdentity,
    pub commands_started: u64,
    pub commands_exited_with_eof: u64,
    pub job_empty: bool,
}

impl WriterSessionReceipt {
    pub(super) fn valid(&self) -> bool {
        self.identity.valid()
            && self.job_empty
            && self.commands_started == self.commands_exited_with_eof
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriterSessionStatus {
    Reclaimed(WriterSessionReceipt),
    Unverified,
}

impl WriterScopeGuard {
    /// Reads the session receipt for the exact prior fence while holding the scope.
    pub fn previous_session_status(&self, prior: &WriterIdentity) -> WriterSessionStatus {
        match &self.record {
            Some(State::SessionReclaimed(receipt)) if receipt.identity == *prior => {
                WriterSessionStatus::Reclaimed(receipt.clone())
            }
            _ => WriterSessionStatus::Unverified,
        }
    }

    /// Records Pending before admitting any tool or in-process write.
    /// Reconcile the previous fence with the store before replacing its receipt.
    pub fn begin_writer_session(
        &mut self,
        identity: WriterIdentity,
        previous: Option<&WriterIdentity>,
    ) -> io::Result<WriterSession<'_>> {
        let job = self.start_session(&identity, previous)?;
        Ok(WriterSession::new(
            SessionGuard::Borrowed(self),
            job,
            identity,
        ))
    }

    /// Transfers the scope into the session so a synchronized executor can own it.
    pub fn begin_owned_writer_session(
        mut self,
        identity: WriterIdentity,
        previous: Option<&WriterIdentity>,
    ) -> io::Result<WriterSession<'static>> {
        let job = self.start_session(&identity, previous)?;
        Ok(WriterSession::new(
            SessionGuard::Owned(Box::new(self)),
            job,
            identity,
        ))
    }

    fn start_session(
        &mut self,
        identity: &WriterIdentity,
        previous: Option<&WriterIdentity>,
    ) -> io::Result<Job> {
        let eligible = match (&self.record, previous) {
            (Some(State::Fresh), None) => true,
            (Some(State::Reclaimed(receipt)), Some(prior)) => receipt.identity == *prior,
            (Some(State::SessionReclaimed(receipt)), Some(prior)) => receipt.identity == *prior,
            _ => false,
        };
        let advances = previous.is_none_or(|prior| {
            prior.task_id != identity.task_id || prior.generation < identity.generation
        });
        if !eligible || !advances || !identity.valid() {
            return Err(invalid_journal());
        }
        self.save(State::SessionPending(identity.clone()))?;
        Job::new()
    }
}

enum SessionGuard<'a> {
    Borrowed(&'a mut WriterScopeGuard),
    Owned(Box<WriterScopeGuard>),
}

/// A single KILL_ON_JOB_CLOSE Job and one ownership scope for sequential commands.
pub struct WriterSession<'a> {
    job: Job,
    guard: SessionGuard<'a>,
    identity: WriterIdentity,
    started: u64,
    drained: u64,
    stopped: bool,
}

impl<'a> WriterSession<'a> {
    fn new(guard: SessionGuard<'a>, job: Job, identity: WriterIdentity) -> Self {
        Self {
            guard,
            job,
            identity,
            started: 0,
            drained: 0,
            stopped: false,
        }
    }

    pub fn identity(&self) -> &WriterIdentity {
        &self.identity
    }

    pub fn scope_guard(&self) -> &WriterScopeGuard {
        match &self.guard {
            SessionGuard::Borrowed(guard) => guard,
            SessionGuard::Owned(guard) => guard,
        }
    }

    /// A command can return only after its root, both pipes, and the Job have drained.
    /// A timeout or a stop request closes admission for the remainder of the session.
    pub fn run_checked(
        &mut self,
        command: &mut Command,
        timeout: Duration,
        check: impl FnMut() -> io::Result<()>,
    ) -> io::Result<Output> {
        self.run_checked_input(command, timeout, &[], check)
    }

    /// One short request fits in the anonymous pipe. Keep all process lifetime,
    /// cancellation and drain checks identical to a command without a request.
    pub fn run_checked_input(
        &mut self,
        command: &mut Command,
        timeout: Duration,
        request: &[u8],
        mut check: impl FnMut() -> io::Result<()>,
    ) -> io::Result<Output> {
        if request.len() > 4096 || self.stopped || self.started != self.drained {
            return Err(invalid_journal());
        }
        check()?;
        self.started = self.started.checked_add(1).ok_or_else(invalid_journal)?;
        let mut child = Managed::spawn_member(command, &self.job, |_| Ok(()))?;
        let mut send_error = if request.is_empty() {
            None
        } else {
            child
                .child
                .as_mut()
                .and_then(|p| p.stdin.take())
                .ok_or_else(invalid_journal)
                .and_then(|mut pipe| std::io::Write::write_all(&mut pipe, request))
                .err()
        };
        let result = self
            .wait_command(&mut child, timeout, &mut || {
                if let Some(error) = send_error.take() {
                    return Err(error);
                }
                check()
            })
            .and_then(|output| match send_error {
                Some(error) => Err(error),
                None => Ok(output),
            });
        if result.is_err() && self.started != self.drained {
            self.job.terminate();
            child.release_pending();
        }
        result
    }

    fn wait_command(
        &mut self,
        managed: &mut Managed,
        timeout: Duration,
        check: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<Output> {
        let start = Instant::now();
        let mut cancelled = None;
        let mut killed = None;
        loop {
            if let Some(status) = managed.child.as_mut().unwrap().try_wait()?
                && managed.readers_finished()
                && self.job_empty()?
            {
                let (output, eof) = managed.take_output(status);
                if !eof {
                    return Err(invalid_journal());
                }
                self.drained += 1;
                return cancelled.map_or(Ok(output), |(_, error)| Err(error));
            }
            let now = Instant::now();
            if cancelled.is_none() {
                if let Err(error) = check() {
                    managed.request_stop();
                    self.stopped = true;
                    cancelled = Some((now, error));
                } else if now.duration_since(start) >= timeout {
                    self.stopped = true;
                    cancelled = Some((
                        now,
                        io::Error::new(io::ErrorKind::TimedOut, "media process timed out"),
                    ));
                    self.job.terminate();
                    killed = Some(now);
                }
            }
            if let Some((since, _)) = &cancelled
                && killed.is_none()
                && now.duration_since(*since) >= Duration::from_secs(2)
            {
                self.job.terminate();
                killed = Some(now);
            }
            if killed.is_some_and(|since| now.duration_since(since) >= Duration::from_secs(5)) {
                return Err(invalid_journal());
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn job_empty(&self) -> io::Result<bool> {
        Ok(job_members(&self.job)?.is_empty() && active_processes(&self.job)? == 0)
    }

    /// The host calls this after synchronizing and closing its own writes under the
    /// scope. Consuming the session prevents any more commands on the persisted fence.
    pub fn finish(self) -> io::Result<WriterSessionReceipt> {
        self.finish_inner().map(|(receipt, _)| receipt)
    }

    fn finish_inner(self) -> io::Result<(WriterSessionReceipt, SessionGuard<'a>)> {
        if self.started != self.drained || !self.job_empty()? {
            return Err(invalid_journal());
        }
        let receipt = WriterSessionReceipt {
            identity: self.identity,
            commands_started: self.started,
            commands_exited_with_eof: self.drained,
            job_empty: true,
        };
        let mut guard = self.guard;
        let ledger = match &mut guard {
            SessionGuard::Borrowed(ledger) => &mut **ledger,
            SessionGuard::Owned(ledger) => &mut **ledger,
        };
        if !matches!(&ledger.record, Some(State::SessionPending(prior)) if prior == &receipt.identity)
        {
            return Err(invalid_journal());
        }
        ledger.save(State::SessionReclaimed(receipt.clone()))?;
        Ok((receipt, guard))
    }
}

impl WriterSession<'static> {
    /// Commits the receipt and returns the still-held scope for the host transaction.
    pub fn finish_with_scope(self) -> io::Result<(WriterSessionReceipt, WriterScopeGuard)> {
        if !matches!(self.guard, SessionGuard::Owned(_)) {
            return Err(invalid_journal());
        }
        let (receipt, guard) = self.finish_inner()?;
        match guard {
            SessionGuard::Owned(guard) => Ok((receipt, *guard)),
            SessionGuard::Borrowed(_) => Err(invalid_journal()),
        }
    }
}
