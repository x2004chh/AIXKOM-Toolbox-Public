use crate::{
    files::{checked_path, final_file, fingerprint_file, flush_parent, io_failure, seal_error},
    runtime::fault,
    *,
};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureRecoveryRequest {
    pub recording_id: String,
    pub attempt: u64,
    pub relative_dir: String,
    pub pending: Vec<CaptureRecoveryIntent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureRecoveryIntent {
    pub intent_id: String,
    pub segment: u64,
    pub staging_relative_path: String,
    pub destination_relative_path: String,
    pub expected: FileFingerprint,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedCaptureStaging {
    pub intent_id: String,
    pub fingerprint: FileFingerprint,
}

pub trait CaptureRecoveryPort: Send + Sync {
    /// Verify known entries in the capture journal against the listed intent paths.
    /// An unverified entry can be omitted. Unknown tails stay at their original staging paths.
    fn verify_staging(
        &self,
        request: &CaptureRecoveryRequest,
    ) -> TaskResult<Vec<VerifiedCaptureStaging>>;

    /// Reprobe the already verified staging file and return its exact container origin.
    /// Called only when the intent originally recorded an origin.
    fn verify_container_origin(
        &self,
        _request: &CaptureRecoveryRequest,
        _intent: &CaptureRecoveryIntent,
        _expected: ContainerOrigin,
    ) -> TaskResult<Option<ContainerOrigin>> {
        Ok(None)
    }

    /// Binds journal, staging, and any destination proof through SQLite settlement.
    fn hold_intent_evidence(
        &self,
        _request: &CaptureRecoveryRequest,
        _intent: &CaptureRecoveryIntent,
        _origin: Option<ContainerOrigin>,
        _writer: &dyn WriterGuard,
    ) -> TaskResult<Option<Box<dyn HeldCaptureRecoveryEvidence>>> {
        Err(fault(
            ErrorCode::CapabilityUnavailable,
            "held capture evidence unavailable",
        ))
    }

    /// Return true only if filesystem identity proves that the final name is a link to staging.
    /// Identical bytes alone do not establish ownership.
    fn same_file(&self, _staging: &Path, _destination: &Path) -> TaskResult<bool> {
        Ok(false)
    }
}

pub trait HeldCaptureRecoveryEvidence {
    fn fingerprint(&self) -> TaskResult<&FileFingerprint> {
        Err(fault(
            ErrorCode::CapabilityUnavailable,
            "held fingerprint unavailable",
        ))
    }

    fn origin(&self) -> TaskResult<Option<ContainerOrigin>> {
        Err(fault(
            ErrorCode::CapabilityUnavailable,
            "held origin unavailable",
        ))
    }

    /// Returns true for a newly linked destination or an existing proved alias.
    /// False means an occupied destination without matching identity.
    fn flush_and_publish(&mut self) -> TaskResult<bool> {
        Err(fault(
            ErrorCode::CapabilityUnavailable,
            "held capture publication unavailable",
        ))
    }
}

impl LiveclipService {
    /// Reclaims expired capture writers and reconciles their original durable intents.
    pub fn recover_capture_with(
        &self,
        adapter: &dyn CaptureRecoveryPort,
    ) -> TaskResult<Vec<TaskView>> {
        self.recover_capture_leases(
            self.store.expired_capture_leases(self.clock.now_ms())?,
            adapter,
            false,
        )
        .map(|batch| batch.recovered)
    }

    /// Production reconciliation also reprobes any originally recorded container origin.
    pub fn recover_capture_with_origins(
        &self,
        adapter: &dyn CaptureRecoveryPort,
    ) -> TaskResult<Vec<TaskView>> {
        self.recover_capture_leases(
            self.store.expired_capture_leases(self.clock.now_ms())?,
            adapter,
            true,
        )
        .map(|batch| batch.recovered)
    }

    pub fn recover_capture_batch_with_origins(
        &self,
        adapter: &dyn CaptureRecoveryPort,
        after: Option<&ExpiredLeaseCursor>,
        limit: u32,
    ) -> TaskResult<RecoveryBatch> {
        let page = self.store.expired_lease_page(
            self.clock.now_ms(),
            ExpiredLeaseScope::Capture,
            after,
            limit,
        )?;
        let mut batch = self.recover_capture_leases(page.leases, adapter, true)?;
        batch.next = page.next;
        Ok(batch)
    }

    /// Uses held evidence where supported, with the origin-aware legacy path
    /// for adapters that report CapabilityUnavailable on the first intent.
    pub fn recover_capture_batch_with_held_evidence(
        &self,
        adapter: &dyn CaptureRecoveryPort,
        after: Option<&ExpiredLeaseCursor>,
        limit: u32,
    ) -> TaskResult<RecoveryBatch> {
        let page = self.store.expired_lease_page(
            self.clock.now_ms(),
            ExpiredLeaseScope::Capture,
            after,
            limit,
        )?;
        let mut batch = self.recover_capture_leases_with(page.leases, adapter, true, true)?;
        batch.next = page.next;
        Ok(batch)
    }

    fn recover_capture_leases(
        &self,
        leases: Vec<TaskLease>,
        adapter: &dyn CaptureRecoveryPort,
        verify_origins: bool,
    ) -> TaskResult<RecoveryBatch> {
        self.recover_capture_leases_with(leases, adapter, verify_origins, false)
    }

    fn recover_capture_leases_with(
        &self,
        leases: Vec<TaskLease>,
        adapter: &dyn CaptureRecoveryPort,
        verify_origins: bool,
        held: bool,
    ) -> TaskResult<RecoveryBatch> {
        let mut batch = RecoveryBatch::default();
        for lease in leases {
            let identity = &lease.identity;
            let deferred = |code| DeferredRecovery {
                task_id: identity.task_id.clone(),
                code,
            };
            let Some((room_id, broadcast_id)) = self.store.recording_scope(&identity.task_id)?
            else {
                batch.deferred.push(deferred(ErrorCode::NotFound));
                continue;
            };
            let guard = self.ownership.acquire(&WriteScope::Broadcast {
                room_id,
                broadcast_id,
            })?;
            if guard.previous_owner_status(identity)? != PreviousOwnerStatus::Reclaimed {
                batch.deferred.push(deferred(ErrorCode::WriterUnverified));
                continue;
            }
            let work = match self
                .store
                .expired_recording_work(identity, self.clock.now_ms())
            {
                Ok(work) => work,
                Err(error) if lost_recovery(&error) => continue,
                Err(error) => return Err(error),
            };
            let intents = self.store.pending_intents(identity)?;
            let pending = intents
                .iter()
                .map(|intent| recovery_intent(intent, &work))
                .collect::<TaskResult<Vec<_>>>()?;
            if !pending.is_empty() {
                let request = CaptureRecoveryRequest {
                    recording_id: work.view.recording_id,
                    attempt: work.view.attempt,
                    relative_dir: work.relative_dir,
                    pending,
                };
                if !held || !self.recover_held_intents(adapter, &request, identity, &*guard)? {
                    self.recover_legacy_intents(adapter, &request, identity, verify_origins)?;
                }
            }
            let result = self
                .store
                .release_recovered_capture(identity, self.clock.now_ms());
            drop(guard);
            match result {
                Ok(view) => {
                    batch.recovered.push(view);
                    self.wake.wake();
                }
                Err(error) if lost_recovery(&error) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(batch)
    }

    fn recover_legacy_intents(
        &self,
        adapter: &dyn CaptureRecoveryPort,
        request: &CaptureRecoveryRequest,
        identity: &TaskFence,
        verify_origins: bool,
    ) -> TaskResult<()> {
        let verified = verified_staging(adapter, request)?;
        for intent in &request.pending {
            let original = if verify_origins {
                self.store.expired_capture_intent_origin(
                    identity,
                    &intent.intent_id,
                    self.clock.now_ms(),
                )?
            } else {
                None
            };
            let confirmed = verified.get(&intent.intent_id) == Some(&intent.expected);
            let recover_file =
                || self.recover_capture_file(identity, intent, confirmed, adapter, verify_origins);
            let (state, observed) = if let Some(original) = original {
                let observed = if confirmed {
                    adapter
                        .verify_container_origin(request, intent, original)
                        .map_err(|mut error| {
                            error.message = "container origin verification failed".into();
                            seal_error(error, true, ErrorCode::DiskLow)
                        })?
                } else {
                    None
                };
                let state = if observed == Some(original) {
                    recover_file()?
                } else {
                    IntentState::Partial
                };
                (state, observed)
            } else {
                (recover_file()?, None)
            };
            let now = self.clock.now_ms();
            if verify_origins {
                self.store
                    .recover_capture_intent_with_origin(
                        identity,
                        &intent.intent_id,
                        state,
                        observed,
                        now,
                    )
                    .map_err(|error| seal_error(error, true, ErrorCode::DbNoSpace))?;
            } else {
                self.store
                    .recover_capture_intent(identity, &intent.intent_id, state, now)?;
            }
        }
        Ok(())
    }

    fn recover_held_intents(
        &self,
        adapter: &dyn CaptureRecoveryPort,
        request: &CaptureRecoveryRequest,
        identity: &TaskFence,
        writer: &dyn WriterGuard,
    ) -> TaskResult<bool> {
        let media_error = |error| seal_error(error, true, ErrorCode::DiskLow);
        let database_error = |error| seal_error(error, true, ErrorCode::DbNoSpace);
        for (index, intent) in request.pending.iter().enumerate() {
            let original = self
                .store
                .expired_capture_intent_origin(identity, &intent.intent_id, self.clock.now_ms())
                .map_err(database_error)?;
            let mut evidence = match adapter.hold_intent_evidence(request, intent, original, writer)
            {
                Err(error) if index == 0 && error.code == ErrorCode::CapabilityUnavailable => {
                    return Ok(false);
                }
                result => result.map_err(media_error)?,
            };
            let mut observed = None;
            let mut state = IntentState::Partial;
            if let Some(proof) = evidence.as_mut()
                && proof.fingerprint().map_err(media_error)? == &intent.expected
            {
                if original.is_some() {
                    observed = proof.origin().map_err(media_error)?;
                }
                if observed == original {
                    self.store
                        .expired_recording_work(identity, self.clock.now_ms())
                        .map_err(database_error)?;
                    state = if proof.flush_and_publish().map_err(media_error)? {
                        IntentState::Published
                    } else {
                        IntentState::Conflict
                    };
                }
            }
            let result = self
                .store
                .recover_capture_intent_with_origin(
                    identity,
                    &intent.intent_id,
                    state,
                    observed,
                    self.clock.now_ms(),
                )
                .map_err(database_error);
            drop(evidence);
            result?;
        }
        Ok(true)
    }

    fn recover_capture_file(
        &self,
        identity: &TaskFence,
        intent: &CaptureRecoveryIntent,
        verified: bool,
        adapter: &dyn CaptureRecoveryPort,
        classified: bool,
    ) -> TaskResult<IntentState> {
        let media_error = |error| seal_error(error, classified, ErrorCode::DiskLow);
        let root = self.store.storage_directory();
        let staging = checked_path(root, &intent.staging_relative_path)?;
        let destination = checked_path(root, &intent.destination_relative_path)?;
        let confirmed = verified
            && fingerprint_file(&staging).map_err(media_error)? == Some(intent.expected.clone());

        if let Some(existing) = final_file(&destination).map_err(media_error)? {
            return Ok(
                if confirmed
                    && existing == intent.expected
                    && adapter
                        .same_file(&staging, &destination)
                        .map_err(media_error)?
                {
                    IntentState::Published
                } else {
                    IntentState::Conflict
                },
            );
        }
        if !confirmed {
            return Ok(IntentState::Partial);
        }

        File::options()
            .write(true)
            .open(&staging)
            .and_then(|file| file.sync_all())
            .map_err(|error| media_error(io_failure(error)))?;
        self.store
            .expired_recording_work(identity, self.clock.now_ms())
            .map_err(|error| seal_error(error, classified, ErrorCode::DbNoSpace))?;
        match fs::hard_link(&staging, &destination) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Ok(IntentState::Conflict);
            }
            Err(error) => return Err(media_error(io_failure(error))),
        }
        flush_parent(&destination).map_err(media_error)?;
        if fingerprint_file(&destination).map_err(media_error)? != Some(intent.expected.clone()) {
            return Err(fault(
                ErrorCode::VerificationFailed,
                "recovered destination fingerprint differs from its intent",
            ));
        }
        Ok(IntentState::Published)
    }
}

fn recovery_intent(intent: &FileIntent, work: &RecordingWork) -> TaskResult<CaptureRecoveryIntent> {
    let Publication::Segment(segment) = &intent.publication else {
        return Err(fault(
            ErrorCode::VerificationFailed,
            "recording intent is not a segment",
        ));
    };
    let prefix = format!("{}/", work.relative_dir);
    if segment.recording_id != work.view.recording_id
        || segment.attempt != work.view.attempt
        || !segment.staging_relative_path.starts_with(&prefix)
        || !segment.destination_relative_path.starts_with(&prefix)
    {
        return Err(fault(
            ErrorCode::VerificationFailed,
            "intent belongs to a different recording or attempt",
        ));
    }
    Ok(CaptureRecoveryIntent {
        intent_id: intent.intent_id.clone(),
        segment: segment.segment,
        staging_relative_path: segment.staging_relative_path.clone(),
        destination_relative_path: segment.destination_relative_path.clone(),
        expected: FileFingerprint {
            sha256: segment.metadata.sha256.clone(),
            file_bytes: segment.metadata.file_bytes,
        },
    })
}

fn verified_staging(
    adapter: &dyn CaptureRecoveryPort,
    request: &CaptureRecoveryRequest,
) -> TaskResult<BTreeMap<String, FileFingerprint>> {
    let mut verified = BTreeMap::new();
    for item in adapter.verify_staging(request)? {
        if !request
            .pending
            .iter()
            .any(|intent| intent.intent_id == item.intent_id)
            || verified.insert(item.intent_id, item.fingerprint).is_some()
        {
            return Err(fault(
                ErrorCode::InvalidInput,
                "recovery verification referenced an unknown or duplicate intent",
            ));
        }
    }
    Ok(verified)
}

fn lost_recovery(error: &TaskError) -> bool {
    matches!(
        error.code,
        ErrorCode::StaleFence | ErrorCode::WriterUnverified
    )
}
