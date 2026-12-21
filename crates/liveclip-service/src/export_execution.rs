use crate::{
    files::{check_file_type, fingerprint_file, io_failure},
    runtime::{fault, wire_string},
    *,
};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub struct ExportStageContext<'a> {
    pub scratch: &'a ExportScratch,
    pub checkpoint: Option<&'a Checkpoint>,
    pub capacity: ExportAvailableSpace,
    pub control: &'a dyn JobControl,
}

/// The service has reconciled any prior writer and registered this allocation under the
/// current fence. The host resolves the persistent writer scope using `staging.export_id`.
pub struct ExportWriterAttempt<'a> {
    pub owner: &'a TaskFence,
    pub previous: Option<&'a TaskFence>,
    pub input: &'a FrozenExportInput,
    pub staging: &'a ExportStaging,
    pub context: ExportStageContext<'a>,
}

/// Reclaimed staging outcome and its still-held writer scope lock.
pub struct HeldExportStage {
    outcome: ExportStageOutcome,
    scope: Box<dyn Send>,
}

impl HeldExportStage {
    pub fn new(outcome: ExportStageOutcome, scope: impl Send + 'static) -> Self {
        Self {
            outcome,
            scope: Box::new(scope),
        }
    }
}

pub enum ExportStageOutcome {
    Ready(Vec<VerifiedExportItem>),
    Suspended(CheckpointDecision),
    Failed {
        error: TaskError,
        items: Vec<ExportStageItem>,
    },
}

pub enum ExportStageItem {
    Pending(ExportItemKind),
    Verified(VerifiedExportItem),
    Failed(ExportItemKind, TaskError),
}

#[derive(Debug, PartialEq)]
pub enum ExportRunOutcome {
    Published(ExportReceipt),
    Suspended(CheckpointDecision),
}

pub struct ExportScratch {
    /// Host-issued stable directory identity. Bound to one export and never reused for a new directory.
    pub key: String,
    pub directory: PathBuf,
}

pub enum ExportScratchAllocation {
    Fresh(ExportScratch),
    Resume(ExportScratch),
}

/// An exclusive host guard keyed by export ID. The host pins the approved private directory
/// identity while this guard lives, including across stage and cleanup. Never acquire it
/// while holding the lifecycle or destination lock.
pub trait ExportScratchGuard: Send {
    fn previous_owner_status(&self, _prior: &TaskFence) -> TaskResult<PreviousOwnerStatus> {
        Err(unavailable("export Job reclamation proof unavailable"))
    }

    /// Allocate an empty new private directory or reopen the exact recorded private object.
    /// These directories must be disjoint from source and staging storage.
    fn allocate(
        &self,
        _owner: &TaskFence,
        _recorded: Option<&ExportScratchRecord>,
        _checkpoint: Option<&Checkpoint>,
    ) -> TaskResult<ExportScratchAllocation> {
        Err(unavailable("export scratch allocation unavailable"))
    }

    fn retain(&self, _owner: &TaskFence, _directory: &ExportScratch) -> TaskResult<()> {
        Err(unavailable("export scratch retention unavailable"))
    }

    fn supports_settled_reclaim(&self) -> TaskResult<()> {
        Err(unavailable(
            "settled export scratch reclamation unavailable",
        ))
    }

    fn reopen_settled(&self, _permit: &ExportCleanupPermit) -> TaskResult<ExportScratch> {
        Err(unavailable("settled export scratch lookup unavailable"))
    }

    fn reclaim_settled(
        &self,
        _permit: &ExportCleanupPermit,
        _directory: &ExportScratch,
    ) -> TaskResult<()> {
        Err(unavailable(
            "settled export scratch reclamation unavailable",
        ))
    }

    fn reclaim(&self, _owner: &TaskFence, _directory: &ExportScratch) -> TaskResult<()> {
        Err(unavailable("export scratch reclamation unavailable"))
    }

