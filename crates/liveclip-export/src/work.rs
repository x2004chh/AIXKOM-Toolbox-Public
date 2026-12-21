use crate::ExportMediaExecutor;
use crate::{
    AvailableSpace, ErrorCode, ExportContext, ExportMedia, ExportStaging, SpaceEstimate, TaskError,
    TaskResult, error,
};
use liveclip_service::{Checkpoint, CheckpointDecision, JobControl};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const STRATEGY_VERSION: u64 = 1;
const POLL: Duration = Duration::from_secs(1);
const HEARTBEAT: Duration = Duration::from_millis(250);

pub enum Interruption {
    Suspended(CheckpointDecision),
    Failure(TaskError),
}

impl From<TaskError> for Interruption {
    fn from(error: TaskError) -> Self {
        Self::Failure(error)
    }
}

pub type RunResult<T> = Result<T, Interruption>;

pub fn storage(error_value: io::Error) -> TaskError {
    let (code, message) = match (error_value.kind(), error_value.raw_os_error()) {
        (io::ErrorKind::StorageFull, _) | (_, Some(39 | 112)) => {
            (ErrorCode::DiskFull, "export storage is full")
        }
        (io::ErrorKind::AlreadyExists, _) => {
            (ErrorCode::PublicationConflict, "export file already exists")
        }
        (io::ErrorKind::WouldBlock, _) | (_, Some(32 | 33)) => {
            (ErrorCode::StorageBusy, "export file is in use")
        }
        _ => (
            ErrorCode::StorageUnavailable,
            "export file operation failed",
        ),
    };
    error(code, message)
}

pub fn check_roots(scratch: &Path, staging: &Path, sources: &[ExportMedia<'_>]) -> TaskResult<()> {
    let scratch = checked_directory(scratch)?;
    let staging = checked_directory(staging)?;
    if scratch.starts_with(&staging) || staging.starts_with(&scratch) {
        return Err(error(
            ErrorCode::InvalidInput,
            "export staging and scratch overlap",
        ));
    }
    if fs::read_dir(&staging).map_err(storage)?.next().is_some() {
        return Err(error(
            ErrorCode::PublicationConflict,
            "export staging is occupied",
        ));
    }
    for source in sources {
        let path: &Path = &source.readonly_path;
        let metadata = fs::symlink_metadata(path).map_err(storage)?;
        if !path.is_absolute() || !metadata.is_file() {
            return Err(error(
                ErrorCode::InvalidInput,
                "export source is not a local file",
            ));
        }
        let canonical = fs::canonicalize(path).map_err(storage)?;
        if canonical.starts_with(&scratch) || canonical.starts_with(&staging) {
            return Err(error(
                ErrorCode::InvalidInput,
                "export source overlaps output storage",
            ));
        }
    }
    Ok(())
}

fn checked_directory(path: &Path) -> TaskResult<PathBuf> {
    if !path.is_absolute() || !fs::symlink_metadata(path).map_err(storage)?.is_dir() {
        return Err(error(ErrorCode::InvalidInput, "invalid export workspace"));
    }
    fs::canonicalize(path).map_err(storage)
}

pub fn require_capacity(estimate: SpaceEstimate, available: AvailableSpace) -> TaskResult<()> {
    let shortfall = if available.shared_volume {
        available.scratch_bytes.min(available.staging_bytes)
            < estimate
                .scratch_bytes
                .saturating_add(estimate.staging_bytes)
    } else {
        available.scratch_bytes < estimate.scratch_bytes
            || available.staging_bytes < estimate.staging_bytes
    };
    if shortfall {
        return Err(error(
            ErrorCode::DiskFull,
            "insufficient space for export scratch and staging",
        ));
    }
    Ok(())
}

pub struct Work<'a> {
    control: &'a dyn JobControl,
    executor: &'a dyn ExportMediaExecutor,
    host_sync_failed: Option<&'a AtomicBool>,
    save: Checkpoint,
    next: usize,
    pulse: Instant,
    poll: Instant,
    scratch: &'a Path,
    scratch_peak_bytes: u64,
}

impl<'a> Work<'a> {
    /// A supplied checkpoint must be this export's own progress record. Anything else is
    /// rejected instead of silently restarting over the cached prefix.
    pub fn new(
        ctx: &ExportContext<'a>,
        executor: &'a dyn ExportMediaExecutor,
        staging: &ExportStaging,
        plan_sha256: &str,
        segments: usize,
        host_sync_failed: Option<&'a AtomicBool>,
    ) -> TaskResult<Self> {
        let next = match ctx.checkpoint {
            None => 0,
            Some(checkpoint) => resume_position(checkpoint, staging, plan_sha256, segments)?,
        };
        Ok(Self {
            control: ctx.control,
            executor,
            host_sync_failed,
            save: Checkpoint {
                version: 1,
                position: json!({
                    "strategy": STRATEGY_VERSION,
                    "export_id": staging.export_id,
                    "plan_sha256": plan_sha256,
                    "next_segment": next,
                }),
            },
            next,
            pulse: Instant::now(),
            poll: Instant::now(),
            scratch: ctx.scratch,
            scratch_peak_bytes: 0,
        })
    }

    pub fn measure_scratch(&mut self) -> TaskResult<()> {
        let mut bytes = 0_u64;
        for entry in fs::read_dir(self.scratch).map_err(storage)? {
            let entry = entry.map_err(storage)?;
            if entry.file_type().map_err(storage)?.is_file() {
                bytes = bytes.saturating_add(entry.metadata().map_err(storage)?.len());
            }
        }
        self.scratch_peak_bytes = self.scratch_peak_bytes.max(bytes);
        Ok(())
    }

    pub fn scratch_peak_bytes(&self) -> u64 {
        self.scratch_peak_bytes
    }

