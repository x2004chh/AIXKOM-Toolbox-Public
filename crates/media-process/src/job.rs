use std::{
    io::{self, Read, Write},
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    process::{Child, Command, ExitStatus, Output, Stdio},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    System::{Diagnostics::ToolHelp::*, JobObjects::*, Threading::*},
};
mod ownership;
mod platform;

pub use ownership::{
    JobObservation, ManagedWriter, WriterIdentity, WriterReclaimEvidence, WriterScope,
    WriterScopeGuard, WriterSession, WriterSessionReceipt, WriterSessionStatus, WriterStatus,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpawnStage {
    BeforeSpawn,
    BeforeAssign(u32),
    BeforeResume(u32),
    AfterResume,
}

struct Job(OwnedHandle);
impl Job {
    fn new() -> io::Result<Self> {
        // SAFETY: pointers refer to initialized structures for the full synchronous calls;
        // job is non-inheritable, owned by this guard, child is suspended until assignment.
        unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: CreateJobObjectW returned a new, non-null owned handle.
            let j = Job(OwnedHandle::from_raw_handle(h));
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                &info as *const _ as _,
                std::mem::size_of_val(&info) as u32,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(j)
        }
    }

    fn raw(&self) -> HANDLE {
        self.0.as_raw_handle()
    }

    fn assign(&self, child: &Child) -> io::Result<()> {
        // SAFETY: both handles are valid for the call, and the child is still suspended.
        if unsafe { AssignProcessToJobObject(self.raw(), child.as_raw_handle() as _) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn terminate(&self) {
        // SAFETY: this guard owns a valid Job that contains only this task tree.
        unsafe {
            TerminateJobObject(self.raw(), 1);
        }
    }
}
#[derive(Default)]
struct Drained {
    bytes: Vec<u8>,
    eof: bool,
}
fn drain(mut r: impl Read + Send + 'static) -> JoinHandle<Drained> {
    thread::spawn(move || {
        let mut result = Drained::default();
        let mut b = [0; 8192];
        while let Ok(n) = r.read(&mut b) {
            if n == 0 {
                result.eof = true;
                break;
            }
            let keep = n.min((1024 * 1024usize).saturating_sub(result.bytes.len()));
            result.bytes.extend_from_slice(&b[..keep]);
        }
        result
    })
}
fn pipe_drain_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "recording pipe drain was not confirmed",
    )
}
/// Recording-only deadlines. The ordinary media process API keeps its own timeouts.
#[derive(Clone, Copy)]
struct RecordingStopPolicy {
    pub grace: Duration,
    pub extension: Duration,
    pub reclaim: Duration,
}

impl Default for RecordingStopPolicy {
    fn default() -> Self {
        Self {
            grace: Duration::from_secs(10),
            extension: Duration::from_secs(5),
            reclaim: Duration::from_secs(5),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingStopStage {
    GracefulRequested,
    GracePeriodExpired,
    JobTerminationRequested,
    Unverified,
}

pub enum RecordingEnd {
    /// The direct process exited and its pipes drained. This is not a Job inventory.
    Exited {
        output: Output,
        stopped_by: Option<io::Error>,
    },
    /// A Job termination or pipe drain could not prove the entire tree exited.
    Unverified {
        output: Option<Output>,
        stopped_by: io::Error,
        pipes_eof: bool,
    },
}

impl RecordingEnd {
    pub fn is_unverified(&self) -> bool {
        matches!(self, Self::Unverified { .. })
    }

    pub fn pipes_eof(&self) -> bool {
        match self {
            Self::Exited { .. } => true,
            Self::Unverified { pipes_eof, .. } => *pipes_eof,
        }
    }

    pub fn output(&self) -> Option<&Output> {
        match self {
            Self::Exited { output, .. } => Some(output),
            Self::Unverified { output, .. } => output.as_ref(),
        }
    }

    pub fn into_result(self) -> io::Result<Output> {
        match self {
            Self::Exited { output, stopped_by } => stopped_by.map_or(Ok(output), Err),
            Self::Unverified { stopped_by, .. } => {
                Err(io::Error::new(io::ErrorKind::TimedOut, stopped_by))
            }
        }
    }
}

impl RecordingStopStage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GracefulRequested => "graceful_requested",
            Self::GracePeriodExpired => "grace_period_expired",
            Self::JobTerminationRequested => "job_termination_requested",
            Self::Unverified => "unverified",
        }
    }
}

