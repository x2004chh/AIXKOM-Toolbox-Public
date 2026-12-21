use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Output},
};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
};

use crate::DirectoryGuard;

use super::{
    Managed, SpawnStage,
    platform::{ScopeLock, active_processes, job_members, root_exited},
};

mod session;
pub use session::{WriterSession, WriterSessionReceipt, WriterSessionStatus};

const LOCK_FILE: &str = ".writer-ownership.lock";
const JOURNAL_FILE: &str = ".writer-ownership.json";
const MAX_JOURNAL_BYTES: u64 = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriterIdentity {
    pub task_id: String,
    pub owner_id: String,
    pub generation: u64,
    pub fence: String,
}

impl WriterIdentity {
    fn valid(&self) -> bool {
        [&self.task_id, &self.owner_id, &self.fence]
            .into_iter()
            .all(|value| !value.is_empty() && value.len() <= 256)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobObservation {
    pub active_processes: u32,
    pub member_pids: Vec<usize>,
    pub root_exited: bool,
    pub pipes_eof: bool,
}

impl JobObservation {
    fn proves_empty(&self) -> bool {
        self.active_processes == 0
            && self.member_pids.is_empty()
            && self.root_exited
            && self.pipes_eof
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriterReclaimEvidence {
    pub identity: WriterIdentity,
    pub root_pid: u32,
    pub observation: JobObservation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriterStatus {
    Active(JobObservation),
    Reclaimed(WriterReclaimEvidence),
    Unverified,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ScopeIdentity {
    workspace_nonce: [u8; 16],
    volume_guid: PathBuf,
    directory_id: [u8; 16],
    lock_file_id: [u8; 16],
}

#[derive(Serialize, Deserialize)]
struct Record {
    version: u32,
    scope: ScopeIdentity,
    state: State,
}

#[derive(Serialize, Deserialize)]
enum State {
    Fresh,
    Pending {
        writer: WriterIdentity,
        assigned_root_pid: Option<u32>,
    },
    Reclaimed(WriterReclaimEvidence),
    SessionPending(WriterIdentity),
    SessionReclaimed(WriterSessionReceipt),
}

/// A single authorized NTFS scope. Its directory is the shared anchor for all
/// cooperating writers, even across task generations and host restarts.
#[derive(Debug)]
pub struct WriterScope {
    path: PathBuf,
    directory: DirectoryGuard,
    workspace_nonce: [u8; 16],
}

impl WriterScope {
    /// Enrolls a new, private scope which has never had an untracked writer.
    /// The caller controls the directory ACL and authorizes this one-time operation.
    /// An existing or interrupted enrollment must be preserved and investigated.
    pub fn initialize(path: &Path, workspace_nonce: [u8; 16]) -> io::Result<Self> {
        let scope = Self::open(path, workspace_nonce)?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(scope.path.join(LOCK_FILE))?
            .sync_all()?;
        let mut guard = scope.lock(true)?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::WouldBlock, "writer scope already locked")
        })?;
        guard.save(State::Fresh)?;
        drop(guard);
        Ok(scope)
    }

    /// Binds an authorized directory. Opening a scope never creates missing evidence.
    /// The workspace nonce must come from the trusted workspace, independent of this ledger.
    pub fn open(path: &Path, workspace_nonce: [u8; 16]) -> io::Result<Self> {
        if workspace_nonce == [0; 16] {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "missing workspace nonce",
            ));
        }
        Ok(Self {
            path: path.into(),
            directory: DirectoryGuard::open_writer_scope(path).map_err(io::Error::other)?,
            workspace_nonce,
        })
    }

    /// `None` means the OS lock is busy. Missing, mismatched or corrupt evidence is an
    /// error and never authorizes a writer. Reads of previously committed data are independent.
    pub fn try_acquire(&self) -> io::Result<Option<WriterScopeGuard>> {
        self.lock(false)
    }

    fn lock(&self, initialize: bool) -> io::Result<Option<WriterScopeGuard>> {
        let lock_file = self
            .directory
            .open_file(Path::new(LOCK_FILE))
            .map_err(io::Error::other)?;
        let lock_file_id = lock_file.identity().file_id;
        let Some(lock) = ScopeLock::try_acquire(lock_file)? else {
            return Ok(None);
        };
        // The directory chain is pinned and the caller controls this private ACL.
        // Open the journal itself without following a reparse point or sharing write/delete.
        let mut journal = OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .create_new(initialize)
            .open(self.path.join(JOURNAL_FILE))?;
        let metadata = journal.metadata()?;
        if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid_journal());
        }
        let scope = ScopeIdentity {
            workspace_nonce: self.workspace_nonce,
            volume_guid: self.directory.volume().guid_root().into(),
            directory_id: self.directory.identity().file_id,
            lock_file_id,
        };
        let record = if initialize {
            None
        } else {
            Some(read_record(&mut journal, &scope)?)
        };
        Ok(Some(WriterScopeGuard {
            journal,
            _lock: lock,
            _directory: self.directory.clone(),
            scope,
            record,
        }))
    }
}