    pub fn boundary(&mut self) -> RunResult<()> {
        self.measure_scratch()?;
        self.control.heartbeat()?;
        self.pulse = Instant::now();
        self.poll = self.pulse;
        match self.control.checkpoint(&self.save)? {
            CheckpointDecision::Continue => Ok(()),
            decision => Err(Interruption::Suspended(decision)),
        }
    }

    pub fn tick(&mut self) -> RunResult<()> {
        if self.poll.elapsed() >= POLL {
            return self.boundary();
        }
        if self.pulse.elapsed() >= HEARTBEAT {
            self.control.heartbeat()?;
            self.pulse = Instant::now();
        }
        Ok(())
    }

    pub fn can_reuse(&self, index: usize) -> bool {
        index < self.next
    }

    pub fn rewind(&mut self, index: usize) -> RunResult<()> {
        if index < self.next {
            self.next = index;
            self.save.position["next_segment"] = json!(index);
            self.boundary()?;
        }
        Ok(())
    }

    pub fn advance(&mut self, index: usize) -> RunResult<()> {
        if self.next < index {
            self.next = index;
            self.save.position["next_segment"] = json!(index);
        }
        self.boundary()
    }

    pub fn has_controlled_host_writes(&self) -> bool {
        self.host_sync_failed.is_some()
    }

    pub fn sync_host_file(&self, file: &File, write_finished: bool) -> TaskResult<()> {
        if !write_finished && self.host_sync_failed.is_none() {
            return Ok(());
        }
        file.sync_all().map_err(|error| {
            if let Some(failed) = self.host_sync_failed {
                failed.store(true, Ordering::Relaxed);
            }
            storage(error)
        })
    }

    pub fn write_host_file(&self, path: &Path, bytes: &[u8]) -> TaskResult<()> {
        let mut file = create_file(path)?;
        let written = file.write_all(bytes).map_err(storage);
        let synced = self.sync_host_file(&file, written.is_ok());
        written.and(synced)
    }

    pub fn interactive_stdin(&self) -> bool {
        self.executor.interactive_stdin().is_ok()
    }

    pub fn run(
        &mut self,
        command: &mut Command,
        phase: &str,
        timeout: Duration,
    ) -> RunResult<Output> {
        self.tick()?;
        let executor = self.executor;
        let mut stopped = None;
        let result = executor.run_checked(command, phase, timeout, &mut || {
            self.tick().map_err(|why| {
                stopped = Some(why);
                io::Error::other("export control requested stop")
            })
        });
        if let Some(why) = stopped {
            return Err(why);
        }
        let output = result?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
            let code = if stderr.contains("no space left on device")
                || stderr.contains("there is not enough space on the disk")
            {
                ErrorCode::DiskFull
            } else if stderr.contains("sharing violation")
                || stderr.contains("being used by another process")
            {
                ErrorCode::StorageBusy
            } else {
                ErrorCode::VerificationFailed
            };
            return Err(error(code, format!("{phase} failed")).into());
        }
        self.measure_scratch()?;
        Ok(output)
    }

    pub fn fingerprint(&mut self, path: &Path) -> RunResult<(String, u64)> {
        if !fs::symlink_metadata(path).map_err(storage)?.is_file() {
            return Err(error(
                ErrorCode::VerificationFailed,
                "export artifact is not a regular file",
            )
            .into());
        }
        let mut file = File::open(path).map_err(storage)?;
        let mut digest = Sha256::new();
        let mut count = 0;
        let mut buffer = vec![0; 1024 * 1024];
        loop {
            let read = file.read(&mut buffer).map_err(storage)?;
            if read == 0 {
                break;
            }
            digest.update(&buffer[..read]);
            count += read as u64;
            self.tick()?;
        }
        Ok((format!("{:x}", digest.finalize()), count))
    }

    pub fn append(&mut self, output: &mut File, path: &Path) -> RunResult<()> {
        let mut input = File::open(path).map_err(storage)?;
        let mut buffer = vec![0; 1024 * 1024];
        loop {
            let read = input.read(&mut buffer).map_err(storage)?;
            if read == 0 {
                return Ok(());
            }
            output.write_all(&buffer[..read]).map_err(storage)?;
            self.tick()?;
        }
    }
}

/// The checkpoint shape L7 writes: version 1 whose position holds exactly `strategy`,
/// `export_id`, `plan_sha256` and `next_segment`, for this export and plan, within the plan.
fn resume_position(
    checkpoint: &Checkpoint,
    staging: &ExportStaging,
    plan_sha256: &str,
    segments: usize,
) -> TaskResult<usize> {
    let position = &checkpoint.position;
    let next = position["next_segment"]
        .as_u64()
        .and_then(|next| usize::try_from(next).ok());
    match next {
        Some(next)
            if checkpoint.version == 1
                && position.as_object().is_some_and(|fields| fields.len() == 4)
                && position["strategy"].as_u64() == Some(STRATEGY_VERSION)
                && position["export_id"].as_str() == Some(staging.export_id.as_str())
                && position["plan_sha256"].as_str() == Some(plan_sha256)
                && next <= segments =>
        {
            Ok(next)
        }
        _ => Err(error(
            ErrorCode::InvalidInput,
            "export checkpoint does not belong to this export",
        )),
    }
}

pub fn create_file(path: &Path) -> TaskResult<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(storage)
}

pub fn sync_file(path: &Path) -> TaskResult<()> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .and_then(|file| file.sync_all())
        .map_err(storage)
}

pub fn remove_scratch(path: &Path) -> TaskResult<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => fs::remove_file(path).map_err(storage),
        Err(problem) if problem.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(error(
            ErrorCode::PublicationConflict,
            "export scratch name is occupied",
        )),
        Err(problem) => Err(storage(problem)),
    }
}