    /// Remove a failed or superseded directory from the pool of reusable objects. Idempotent
    /// for a directory that has already been isolated or reclaimed.
    fn quarantine(&self, _owner: &TaskFence, _directory_key: &str) -> TaskResult<()> {
        Err(unavailable("export scratch quarantine unavailable"))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ExportSpaceEstimate {
    pub scratch_bytes: u64,
    pub staging_bytes: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct ExportAvailableSpace {
    pub scratch_bytes: u64,
    pub staging_bytes: u64,
    pub shared_volume: bool,
}

impl ExportAvailableSpace {
    pub fn require(self, estimate: ExportSpaceEstimate) -> TaskResult<()> {
        let available = if self.shared_volume {
            estimate
                .scratch_bytes
                .checked_add(estimate.staging_bytes)
                .is_some_and(|total| self.scratch_bytes.min(self.staging_bytes) >= total)
        } else {
            self.scratch_bytes >= estimate.scratch_bytes
                && self.staging_bytes >= estimate.staging_bytes
        };
        if available {
            Ok(())
        } else {
            Err(fault(
                ErrorCode::DiskFull,
                "insufficient export scratch and staging capacity",
            ))
        }
    }
}

pub enum ExportPublicationEvidence {
    /// Identity/rename proof for this intent plus an independent final tree fingerprint.
    Published(FileFingerprint),
    /// Positive proof that this intent did not rename its staging directory.
    NotRenamed,
    /// Positive proof of no rename and that the final directory belongs to a different object.
    ForeignDestination,
    Unknown,
}

/// Holds the filesystem references from verification through the settlement transaction.
pub struct HeldExportPublicationEvidence {
    evidence: ExportPublicationEvidence,
    _handles: Box<dyn Send>,
}

impl HeldExportPublicationEvidence {
    pub fn evidence(&self) -> &ExportPublicationEvidence {
        &self.evidence
    }

    pub fn new(evidence: ExportPublicationEvidence, handles: impl Send + 'static) -> Self {
        Self {
            evidence,
            _handles: Box::new(handles),
        }
    }
}

struct InspectedExport {
    resolution: ExportIntentResolution,
    _held: Option<HeldExportPublicationEvidence>,
}

struct ScratchSession<'a> {
    guard: &'a dyn ExportScratchGuard,
    directory: ExportScratch,
}

struct StagingResult {
    staging_key: String,
    staging: ExportStaging,
    outcome: ExportStageOutcome,
}

enum StagedExport {
    Ready(ExportPublication),
    Suspended(CheckpointDecision),
    Failed(TaskError, Vec<ExportFileResult>),
}

impl LiveclipService {
    pub fn run_export_with_context(
        &self,
        identity: &TaskFence,
        project_id: &str,
        adapter: &dyn ExportPort,
        lease_for: Duration,
    ) -> TaskResult<ExportRunOutcome> {
        self.run_export_stage(identity, project_id, adapter, lease_for, |attempt| {
            Ok((
                adapter.stage_with_context(attempt.input, attempt.staging, &attempt.context),
                None,
            ))
        })
    }

    /// Stage with a reclaimed writer that keeps its scope locked through settlement. An error
    /// from `stage` leaves the registered scratch and task for recovery without settling them.
    pub fn run_export_with_writer(
        &self,
        identity: &TaskFence,
        project_id: &str,
        adapter: &dyn ExportPort,
        lease_for: Duration,
        stage: impl FnOnce(ExportWriterAttempt<'_>) -> TaskResult<HeldExportStage>,
    ) -> TaskResult<ExportRunOutcome> {
        self.run_export_stage(identity, project_id, adapter, lease_for, |attempt| {
            stage(attempt).map(|stage| (stage.outcome, Some(stage.scope)))
        })
    }

    fn run_export_stage(
        &self,
        identity: &TaskFence,
        project_id: &str,
        adapter: &dyn ExportPort,
        lease_for: Duration,
        stage: impl FnOnce(
            ExportWriterAttempt<'_>,
        ) -> TaskResult<(ExportStageOutcome, Option<Box<dyn Send>>)>,
    ) -> TaskResult<ExportRunOutcome> {
        let now = self.clock.now_ms();
        let work = self
            .store
            .export_execution_state(identity, project_id, now)?;
        let scope = WriteScope::ExportDestination {
            destination_key: work.receipt.destination_key.clone(),
        };

        // Intent recovery does not allocate scratch, resolve sources, or invoke the renderer.
        if self.store.export_intent(&identity.task_id)?.is_some() {
            return self.resume_export_intent(identity, &scope);
        }

        let directories = self.directory_port()?;
        let guard = directories.acquire_export_scratch(&work.receipt.export_id)?;
        let work = self
            .store
            .export_execution_state(identity, project_id, self.clock.now_ms())?;
        if self.store.export_intent(&identity.task_id)?.is_some() {
            drop(guard);
            return self.resume_export_intent(identity, &scope);
        }
        if let Some(prior) = &work.scratch
            && guard.previous_owner_status(&prior.owner).ok()
                != Some(PreviousOwnerStatus::Reclaimed)
        {
            return Err(fault(
                ErrorCode::WriterUnverified,
                "previous export Job has not been reclaimed",
            ));
        }

        let mut scratch = None;
        let mut writer_scope = None;
        let staged = (|| {
            let input = self.frozen_export_input(identity, project_id)?;
            let checkpoint = work.checkpoint.as_ref().filter(|checkpoint| {
                valid_checkpoint(
                    checkpoint,
                    &work.receipt,
                    input.approved.plan.segments.len(),
                )
            });
            let allocation = guard.allocate(identity, work.scratch.as_ref(), checkpoint)?;
            let (directory, resume) = match allocation {
                ExportScratchAllocation::Fresh(directory) => (directory, false),
                ExportScratchAllocation::Resume(directory) if checkpoint.is_some() => {
                    (directory, true)
                }
                ExportScratchAllocation::Resume(_) => {
                    return Err(fault(
                        ErrorCode::InvalidInput,
                        "export scratch resume requires a valid checkpoint",
                    ));
                }
            };
            let canonical = private_directory(&directory.directory)?;
            let registration = ExportScratchRecord {
                key: directory.key.clone(),
                path_sha256: format!(
                    "{:x}",
                    Sha256::digest(canonical.as_os_str().as_encoded_bytes())
                ),
                owner: identity.clone(),
            };
            if !valid_export_scratch_key(&registration.key) {
                return Err(fault(
                    ErrorCode::InvalidInput,
                    "invalid private export scratch key",
                ));
            }
            if let Some(prior) = &work.scratch {
                let same_key = prior.key == registration.key;
                let same_path = prior.path_sha256 == registration.path_sha256;
                if (resume && !(same_key && same_path)) || (!resume && (same_key || same_path)) {
                    return Err(fault(
                        ErrorCode::InvalidInput,
                        "export scratch allocation does not match its registration",
                    ));
                }
            } else if resume {
                return Err(fault(
                    ErrorCode::InvalidInput,
                    "export scratch was never registered",
                ));
            }
            self.store.validate_worker(identity, self.clock.now_ms())?;
            if !resume && let Some(prior) = &work.scratch {
                guard.quarantine(identity, &prior.key)?;
            }
            self.store.begin_export_attempt(
                identity,
                &registration,
                resume,
                self.clock.now_ms(),
            )?;
            let session = scratch.insert(ScratchSession {
                guard: guard.as_ref(),
                directory,
            });
            let (staging_key, staging_dir) = directories
                .allocate_staging(&work.receipt.export_id, &work.receipt.destination_key)?;
            let staging_path = private_directory(&staging_dir)?;
            require_disjoint_roots(&canonical, &staging_path, &input)?;
            let capacity =
                directories.available_export_space(&session.directory.directory, &staging_dir)?;
            capacity.require(adapter.estimate_export_space(&input)?)?;
            let staging = ExportStaging {
                export_id: work.receipt.export_id.clone(),
                staging_dir,
            };
            let control = ExportControl {
                service: self,
                identity,
                lease_for,
                receipt: &work.receipt,
                segment_count: input.approved.plan.segments.len(),
            };
            let result = stage(ExportWriterAttempt {
                owner: identity,
                previous: work.scratch.as_ref().map(|record| &record.owner),
                input: &input,
                staging: &staging,
                context: ExportStageContext {
                    scratch: &session.directory,
                    checkpoint: if resume { checkpoint } else { None },
                    capacity,
                    control: &control,
                },
            });
            Ok(result.map(|(outcome, scope)| {
                writer_scope = scope;
                StagingResult {
                    staging_key,
                    staging,
                    outcome,
                }
            }))
        })();
        let staged = match staged {
            Ok(result) => checked_stage(result?, directories, &work.receipt),
            Err(error) => Err(error),
        };
        let staged = staged.unwrap_or_else(|error| StagedExport::Failed(error, Vec::new()));
        let result = self.finish_export_stage(
            identity,
            &scope,
            directories,
            scratch.as_ref(),
            staged,
            &mut writer_scope,
        );
        drop(writer_scope);
        drop(guard);
        self.wake.wake();
        result
    }

    fn finish_export_stage(
        &self,
        identity: &TaskFence,
        scope: &WriteScope,
        directories: &dyn ExportDirectoryPort,
        scratch: Option<&ScratchSession<'_>>,
        stage: StagedExport,
        writer_scope: &mut Option<Box<dyn Send>>,
    ) -> TaskResult<ExportRunOutcome> {
        // Order: lifecycle -> destination -> short store transaction. Once destination is
        // held, use store completion directly and never reenter a lifecycle-taking API.
        let gate = self.lifecycle()?;
        let destination = self.ownership.acquire(scope)?;
        self.store.validate_worker(identity, self.clock.now_ms())?;
        let task = self.store.task(&identity.task_id)?;
        let decision = if task.cancel_requested {
            Some(CheckpointDecision::Cancel)
        } else if *gate {
            Some(CheckpointDecision::Drain)
        } else if let StagedExport::Suspended(decision) = stage {
            Some(decision)
        } else {
            None
        };
        if let Some(decision) = decision {
            let completion = match decision {
                CheckpointDecision::Cancel => WorkCompletion::Cancelled,
                CheckpointDecision::Yield => WorkCompletion::Yielded,
                CheckpointDecision::Drain => WorkCompletion::Paused,
                CheckpointDecision::Continue => {
                    return self.fail_unpublished(
                        identity,
                        scratch,
                        invalid_suspension(),
                        Vec::new(),
                    );
                }
            };
            let keep = scratch.is_some_and(|scratch| match decision {
                CheckpointDecision::Yield | CheckpointDecision::Drain => {
                    scratch.guard.retain(identity, &scratch.directory).is_ok()
                }
                _ => {
                    let _ = scratch.guard.reclaim(identity, &scratch.directory);
                    false
                }
            });
            self.store.complete_unpublished_export(
                identity,
                &[],
                completion,
                None,
                keep,
                self.clock.now_ms(),
            )?;
            return Ok(ExportRunOutcome::Suspended(decision));
        }

        let export = match stage {
            StagedExport::Ready(export) => export,
            StagedExport::Failed(error, files) => {
                return self.fail_unpublished(identity, scratch, error, files);
            }
            StagedExport::Suspended(_) => return Err(invalid_suspension()),
        };
        let preflight = match directories.final_fingerprint(&export) {
            Ok(None) => Ok(()),
            Ok(Some(_)) => Err(destination_conflict()),
            Err(error) => Err(error),
        };
        if let Err(error) = preflight {
            let files = publication_failed(export.items, &error);
            return self.fail_unpublished(identity, scratch, terminal_error(error), files);
        }
        let intent = match self
            .store
            .prepare_export_intent(identity, &export, self.clock.now_ms())
        {
            Ok(intent) => intent,
            Err(error) if error.code == ErrorCode::PublicationConflict => {
                let files = publication_failed(export.items, &error);
                return self.fail_unpublished(identity, scratch, destination_conflict(), files);
            }
            Err(error) => return Err(error),
        };
        // The durable intent is the admission boundary. Drain can now latch while the
        // destination guard remains held through rename, verification and ledger commit.
        drop(gate);
        self.store.validate_worker(identity, self.clock.now_ms())?;
        let rename_error = directories
            .publish_export_intent(&intent.intent_id, &export)
            .err();
        let result = inspect_publication(directories, &intent, rename_error);
        let (outcome, permit) = self.apply_export_evidence(identity, scratch, &intent, result)?;
        drop(destination);
        drop(writer_scope.take());
        if let (Some(scratch), Some(permit)) = (scratch, permit)
            && let Err(error) = scratch.guard.reclaim_settled(&permit, &scratch.directory)
        {
            self.record_export_cleanup_failure(
                identity,
                &permit.registration().export_id,
                error.code,
            );
        }
        Ok(outcome)
    }

    fn fail_unpublished(
        &self,
        identity: &TaskFence,
        scratch: Option<&ScratchSession<'_>>,
        error: TaskError,
        files: Vec<ExportFileResult>,
    ) -> TaskResult<ExportRunOutcome> {
        self.store.validate_worker(identity, self.clock.now_ms())?;
        if let Some(scratch) = scratch {
            let _ = scratch.guard.quarantine(identity, &scratch.directory.key);
        }
        let error = clean_error(error, "export failed before publication");
        let error = if error.code == ErrorCode::PublicationConflict {
            terminal_error(error)
        } else {
            error
        };
        self.store.complete_unpublished_export(
            identity,
            &files,
            WorkCompletion::Failed,
            Some(&error),
            false,
            self.clock.now_ms(),
        )?;
        Err(error)
    }

    fn resume_export_intent(
        &self,
        identity: &TaskFence,
        scope: &WriteScope,
    ) -> TaskResult<ExportRunOutcome> {
        let result = {
            let _guard = self.ownership.acquire(scope)?;
            self.store.validate_worker(identity, self.clock.now_ms())?;
            let intent = self
                .store
                .export_intent(&identity.task_id)?
                .ok_or_else(|| {
                    fault(
                        ErrorCode::PublicationConflict,
                        "export intent no longer exists",
                    )
                })?;
            match intent.state {
                IntentState::Published => {
                    let receipt = self.store.export_receipt(&identity.task_id)?;
                    self.store.finish(
                        identity,
                        WorkCompletion::Succeeded,
                        None,
                        self.clock.now_ms(),
                    )?;
                    Ok(ExportRunOutcome::Published(receipt))
                }
                IntentState::Prepared if intent.identity == *identity => {
                    let evidence = inspect_publication(self.directory_port()?, &intent, None);
                    self.apply_export_evidence(identity, None, &intent, evidence)
                        .map(|(outcome, _)| outcome)
                }
                IntentState::Prepared => Err(fault(
                    ErrorCode::WriterUnverified,
                    "previous export intent requires expired-owner recovery",
                )),
                _ => Err(fault(
                    ErrorCode::PublicationConflict,
                    "export intent requires a new request and destination",
                )),
            }
        };
        self.wake.wake();
        result
    }

    fn apply_export_evidence(
        &self,
        identity: &TaskFence,
        scratch: Option<&ScratchSession<'_>>,
        intent: &FileIntent,
        evidence: TaskResult<InspectedExport>,
    ) -> TaskResult<(ExportRunOutcome, Option<ExportCleanupPermit>)> {
        let inspected = match evidence {
            Ok(inspected) => inspected,
            Err(error) => {
                self.store.defer_export_intent(
                    identity,
                    &intent.intent_id,
                    &error,
                    self.clock.now_ms(),
                )?;
                return Err(error);
            }
        };
        self.store.validate_worker(identity, self.clock.now_ms())?;
        let published = matches!(inspected.resolution, ExportIntentResolution::Published);
        let support = scratch.filter(|_| published).map_or(Ok(false), |session| {
            settled_cleanup_support(session.guard.supports_settled_reclaim())
        });
        if let Some(scratch) = scratch.filter(|_| matches!(support, Ok(false))) {
            let _ = match inspected.resolution {
                ExportIntentResolution::Published => {
                    scratch.guard.reclaim(identity, &scratch.directory)
                }
                _ => scratch.guard.quarantine(identity, &scratch.directory.key),
            };
        }
        let export_id = self.store.export_receipt(&identity.task_id)?.export_id;
        let (receipt, permit) = self
            .settle_export_with_support(identity, intent, &inspected, false, &export_id, support)?;
        match inspected.resolution {
            ExportIntentResolution::Published => Ok((ExportRunOutcome::Published(receipt), permit)),
            ExportIntentResolution::Absent(error) | ExportIntentResolution::Conflict(error) => {
                Err(error)
            }
        }
    }

    fn settle_export_with_support(
        &self,
        identity: &TaskFence,
        intent: &FileIntent,
        inspected: &InspectedExport,
        expired: bool,
        export_id: &str,
        support: Result<bool, ErrorCode>,
    ) -> TaskResult<(ExportReceipt, Option<ExportCleanupPermit>)> {
        if matches!(support, Ok(true)) {
            return self.store.settle_export_intent_with_cleanup_for(
                identity,
                &intent.intent_id,
                export_id,
                &inspected.resolution,
                expired,
                self.clock.now_ms(),
            );
        }
        let receipt = self.store.settle_export_intent(
            identity,
            &intent.intent_id,
            &inspected.resolution,
            expired,
            self.clock.now_ms(),
        )?;
        if let Err(code) = support {
            self.record_export_cleanup_failure(identity, export_id, code);
        }
        Ok((receipt, None))
    }

    fn record_export_cleanup_failure(
        &self,
        identity: &TaskFence,
        export_id: &str,
        code: ErrorCode,
    ) {
        // The already committed publication remains authoritative even if diagnostics storage fails.
        let _ = self.store.record_export_cleanup_failure(
            identity,
            export_id,
            code,
            self.clock.now_ms(),
        );
    }

    // The caller holds the destination guard and has proved that the previous Job was reclaimed.
    pub(crate) fn recover_export_intent(
        &self,
        identity: &TaskFence,
        intent: &FileIntent,
    ) -> TaskResult<Option<(TaskView, Option<ExportCleanupPermit>)>> {
        let task = self.store.task(&identity.task_id)?;
        let rename_error = task.error.filter(|error| {
            task.state == TaskState::Recovering && error.code != ErrorCode::InsufficientEvidence
        });
        let outcome = self
            .directory_port()
            .and_then(|directories| inspect_publication(directories, intent, rename_error));
        let Ok(inspected) = outcome else {
            return Ok(None);
        };
        let export_id = self.store.export_receipt(&identity.task_id)?.export_id;
        let support = if inspected._held.is_some()
            && matches!(inspected.resolution, ExportIntentResolution::Published)
        {
            settled_cleanup_support(
                self.directory_port()?
                    .supports_export_settled_reclaim(&export_id),
            )
        } else {
            Ok(false)
        };
        let (_, permit) = self
            .settle_export_with_support(identity, intent, &inspected, true, &export_id, support)?;
        Ok(Some((self.store.task(&identity.task_id)?, permit)))
    }

    // The destination guard must be released before trying to reacquire scratch.
    pub(crate) fn reclaim_settled_export(&self, permit: &ExportCleanupPermit) -> TaskResult<()> {
        let registration = permit.registration();
        let result: TaskResult<()> = (|| {
            let guard = self
                .directory_port()?
                .acquire_export_scratch(&registration.export_id)?;
            let directory = guard.reopen_settled(permit)?;
            guard.reclaim_settled(permit, &directory)
        })();
        if let Err(error) = &result {
            self.record_export_cleanup_failure(
                &registration.scratch.owner,
                &registration.export_id,
                error.code,
            );
        }
        result
    }
}

fn settled_cleanup_support(support: TaskResult<()>) -> Result<bool, ErrorCode> {
    match support {
        Ok(()) => Ok(true),
        Err(error) if error.code == ErrorCode::CapabilityUnavailable => Ok(false),
        Err(error) => Err(error.code),
    }
}

struct ExportControl<'a> {
    service: &'a LiveclipService,
    identity: &'a TaskFence,
    lease_for: Duration,
    receipt: &'a ExportReceipt,
    segment_count: usize,
}

impl JobControl for ExportControl<'_> {
    fn heartbeat(&self) -> TaskResult<()> {
        self.service
            .heartbeat(self.identity, self.lease_for)
            .map(|_| ())
    }

    fn checkpoint(&self, checkpoint: &Checkpoint) -> TaskResult<CheckpointDecision> {
        if !valid_checkpoint(checkpoint, self.receipt, self.segment_count) {
            return Err(fault(ErrorCode::InvalidInput, "invalid export checkpoint"));
        }
        self.service.checkpoint(self.identity, checkpoint)
    }
}

fn valid_checkpoint(checkpoint: &Checkpoint, receipt: &ExportReceipt, segments: usize) -> bool {
    checkpoint.version == 1
        && checkpoint
            .position
            .as_object()
            .is_some_and(|position| position.len() == 4)
        && checkpoint.position["strategy"].as_u64() == Some(1)
        && checkpoint.position["export_id"].as_str() == Some(&receipt.export_id)
        && checkpoint.position["plan_sha256"].as_str() == Some(&receipt.plan_sha256)
        && checkpoint.position["next_segment"]
            .as_u64()
            .is_some_and(|next| next <= segments as u64)
}

fn private_directory(path: &Path) -> TaskResult<PathBuf> {
    if !path.is_absolute() {
        return Err(fault(ErrorCode::InvalidInput, "invalid export directory"));
    }
    check_file_type(path, true)?;
    fs::canonicalize(path).map_err(io_failure)
}

fn require_disjoint_roots(
    scratch: &Path,
    staging: &Path,
    input: &FrozenExportInput,
) -> TaskResult<()> {
    let overlaps = || {
        fault(
            ErrorCode::InvalidInput,
            "export scratch, staging and source storage overlap",
        )
    };
    if scratch.starts_with(staging) || staging.starts_with(scratch) {
        return Err(overlaps());
    }
    for medium in &input.media {
        let source = fs::canonicalize(medium.readonly.readonly_path()).map_err(io_failure)?;
        if source.starts_with(scratch) || source.starts_with(staging) {
            return Err(overlaps());
        }
    }
    Ok(())
}

fn checked_stage(
    result: StagingResult,
    directories: &dyn ExportDirectoryPort,
    receipt: &ExportReceipt,
) -> TaskResult<StagedExport> {
    Ok(match result.outcome {
        ExportStageOutcome::Ready(items) => {
            let items = items
                .into_iter()
                .map(checked_item)
                .collect::<TaskResult<Vec<_>>>()?;
            if items.len() != 3
                || items.iter().enumerate().any(|(index, item)| {
                    items[..index]
                        .iter()
                        .any(|previous| previous.kind == item.kind)
                })
            {
                return Err(fault(
                    ErrorCode::InvalidInput,
                    "export must verify all three artifact kinds",
                ));
            }
            match directories.verify_staging(&result.staging_key, &items) {
                Ok(fingerprint) => StagedExport::Ready(ExportPublication {
                    staging_key: result.staging_key,
                    destination_key: receipt.destination_key.clone(),
                    sha256: fingerprint.sha256,
                    file_bytes: fingerprint.file_bytes,
                    items,
                }),
                Err(error) => StagedExport::Failed(
                    terminal_error(error.clone()),
                    failed_publication_files(&error),
                ),
            }
        }
        ExportStageOutcome::Suspended(CheckpointDecision::Continue) => {
            StagedExport::Failed(invalid_suspension(), Vec::new())
        }
        ExportStageOutcome::Suspended(decision) => StagedExport::Suspended(decision),
        ExportStageOutcome::Failed { error, items } => {
            let mut seen = Vec::new();
            let mut files = Vec::new();
            for item in items {
                let kind = match &item {
                    ExportStageItem::Pending(kind) | ExportStageItem::Failed(kind, _) => *kind,
                    ExportStageItem::Verified(item) => item.kind,
                };
                if seen.contains(&kind) {
                    return Err(fault(
                        ErrorCode::InvalidInput,
                        "duplicate export artifact outcome",
                    ));
                }
                seen.push(kind);
                match item {
                    ExportStageItem::Pending(_) => {}
                    ExportStageItem::Verified(item) => {
                        let item = checked_item(item)?;
                        let file = result.staging.staging_dir.join(&item.relative_path);
                        files.push(match fingerprint_file(&file) {
                            Ok(Some(actual))
                                if actual.sha256 == item.sha256
                                    && actual.file_bytes == item.file_bytes =>
                            {
                                ExportFileResult::Verified(item)
                            }
                            _ => ExportFileResult::Failed {
                                kind: item.kind,
                                error: fault(
                                    ErrorCode::VerificationFailed,
                                    "staged export artifact could not be verified",
                                ),
                            },
                        });
                    }
                    ExportStageItem::Failed(kind, error) => files.push(ExportFileResult::Failed {
                        kind: wire_string(kind)?,
                        error: clean_error(
                            error,
                            "export artifact generation or verification failed",
                        ),
                    }),
                }
            }
            StagedExport::Failed(error, files)
        }
    })
}

fn checked_item(item: VerifiedExportItem) -> TaskResult<CheckedExportItem> {
    let name = match item.kind {
        ExportItemKind::Video => "clip.mp4",
        ExportItemKind::Subtitles => "clip.srt",
        ExportItemKind::Manifest => "manifest.json",
    };
    if item.relative_path != name
        || item.sha256.len() != 64
        || !item
            .sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        return Err(fault(
            ErrorCode::InvalidInput,
            "invalid export artifact evidence",
        ));
    }
    Ok(CheckedExportItem {
        relative_path: item.relative_path,
        kind: wire_string(item.kind)?,
        sha256: item.sha256,
        file_bytes: item.file_bytes,
        verification: item.verification,
    })
}