fn invalid_journal() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "writer scope evidence is unverified",
    )
}

fn read_record(journal: &mut File, scope: &ScopeIdentity) -> io::Result<State> {
    let mut bytes = Vec::new();
    journal
        .take(MAX_JOURNAL_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_JOURNAL_BYTES || bytes.last() != Some(&b'\n') {
        return Err(invalid_journal());
    }
    let record: Record = serde_json::from_slice(&bytes).map_err(|_| invalid_journal())?;
    let valid_state = match &record.state {
        State::Fresh => true,
        State::SessionPending(identity) => identity.valid(),
        State::SessionReclaimed(receipt) => receipt.valid(),
        State::Pending {
            writer,
            assigned_root_pid,
        } => writer.valid() && *assigned_root_pid != Some(0),
        State::Reclaimed(evidence) => {
            evidence.identity.valid()
                && evidence.root_pid != 0
                && evidence.observation.proves_empty()
        }
    };
    if record.version != 1 || &record.scope != scope || !valid_state {
        return Err(invalid_journal());
    }
    Ok(record.state)
}

/// Holds the scope lock across the writer and the caller's final commit handoff.
pub struct WriterScopeGuard {
    journal: File,
    _lock: ScopeLock,
    _directory: DirectoryGuard,
    scope: ScopeIdentity,
    record: Option<State>,
}

impl WriterScopeGuard {
    /// Reads a durable reclaim receipt for exactly the expected previous identity.
    /// A pending record after losing the original Job or a different identity stays unverified.
    pub fn previous_owner_status(&self, prior: &WriterIdentity) -> WriterStatus {
        match &self.record {
            Some(State::Reclaimed(evidence)) if evidence.identity == *prior => {
                WriterStatus::Reclaimed(evidence.clone())
            }
            _ => WriterStatus::Unverified,
        }
    }

    /// Launches an already authorized command under a new Job. Pass the exact previous writer
    /// once its state has been reconciled with the task store. For first use of a freshly
    /// enrolled scope pass `None`. Keep this guard through the caller's fence check/handoff.
    pub fn spawn_writer(
        &mut self,
        identity: WriterIdentity,
        previous: Option<&WriterIdentity>,
        command: &mut Command,
    ) -> io::Result<ManagedWriter<'_>> {
        self.spawn_with(identity, previous, command, |_| Ok(()))
    }

    fn spawn_with(
        &mut self,
        identity: WriterIdentity,
        previous: Option<&WriterIdentity>,
        command: &mut Command,
        mut inject: impl FnMut(SpawnStage) -> io::Result<()>,
    ) -> io::Result<ManagedWriter<'_>> {
        let eligible = match (&self.record, previous) {
            (Some(State::Fresh), None) => true,
            (Some(State::Reclaimed(evidence)), Some(prior)) => {
                evidence.identity == *prior
                    && prior != &identity
                    && (prior.task_id != identity.task_id || prior.generation < identity.generation)
            }
            _ => false,
        };
        if !eligible || !identity.valid() {
            return Err(invalid_journal());
        }
        self.save(State::Pending {
            writer: identity.clone(),
            assigned_root_pid: None,
        })?;
        let managed = Managed::spawn_with(command, |stage| {
            if let SpawnStage::BeforeResume(pid) = stage {
                self.save(State::Pending {
                    writer: identity.clone(),
                    assigned_root_pid: Some(pid),
                })?;
            }
            inject(stage)
        })?;
        Ok(ManagedWriter {
            guard: self,
            identity,
            managed,
            drained: None,
        })
    }

    fn save(&mut self, state: State) -> io::Result<()> {
        #[derive(Serialize)]
        struct WriteRecord<'a> {
            version: u32,
            scope: &'a ScopeIdentity,
            state: &'a State,
        }

        // Failure at any point poisons the in-memory grant. An interrupted rewrite
        // is invalid on reopening. No process may resume before Pending is synced.
        self.record = None;
        let mut bytes = serde_json::to_vec(&WriteRecord {
            version: 1,
            scope: &self.scope,
            state: &state,
        })?;
        bytes.push(b'\n');
        if bytes.len() as u64 > MAX_JOURNAL_BYTES {
            return Err(invalid_journal());
        }
        self.journal.set_len(0)?;
        self.journal.seek(SeekFrom::Start(0))?;
        self.journal.write_all(&bytes)?;
        self.journal.sync_all()?;
        self.record = Some(state);
        Ok(())
    }
}