fn resume_suspended(child: &Child) -> io::Result<()> {
    // SAFETY: the child handle remains alive and the suspended child cannot spawn threads.
    // The snapshot and the thread handle opened for this child are closed on every path.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut entry = THREADENTRY32 {
            dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut ok = Thread32First(snap, &mut entry);
        let mut resumed = false;
        while ok != 0 {
            if entry.th32OwnerProcessID == child.id() {
                let h = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                if !h.is_null() {
                    resumed = ResumeThread(h) != u32::MAX;
                    CloseHandle(h);
                }
                break;
            }
            ok = Thread32Next(snap, &mut entry);
        }
        CloseHandle(snap);
        if !resumed {
            return Err(io::Error::other("cannot resume assigned child"));
        }
        Ok(())
    }
}

pub struct Managed {
    child: Option<Child>,
    job: Option<Job>,
    out: Option<JoinHandle<Drained>>,
    err: Option<JoinHandle<Drained>>,
}
impl Managed {
    pub fn spawn(c: &mut Command) -> io::Result<Self> {
        Self::spawn_with(c, |_| Ok(()))
    }

    fn spawn_with(
        c: &mut Command,
        stage: impl FnMut(SpawnStage) -> io::Result<()>,
    ) -> io::Result<Self> {
        let job = Job::new()?;
        let mut managed = Self::spawn_member(c, &job, stage)?;
        managed.job = Some(job);
        Ok(managed)
    }