fn inspect_publication(
    directories: &dyn ExportDirectoryPort,
    intent: &FileIntent,
    rename_error: Option<TaskError>,
) -> TaskResult<InspectedExport> {
    let Publication::Export(export) = &intent.publication else {
        return Err(fault(
            ErrorCode::InvalidInput,
            "expected an export publication intent",
        ));
    };
    let held = match directories.hold_export_publication_evidence(&intent.intent_id, export) {
        Ok(held) => Some(held),
        Err(error) if error.code == ErrorCode::CapabilityUnavailable => None,
        Err(error) => return Err(clean_error(error, "export publication requires recovery")),
    };
    let legacy;
    let evidence = match &held {
        Some(held) => Ok(&held.evidence),
        None => {
            legacy = directories.export_publication_evidence(&intent.intent_id, export);
            legacy.as_ref()
        }
    };
    let resolution = match evidence {
        Ok(ExportPublicationEvidence::Published(actual))
            if actual.sha256 == export.sha256 && actual.file_bytes == export.file_bytes =>
        {
            Ok(ExportIntentResolution::Published)
        }
        Ok(ExportPublicationEvidence::NotRenamed)
            if rename_error
                .as_ref()
                .is_some_and(|error| error.code == ErrorCode::PublicationConflict) =>
        {
            Ok(ExportIntentResolution::Conflict(destination_conflict()))
        }
        Ok(ExportPublicationEvidence::NotRenamed) => {
            let error = rename_error.unwrap_or_else(|| {
                fault(
                    ErrorCode::PublicationConflict,
                    "export directory was not published",
                )
            });
            Ok(ExportIntentResolution::Absent(terminal_error(clean_error(
                error,
                "export directory was not published",
            ))))
        }
        Ok(ExportPublicationEvidence::ForeignDestination) => {
            Ok(ExportIntentResolution::Conflict(destination_conflict()))
        }
        _ => Err(clean_error(
            rename_error.unwrap_or_else(|| {
                fault(ErrorCode::InsufficientEvidence, "export rename unconfirmed")
            }),
            "export publication requires recovery",
        )),
    }?;
    Ok(InspectedExport {
        resolution,
        _held: held,
    })
}