/// An opted-in writer keeps its non-inheritable Job and the exclusive scope guard.
pub struct ManagedWriter<'a> {
    guard: &'a mut WriterScopeGuard,
    identity: WriterIdentity,
    managed: Managed,
    drained: Option<(Output, bool)>,
}

impl ManagedWriter<'_> {
    /// The PID is only for diagnostics and cannot be used to recover ownership.
    pub fn id(&self) -> u32 {
        self.managed.id()
    }

    pub fn request_stop(&mut self) {
        self.managed.request_stop();
    }

    pub fn terminate_job(&self) {
        self.managed.terminate_job();
    }

    /// Takes a fresh sample of the original Job and process handles. An incomplete
    /// query or failed persistence returns an error and provides no reclaim proof.
    pub fn poll_reclaim(&mut self) -> io::Result<WriterStatus> {
        if let status @ WriterStatus::Reclaimed(_) =
            self.guard.previous_owner_status(&self.identity)
        {
            return Ok(status);
        }

        let job = self.managed.job.as_ref().unwrap();
        let member_pids = job_members(job)?;
        let active_processes = active_processes(job)?;
        let root_exited = root_exited(self.managed.child.as_ref().unwrap())?;
        if root_exited && self.drained.is_none() && self.managed.readers_finished() {
            let status = self.managed.child.as_mut().unwrap().wait()?;
            self.drained = Some(self.managed.take_output(status));
        }
        let observation = JobObservation {
            active_processes,
            member_pids,
            root_exited,
            pipes_eof: self.drained.as_ref().is_some_and(|(_, eof)| *eof),
        };
        if observation.proves_empty() {
            let root_pid = self.id();
            if !matches!(&self.guard.record, Some(State::Pending {
                writer, assigned_root_pid: Some(pid)
            }) if writer == &self.identity && *pid == root_pid)
            {
                return Ok(WriterStatus::Unverified);
            }
            let evidence = WriterReclaimEvidence {
                identity: self.identity.clone(),
                root_pid,
                observation,
            };
            self.guard.save(State::Reclaimed(evidence.clone()))?;
            return Ok(WriterStatus::Reclaimed(evidence));
        }
        if observation.active_processes != 0 || !observation.member_pids.is_empty() || !root_exited
        {
            return Ok(WriterStatus::Active(observation));
        }
        Ok(WriterStatus::Unverified)
    }

    /// Available after the original root has exited and the two readers have returned.
    pub fn output(&self) -> Option<&Output> {
        self.drained.as_ref().map(|(output, _)| output)
    }
}

impl Drop for ManagedWriter<'_> {
    fn drop(&mut self) {
        if self.drained.is_none() {
            // Drop the Job before releasing the scope; the durable Pending record
            // still forbids a new writer if termination can no longer be verified.
            self.managed.release_pending();
        }
    }
}

#[cfg(test)]
mod tests;