    fn spawn_member(
        c: &mut Command,
        job: &Job,
        mut stage: impl FnMut(SpawnStage) -> io::Result<()>,
    ) -> io::Result<Self> {
        stage(SpawnStage::BeforeSpawn)?;
        let mut child = c
            .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let result = (|| {
            stage(SpawnStage::BeforeAssign(child.id()))?;
            job.assign(&child)?;
            stage(SpawnStage::BeforeResume(child.id()))?;
            resume_suspended(&child)?;
            stage(SpawnStage::AfterResume)
        })();
        if let Err(e) = result {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        let out = Some(drain(child.stdout.take().unwrap()));
        let err = Some(drain(child.stderr.take().unwrap()));
        Ok(Self {
            child: Some(child),
            job: None,
            out,
            err,
        })
    }
    pub fn id(&self) -> u32 {
        self.child.as_ref().unwrap().id()
    }
    pub fn stop(mut self, grace: Duration) -> io::Result<Output> {
        self.request_stop();
        self.finish(grace)
    }
    pub fn finish(self, timeout: Duration) -> io::Result<Output> {
        self.finish_checked(timeout, || Ok(()))
    }
    pub fn finish_checked(
        mut self,
        timeout: Duration,
        mut check: impl FnMut() -> io::Result<()>,
    ) -> io::Result<Output> {
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.as_mut().unwrap().try_wait()? {
                // Release inherited pipe handles before waiting for the readers.
                self.terminate_job();
                return Ok(self.take_output(status).0);
            }
            if let Err(error) = check() {
                let _ = self.stop(Duration::from_secs(2));
                return Err(error);
            }
            if start.elapsed() >= timeout {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "media process timed out",
                ));
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    /// Drives an opted-in recording process. The observer receives stages on this worker thread.
    pub fn finish_recording(
        mut self,
        timeout: Duration,
        mut check: impl FnMut() -> io::Result<()>,
        mut force_requested: impl FnMut() -> bool,
        mut observe: impl FnMut(RecordingStopStage),
    ) -> io::Result<RecordingEnd> {
        let policy = RecordingStopPolicy::default();
        let started = Instant::now();
        let mut stop: Option<(Instant, io::Error)> = None;
        let mut grace_reported = false;
        let mut force_at = None;
        let mut drain_at = None;
        let mut status = None;
        loop {
            let now = Instant::now();
            if status.is_none() {
                status = self.child.as_mut().unwrap().try_wait()?;
                if status.is_some() {
                    if force_at.is_none() {
                        self.terminate_job();
                    }
                    drain_at = Some(now);
                }
            }
            if force_at.is_none()
                && let Some(status) = status
                && self.readers_finished()
            {
                let (output, pipes_eof) = self.take_output(status);
                let stopped_by = stop.map(|(_, error)| error);
                if pipes_eof {
                    return Ok(RecordingEnd::Exited { output, stopped_by });
                }
                observe(RecordingStopStage::Unverified);
                return Ok(RecordingEnd::Unverified {
                    output: Some(output),
                    stopped_by: stopped_by.unwrap_or_else(pipe_drain_error),
                    pipes_eof,
                });
            }
            if force_at.is_none() && status.is_none() {
                if force_requested() {
                    stop.get_or_insert_with(|| {
                        (
                            now,
                            io::Error::new(
                                io::ErrorKind::Interrupted,
                                "recording force stop requested",
                            ),
                        )
                    });
                    self.terminate_job();
                    force_at = Some(now);
                    observe(RecordingStopStage::JobTerminationRequested);
                } else if stop.is_none() {
                    let requested = check().err().or_else(|| {
                        (now.duration_since(started) >= timeout).then(|| {
                            io::Error::new(io::ErrorKind::TimedOut, "recording process timed out")
                        })
                    });
                    if let Some(error) = requested {
                        self.request_stop();
                        stop = Some((now, error));
                        observe(RecordingStopStage::GracefulRequested);
                    }
                }
                if let Some((since, _)) = &stop
                    && force_at.is_none()
                {
                    let elapsed = now.duration_since(*since);
                    if !grace_reported && elapsed >= policy.grace {
                        grace_reported = true;
                        observe(RecordingStopStage::GracePeriodExpired);
                    }
                    if elapsed >= policy.grace.saturating_add(policy.extension) {
                        self.terminate_job();
                        force_at = Some(now);
                        observe(RecordingStopStage::JobTerminationRequested);
                    }
                }
            }
            if force_at
                .or(drain_at)
                .is_some_and(|since| now.duration_since(since) >= policy.reclaim)
            {
                let captured = status
                    .filter(|_| self.readers_finished())
                    .map(|status| self.take_output(status));
                let (output, pipes_eof) =
                    captured.map_or((None, false), |(output, eof)| (Some(output), eof));
                if output.is_none() {
                    self.release_pending();
                }
                observe(RecordingStopStage::Unverified);
                let stopped_by = stop
                    .map(|(_, error)| error)
                    .unwrap_or_else(pipe_drain_error);
                return Ok(RecordingEnd::Unverified {
                    output,
                    stopped_by,
                    pipes_eof,
                });
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn request_stop(&mut self) {
        if let Some(mut stdin) = self.child.as_mut().unwrap().stdin.take() {
            let _ = stdin.write_all(b"q\n");
        }
    }

    fn terminate_job(&self) {
        if let Some(job) = &self.job {
            job.terminate();
        }
    }

    fn readers_finished(&self) -> bool {
        self.out.as_ref().is_none_or(JoinHandle::is_finished)
            && self.err.as_ref().is_none_or(JoinHandle::is_finished)
    }

    fn take_output(&mut self, status: ExitStatus) -> (Output, bool) {
        let out = self.out.take().unwrap().join().unwrap_or_default();
        let err = self.err.take().unwrap().join().unwrap_or_default();
        (
            Output {
                status,
                stdout: out.bytes,
                stderr: err.bytes,
            },
            out.eof && err.eof,
        )
    }

    fn release_pending(&mut self) {
        // Closing the last Job handle invokes kill-on-close before detaching any waits.
        drop(self.job.take());
        let mut child = self.child.take();
        let out = self.out.take();
        let err = self.err.take();
        let _ = thread::Builder::new()
            .name("recording-reap".into())
            .spawn(move || {
                if let Some(child) = &mut child {
                    let _ = child.wait();
                }
                for reader in [out, err].into_iter().flatten() {
                    let _ = reader.join();
                }
            });
    }
}
impl Drop for Managed {
    fn drop(&mut self) {
        self.terminate_job();
        if let Some(child) = &mut self.child {
            let _ = child.wait();
        }
        for h in [&mut self.out, &mut self.err] {
            if let Some(h) = h.take() {
                let _ = h.join();
            }
        }
    }
}