fn publication_failed(items: Vec<CheckedExportItem>, error: &TaskError) -> Vec<ExportFileResult> {
    items
        .into_iter()
        .map(|item| ExportFileResult::PublicationFailed {
            item,
            error: clean_error(error.clone(), "export directory could not be published"),
        })
        .collect()
}

fn failed_publication_files(error: &TaskError) -> Vec<ExportFileResult> {
    ["video", "subtitles", "manifest"]
        .into_iter()
        .map(|kind| ExportFileResult::Failed {
            kind: kind.into(),
            error: clean_error(error.clone(), "export directory could not be published"),
        })
        .collect()
}

fn clean_error(error: TaskError, message: &str) -> TaskError {
    TaskError {
        message: message.into(),
        ..error
    }
}

fn terminal_error(error: TaskError) -> TaskError {
    TaskError {
        retryable: false,
        retry_at_ms: None,
        ..error
    }
}

fn unavailable(message: &str) -> TaskError {
    fault(ErrorCode::CapabilityUnavailable, message)
}

fn invalid_suspension() -> TaskError {
    fault(
        ErrorCode::InvalidInput,
        "an export cannot suspend with Continue",
    )
}

fn destination_conflict() -> TaskError {
    fault(
        ErrorCode::PublicationConflict,
        "export destination is occupied",
    )
}
