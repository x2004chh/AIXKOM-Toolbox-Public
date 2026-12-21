use crate::{
    runtime::{fault, wire_string},
    *,
};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFingerprint {
    pub sha256: String,
    pub file_bytes: u64,
}

/// Owns the opened file handles that prevent replacement or mutation until settlement.
pub trait SameFileProof: Send {}

/// Trusted host evidence for two names that resolve to the same stable file.
pub trait SegmentIdentityPort: Send + Sync {
    /// Called with the publication guard held. Return None if either name or identity is
    /// unverified. The returned proof must keep both names and their contents stable.
    fn prove_same_file(
        &self,
        guard: &dyn WriterGuard,
        staging: &Path,
        destination: &Path,
    ) -> TaskResult<Option<Box<dyn SameFileProof>>>;
}

/// Samples the caller's available bytes at an already validated directory.
pub trait SegmentVolumeProbe: Send + Sync {
    fn available_bytes(&self, directory: &Path) -> Option<u64>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentDiskSpace {
    pub database_available_bytes: Option<u64>,
    pub media_available_bytes: Option<u64>,
}

/// A platform adapter owns validation of export keys, the same-volume directory
/// reservation, complete-tree verification and atomic no-replace directory publication.
pub trait ExportDirectoryPort: Send + Sync {
    fn allocate_staging(
        &self,
        export_id: &str,
        destination_key: &str,
    ) -> TaskResult<(String, PathBuf)>;
    fn verify_staging(
        &self,
        staging_key: &str,
        items: &[CheckedExportItem],
    ) -> TaskResult<FileFingerprint>;
    fn final_fingerprint(
        &self,
        publication: &ExportPublication,
    ) -> TaskResult<Option<FileFingerprint>>;
    fn publish_no_replace(&self, publication: &ExportPublication) -> TaskResult<()>;

    fn acquire_export_scratch(&self, _export_id: &str) -> TaskResult<Box<dyn ExportScratchGuard>> {
        Err(fault(
            ErrorCode::CapabilityUnavailable,
            "export scratch guard unavailable",
        ))
    }

    /// Query without acquiring a scratch guard. Recovery calls this under the destination lock.
    fn supports_export_settled_reclaim(&self, _export_id: &str) -> TaskResult<()> {
        Err(fault(
            ErrorCode::CapabilityUnavailable,
            "settled export scratch reclamation unavailable",
        ))
    }

    fn available_export_space(
        &self,
        _scratch: &Path,
        _staging: &Path,
    ) -> TaskResult<ExportAvailableSpace> {
        Err(fault(
            ErrorCode::CapabilityUnavailable,
            "export capacity probe unavailable",
        ))
    }

    /// Publish atomically with no replacement, recording the original intent's identity.
    fn publish_export_intent(
        &self,
        _intent_id: &str,
        _publication: &ExportPublication,
    ) -> TaskResult<()> {
        Err(fault(
            ErrorCode::CapabilityUnavailable,
            "identity-aware export publication unavailable",
        ))
    }

    /// Verify publication while pinning the observed objects until settlement.
    fn hold_export_publication_evidence(
        &self,
        _intent_id: &str,
        _publication: &ExportPublication,
    ) -> TaskResult<HeldExportPublicationEvidence> {
        Err(fault(
            ErrorCode::CapabilityUnavailable,
            "held export publication evidence unavailable",
        ))
    }

    /// Bind final directory identity to the intent, independently of file content equality.
    fn export_publication_evidence(
        &self,
        _intent_id: &str,
        _publication: &ExportPublication,
    ) -> TaskResult<ExportPublicationEvidence> {
        Err(fault(
            ErrorCode::CapabilityUnavailable,
            "export directory identity evidence unavailable",
        ))
    }
}

/// Resolves a host-approved immutable or read-only reference. The service rehashes the file.
pub trait MediaReferencePort: Send + Sync {
    fn resolve_readonly(&self, reference: &str) -> TaskResult<PathBuf>;

    /// Authenticates the specified project/media and locator, then pins the authorized object
    /// for the guard's lifetime. Return None only for a missing source. Unverified identity,
    /// replacement, or access failure must be errors, even if the bytes happen to match.
    fn hold_export_media(
        &self,
        _request: &ExportMediaReference<'_>,
    ) -> TaskResult<Option<Box<dyn HeldExportMedia>>> {
        Err(fault(
            ErrorCode::CapabilityUnavailable,
            "stable read-only media references unavailable",
        ))
    }
}

impl LiveclipService {
    /// Runs a capture adapter against the currently leased recording.
    pub fn run_capture(
        &self,
        identity: &TaskFence,
        source: ResolvedSource,
        adapter: &dyn CapturePort,
        heartbeat_lease: Duration,
    ) -> TaskResult<CaptureExit> {
        let request = self.enter_capture(identity)?;
        let sink = RecordingSink {
            service: self,
            identity,
            lease_for: heartbeat_lease,
            segment_identity: None,
        };
        let result = adapter.run(&request, source, &sink)?;
        self.finish_capture(identity, result)?;
        Ok(result)
    }

    pub fn run_capture_structured(
        &self,
        identity: &TaskFence,
        source: ResolvedSource,
        adapter: &dyn StructuredCapturePort,
        heartbeat_lease: Duration,
    ) -> TaskResult<CaptureTermination> {
        self.run_structured_capture(identity, source, adapter, heartbeat_lease, None)
    }

    pub fn run_capture_structured_strict(
        &self,
        identity: &TaskFence,
        source: ResolvedSource,
        adapter: &dyn StructuredCapturePort,
        heartbeat_lease: Duration,
        segment_identity: &dyn SegmentIdentityPort,
    ) -> TaskResult<CaptureTermination> {
        self.run_structured_capture(
            identity,
            source,
            adapter,
            heartbeat_lease,
            Some(segment_identity),
        )
    }

    fn run_structured_capture(
        &self,
        identity: &TaskFence,
        source: ResolvedSource,
        adapter: &dyn StructuredCapturePort,
        heartbeat_lease: Duration,
        segment_identity: Option<&dyn SegmentIdentityPort>,
    ) -> TaskResult<CaptureTermination> {
        let request = self.enter_capture(identity)?;
        let sink = RecordingSink {
            service: self,
            identity,
            lease_for: heartbeat_lease,
            segment_identity,
        };
        let terminal = match adapter.run_structured(&request, source, &sink) {
            Err(error) if error.code == ErrorCode::DbNoSpace => CaptureTermination::DbNoSpace,
            Err(error) if error.code == ErrorCode::DiskLow => CaptureTermination::DiskLow,
            result => result?,
        };
        self.finish_capture_with(identity, terminal.clone())?;
        Ok(terminal)
    }

    /// Enters capture and supplies a sink for guarded sealing. The caller settles
    /// with finish_capture_with_guard after it has closed the writer session.
    pub fn with_guarded_capture_sink<T>(
        &self,
        identity: &TaskFence,
        heartbeat_lease: Duration,
        segment_identity: &dyn SegmentIdentityPort,
        run: impl FnOnce(&CaptureRequest, &dyn CaptureSink) -> TaskResult<T>,
    ) -> TaskResult<T> {
        let request = self.enter_capture(identity)?;
        let sink = RecordingSink {
            service: self,
            identity,
            lease_for: heartbeat_lease,
            segment_identity: Some(segment_identity),
        };
        run(&request, &sink)
    }

    fn enter_capture(&self, identity: &TaskFence) -> TaskResult<CaptureRequest> {
        let work = self.store.recording_work(identity, self.clock.now_ms())?;
        prepare_recording_dir(self.store.storage_directory(), &work.relative_dir)?;
        let route = decode_route(&work.route)?;
        Ok(CaptureRequest {
            recording_id: work.view.recording_id,
            attempt: work.view.attempt,
            next_segment: work.view.next_segment,
            config_version: work.config_version,
            relative_dir: work.relative_dir,
            route,
        })
    }

    pub(crate) fn finish_capture(
        &self,
        identity: &TaskFence,
        result: CaptureExit,
    ) -> TaskResult<()> {
        let scope = self
            .write_scope(&identity.task_id)?
            .ok_or_else(|| fault(ErrorCode::InvalidInput, "missing recording write scope"))?;
        let guard = self.ownership.acquire(&scope)?;
        self.finish_capture_bound(identity, result, None)?;
        drop(guard);
        self.wake.wake();
        Ok(())
    }

    pub(crate) fn finish_capture_bound(
        &self,
        identity: &TaskFence,
        result: CaptureExit,
        binding: Option<CaptureWriterBinding<'_>>,
    ) -> TaskResult<()> {
        let now = self.clock.now_ms();
        let mode = self.store.recording_stop_mode(identity, now)?;
        let task = self.store.task(&identity.task_id)?;
        let work = self.store.recording_work(identity, now)?;
        let dispatch = mode.as_deref() == Some("save_and_dispatch")
            || (mode.is_none() && !task.cancel_requested && result == CaptureExit::NaturalEnd);
        let lanes = if dispatch && result != CaptureExit::Interrupted {
            decode_route(&work.route)?
                .into_iter()
                .map(route_lane)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let failure = fault(ErrorCode::SourceUnavailable, "capture interrupted");
        let completion = match result {
            CaptureExit::Paused => WorkCompletion::Paused,
            CaptureExit::Stopped if task.cancel_requested && mode.is_none() => {
                WorkCompletion::Cancelled
            }
            CaptureExit::NaturalEnd | CaptureExit::Stopped => WorkCompletion::Succeeded,
            CaptureExit::Interrupted => WorkCompletion::Failed,
        };
        let failure = (result == CaptureExit::Interrupted).then_some(&failure);
        if let Some(binding) = binding {
            self.store
                .finish_recording_guarded(identity, completion, failure, &lanes, binding, now)?;
        } else {
            self.store
                .finish_recording(identity, completion, failure, &lanes, now)?;
        }
        Ok(())
    }

    pub fn publish_segment(
        &self,
        identity: &TaskFence,
        segment: &ClosedSegment,
    ) -> TaskResult<SegmentReceipt> {
        self.publish_segment_inner(identity, segment, None, false, None)
    }

    /// Publishes using the same receipt and guards, with typed disk-full errors.
    pub fn seal_segment_classified(
        &self,
        identity: &TaskFence,
        segment: &ClosedSegment,
    ) -> TaskResult<SegmentReceipt> {
        self.publish_segment_inner(identity, segment, None, true, None)
    }

    /// Publishes and records the container origin with classified disk errors.
    pub fn seal_segment_with_origin(
        &self,
        identity: &TaskFence,
        segment: &ClosedSegment,
        origin: ContainerOrigin,
    ) -> TaskResult<SegmentReceipt> {
        self.publish_segment_inner(identity, segment, Some(origin), true, None)
    }

    /// Publishes a freshly observed capture piece using the existing scoped ownership path.
    pub fn seal_segment_with_projection(
        &self,
        identity: &TaskFence,
        segment: &ClosedSegment,
        origin: ContainerOrigin,
        source: CapturePieceSource,
    ) -> TaskResult<SegmentReceipt> {
        self.publish_segment_bound(
            identity,
            segment,
            Some(origin),
            true,
            None,
            (None, Some(source)),
        )
    }

    /// A prepared intent with an existing target requires held host identity evidence.
    pub fn seal_segment_strict(
        &self,
        identity: &TaskFence,
        segment: &ClosedSegment,
        origin: Option<ContainerOrigin>,
        segment_identity: &dyn SegmentIdentityPort,
    ) -> TaskResult<SegmentReceipt> {
        self.publish_segment_inner(identity, segment, origin, true, Some(segment_identity))
    }

    pub fn seal_segment_strict_guarded(
        &self,
        identity: &TaskFence,
        segment: &ClosedSegment,
        origin: Option<ContainerOrigin>,
        segment_identity: &dyn SegmentIdentityPort,
        writer: &dyn ScopedWriterGuard,
    ) -> TaskResult<SegmentReceipt> {
        self.publish_segment_bound(
            identity,
            segment,
            origin,
            true,
            Some(segment_identity),
            (Some(writer), None),
        )
    }

    /// Advisory samples. A failed operation's actual phase determines error attribution.
    pub fn segment_disk_space(
        &self,
        identity: &TaskFence,
        staging_relative_path: &str,
        probe: &dyn SegmentVolumeProbe,
    ) -> TaskResult<SegmentDiskSpace> {
        let work = self.store.recording_work(identity, self.clock.now_ms())?;
        if !staging_relative_path.starts_with(&format!("{}/", work.relative_dir)) {
            return Err(fault(
                ErrorCode::InvalidInput,
                "staging path is outside the recording directory",
            ));
        }
        let database_directory = self.store.storage_directory();
        let staging = checked_path(database_directory, staging_relative_path)?;
        let media_directory = staging
            .parent()
            .ok_or_else(|| fault(ErrorCode::InvalidInput, "missing staging directory"))?;
        Ok(SegmentDiskSpace {
            database_available_bytes: probe.available_bytes(database_directory),
            media_available_bytes: probe.available_bytes(media_directory),
        })
    }

    fn publish_segment_inner(
        &self,
        identity: &TaskFence,
        segment: &ClosedSegment,
        origin: Option<ContainerOrigin>,
        classified: bool,
        segment_identity: Option<&dyn SegmentIdentityPort>,
    ) -> TaskResult<SegmentReceipt> {
        self.publish_segment_bound(
            identity,
            segment,
            origin,
            classified,
            segment_identity,
            (None, None),
        )
    }

    fn publish_segment_bound(
        &self,
        identity: &TaskFence,
        segment: &ClosedSegment,
        origin: Option<ContainerOrigin>,
        classified: bool,
        segment_identity: Option<&dyn SegmentIdentityPort>,
        (writer, source): (Option<&dyn ScopedWriterGuard>, Option<CapturePieceSource>),
    ) -> TaskResult<SegmentReceipt> {
        let database_error = |error| seal_error(error, classified, ErrorCode::DbNoSpace);
        let media_error = |error| seal_error(error, classified, ErrorCode::DiskLow);
        let owned_guard = if writer.is_none() {
            let scope = self
                .write_scope(&identity.task_id)
                .map_err(database_error)?
                .ok_or_else(|| fault(ErrorCode::InvalidInput, "missing recording write scope"))?;
            Some(self.ownership.acquire(&scope)?)
        } else {
            None
        };
        let (guard, binding): (&dyn WriterGuard, _) = if let Some(writer) = writer {
            (writer, Some(capture_writer_binding(writer)?))
        } else {
            (owned_guard.as_deref().expect("legacy scope acquired"), None)
        };
        let now = self.clock.now_ms();
        if let Some(binding) = binding {
            self.store
                .validate_capture_writer(identity, binding, now)
                .map_err(database_error)?;
        }
        let work = self
            .store
            .recording_work(identity, now)
            .map_err(database_error)?;
        let dispatch = if self
            .store
            .recording_stop_mode(identity, now)
            .map_err(database_error)?
            .as_deref()
            == Some("save_and_dispatch")
        {
            decode_route(&work.route)?
                .into_iter()
                .map(|route| route_lane(route).dispatch(&segment.media.media_id))
                .collect()
        } else {
            Vec::new()
        };
        let metadata = segment_metadata(&segment.media)?;
        let publication = SegmentPublication {
            recording_id: work.view.recording_id,
            attempt: work.view.attempt,
            segment: segment.segment,
            staging_relative_path: segment.staged_relative_path.clone(),
            destination_relative_path: segment.destination_relative_path.clone(),
            metadata,
            dispatch,
        };
        let staging = checked_path(
            self.store.storage_directory(),
            &segment.staged_relative_path,
        )
        .map_err(media_error)?;
        let destination = checked_path(
            self.store.storage_directory(),
            &segment.destination_relative_path,
        )
        .map_err(media_error)?;
        let expected = FileFingerprint {
            sha256: segment.media.sha256.clone(),
            file_bytes: segment.media.file_bytes,
        };
        let intent = if let (Some(origin), Some(source)) = (origin, source) {
            self.store.prepare_capture_intent_projected(
                identity,
                &publication,
                origin,
                source,
                binding,
                now,
            )
        } else if let Some(binding) = binding {
            self.store
                .prepare_capture_intent_guarded(identity, &publication, origin, binding, now)
        } else {
            self.store.prepare_intent_with_origin(
                identity,
                &Publication::Segment(Box::new(publication)),
                origin,
                now,
            )
        }
        .map_err(database_error)?;
        let settle = |state| {
            let now = self.clock.now_ms();
            if let Some(binding) = binding {
                self.store.finalize_capture_intent_guarded(
                    identity,
                    &intent.intent_id,
                    state,
                    binding,
                    now,
                )
            } else {
                self.store
                    .finalize_intent(identity, &intent.intent_id, state, now)
            }
            .map_err(database_error)
        };
        let mut proof = None;
        let prove_existing = || {
            segment_identity
                .expect("strict publication requires its identity port")
                .prove_same_file(guard, &staging, &destination)
                .map_err(|mut error| {
                    error.message = "segment identity verification failed".into();
                    media_error(error)
                })?
                .ok_or_else(|| {
                    fault(
                        ErrorCode::InsufficientEvidence,
                        "existing segment identity requires recovery",
                    )
                })
        };
        if intent.state == IntentState::Prepared {
            match final_file(&destination).map_err(media_error)? {
                Some(_) if segment_identity.is_some() => proof = Some(prove_existing()?),
                Some(existing) if !intent.newly_reserved && existing == expected => {}
                Some(_) => {
                    settle(IntentState::Conflict)?;
                    drop(owned_guard);
                    self.wake.wake();
                    return Err(fault(
                        ErrorCode::PublicationConflict,
                        "segment destination exists",
                    ));
                }
                None => {
                    if fingerprint_file(&staging).map_err(media_error)? != Some(expected.clone()) {
                        return Err(fault(
                            ErrorCode::VerificationFailed,
                            "staged segment fingerprint does not match",
                        ));
                    }
                    File::options()
                        .write(true)
                        .open(&staging)
                        .and_then(|file| file.sync_all())
                        .map_err(|error| media_error(io_failure(error)))?;
                    self.store
                        .validate_worker(identity, self.clock.now_ms())
                        .map_err(database_error)?;
                    match fs::hard_link(&staging, &destination) {
                        Ok(()) => flush_parent(&destination).map_err(media_error)?,
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                            if segment_identity.is_some() {
                                proof = Some(prove_existing()?);
                            } else {
                                return Err(fault(
                                    ErrorCode::PublicationConflict,
                                    "segment destination exists",
                                ));
                            }
                        }
                        Err(error) => return Err(media_error(io_failure(error))),
                    }
                }
            }
        }
        if proof.is_some() {
            flush_parent(&destination).map_err(media_error)?;
        }
        if fingerprint_file(&destination).map_err(media_error)? != Some(expected.clone()) {
            return Err(fault(
                ErrorCode::VerificationFailed,
                "published segment fingerprint does not match",
            ));
        }
        let receipt = settle(IntentState::Published)?;
        // An existing name can be reclaimed separately against the durable intent.
        if proof.is_none()
            && (segment_identity.is_none() || intent.state == IntentState::Prepared)
            && fingerprint_file(&staging).ok().flatten() == Some(expected)
        {
            match fs::remove_file(&staging) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(_) => {} // The finalized intent still identifies the duplicate staging link.
            }
        }
        drop(proof);
        drop(owned_guard);
        self.wake.wake();
        match receipt {
            PublicationReceipt::Segment(receipt) => Ok(SegmentReceipt {
                media_id: receipt.media_id,
                downstream: receipt.downstream,
            }),
            _ => Err(fault(
                ErrorCode::PublicationConflict,
                "intent did not publish as a segment",
            )),
        }
    }

    pub fn run_export(
        &self,
        identity: &TaskFence,
        adapter: &dyn ExportPort,
        lease_for: Duration,
    ) -> TaskResult<ExportReceipt> {
        let directories = self.directory_port()?;
        self.store.validate_worker(identity, self.clock.now_ms())?;
        let reserved = self.store.export_receipt(&identity.task_id)?;
        if reserved.state == "published" {
            self.finish(identity, &TaskFinish::Succeeded)?;
            return Ok(reserved);
        }
        let plan = self.approved_plan(&reserved.review_id, reserved.review_revision)?;
        if plan.plan_sha256 != reserved.plan_sha256 {
            return Err(fault(
                ErrorCode::VerificationFailed,
                "reserved export plan fingerprint changed",
            ));
        }
        let (staging_key, staging_dir) =
            directories.allocate_staging(&reserved.export_id, &reserved.destination_key)?;
        let control = WorkerControl {
            service: self,
            identity,
            lease_for,
        };
        let items = adapter
            .stage(
                &plan,
                &ExportStaging {
                    export_id: reserved.export_id,
                    staging_dir,
                },
                &control,
            )?
            .into_iter()
            .map(|item| {
                Ok(CheckedExportItem {
                    relative_path: item.relative_path,
                    kind: wire_string(item.kind)?,
                    sha256: item.sha256,
                    file_bytes: item.file_bytes,
                    verification: item.verification,
                })
            })
            .collect::<TaskResult<Vec<_>>>()?;
        let guard = self.ownership.acquire(&WriteScope::ExportDestination {
            destination_key: reserved.destination_key.clone(),
        })?;
        let fingerprint = directories.verify_staging(&staging_key, &items)?;
        let export = ExportPublication {
            destination_key: reserved.destination_key,
            staging_key,
            sha256: fingerprint.sha256.clone(),
            file_bytes: fingerprint.file_bytes,
            items,
        };
        let intent = self.store.prepare_intent(
            identity,
            &Publication::Export(export.clone()),
            self.clock.now_ms(),
        )?;
        if intent.state == IntentState::Prepared {
            match directories.final_fingerprint(&export)? {
                Some(existing) if !intent.newly_reserved && existing == fingerprint => {}
                Some(_) => {
                    return Err(fault(
                        ErrorCode::PublicationConflict,
                        "export destination exists",
                    ));
                }
                None => {
                    self.store.validate_worker(identity, self.clock.now_ms())?;
                    directories.publish_no_replace(&export)?;
                }
            }
        }
        let receipt = self.store.finalize_intent(
            identity,
            &intent.intent_id,
            IntentState::Published,
            self.clock.now_ms(),
        )?;
        self.store.finish(
            identity,
            WorkCompletion::Succeeded,
            None,
            self.clock.now_ms(),
        )?;
        drop(guard);
        self.wake.wake();
        match receipt {
            PublicationReceipt::Export(receipt) => Ok(receipt),
            _ => Err(fault(
                ErrorCode::PublicationConflict,
                "intent did not publish as an export",
            )),
        }
    }

    pub(crate) fn recover_file_state(&self, publication: &Publication) -> TaskResult<IntentState> {
        let (actual, expected) = match publication {
            Publication::Segment(segment) => {
                let path = checked_path(
                    self.store.storage_directory(),
                    &segment.destination_relative_path,
                )?;
                (
                    final_file(&path)?,
                    FileFingerprint {
                        sha256: segment.metadata.sha256.clone(),
                        file_bytes: segment.metadata.file_bytes,
                    },
                )
            }
            Publication::Export(_) => {
                return Err(fault(
                    ErrorCode::InsufficientEvidence,
                    "export recovery requires directory identity evidence",
                ));
            }
        };
        Ok(match actual {
            Some(actual) if actual == expected => IntentState::Published,
            Some(_) => IntentState::Conflict,
            None => IntentState::Partial,
        })
    }

    pub(crate) fn directory_port(&self) -> TaskResult<&dyn ExportDirectoryPort> {
        self.directories.as_deref().ok_or_else(|| {
            fault(
                ErrorCode::CapabilityUnavailable,
                "export directory publisher unavailable",
            )
        })
    }
}

pub(crate) struct WorkerControl<'a> {
    pub(crate) service: &'a LiveclipService,
    pub(crate) identity: &'a TaskFence,
    pub(crate) lease_for: Duration,
}

impl JobControl for WorkerControl<'_> {
    fn heartbeat(&self) -> TaskResult<()> {
        self.service
            .heartbeat(self.identity, self.lease_for)
            .map(|_| ())
    }
    fn checkpoint(&self, checkpoint: &Checkpoint) -> TaskResult<CheckpointDecision> {
        self.service.checkpoint(self.identity, checkpoint)
    }
}

struct RecordingSink<'a> {
    service: &'a LiveclipService,
    identity: &'a TaskFence,
    lease_for: Duration,
    segment_identity: Option<&'a dyn SegmentIdentityPort>,
}

impl JobControl for RecordingSink<'_> {
    fn heartbeat(&self) -> TaskResult<()> {
        self.service
            .heartbeat(self.identity, self.lease_for)
            .map(|_| ())
    }
    fn checkpoint(&self, checkpoint: &Checkpoint) -> TaskResult<CheckpointDecision> {
        self.service.checkpoint(self.identity, checkpoint)
    }
}

impl CaptureSink for RecordingSink<'_> {
    fn stop_mode(&self) -> TaskResult<Option<StopMode>> {
        let mode = self
            .service
            .store
            .recording_stop_mode(self.identity, self.service.clock.now_ms())?;
        if let Some(mode) = mode {
            return Ok(Some(serde_json::from_value(serde_json::Value::String(
                mode,
            ))?));
        }
        Ok(self
            .service
            .store
            .task(&self.identity.task_id)?
            .cancel_requested
            .then_some(StopMode::SaveOnly))
    }

    fn mark_write(&self) -> TaskResult<()> {
        self.service
            .store
            .mark_recording_write(self.identity, self.service.clock.now_ms())
    }

    fn report_gap(&self, observation: &GapObservation) -> TaskResult<()> {
        self.service.store.record_gap(
            self.identity,
            &StoredGap {
                observed_at_ms: observation.observed_at_ms,
                end_ms: observation.end_ms,
                time_basis: wire_string(observation.time_basis)?,
                reason: observation.reason.clone(),
            },
            self.service.clock.now_ms(),
        )?;
        self.service.wake.wake();
        Ok(())
    }

    fn begin_gap(&self, key: &str, observation: &GapObservation) -> TaskResult<String> {
        self.service.begin_gap(self.identity, key, observation)
    }

    fn begin_gap_at_boundary(
        &self,
        key: &str,
        observation: &GapObservation,
        boundary: CaptureGapBoundary,
    ) -> TaskResult<String> {
        let id = self.service.store.begin_capture_gap_bound(
            self.identity,
            key,
            &StoredGap {
                observed_at_ms: observation.observed_at_ms,
                end_ms: observation.end_ms,
                time_basis: wire_string(observation.time_basis)?,
                reason: observation.reason.clone(),
            },
            Some(boundary),
            self.service.clock.now_ms(),
        )?;
        self.service.wake.wake();
        Ok(id)
    }

    fn seal_segment_projected(
        &self,
        segment: &ClosedSegment,
        origin: ContainerOrigin,
        source: CapturePieceSource,
        writer: Option<&dyn ScopedWriterGuard>,
    ) -> TaskResult<SegmentReceipt> {
        if writer.is_some() && self.segment_identity.is_none() {
            return Err(fault(
                ErrorCode::InsufficientEvidence,
                "guarded capture has no segment identity port",
            ));
        }
        self.service.publish_segment_bound(
            self.identity,
            segment,
            Some(origin),
            true,
            self.segment_identity,
            (writer, Some(source)),
        )
    }

    fn end_gap(&self, gap_id: &str, end_ms: u64) -> TaskResult<()> {
        self.service.end_gap(self.identity, gap_id, end_ms)
    }

    fn validate_capture_writer(&self, writer: &dyn ScopedWriterGuard) -> TaskResult<()> {
        self.service.store.validate_capture_writer(
            self.identity,
            capture_writer_binding(writer)?,
            self.service.clock.now_ms(),
        )
    }

    fn seal_segment_guarded(
        &self,
        segment: &ClosedSegment,
        origin: Option<ContainerOrigin>,
        writer: &dyn ScopedWriterGuard,
    ) -> TaskResult<SegmentReceipt> {
        let port = self.segment_identity.ok_or_else(|| {
            fault(
                ErrorCode::CapabilityUnavailable,
                "guarded capture has no segment identity port",
            )
        })?;
        self.service
            .seal_segment_strict_guarded(self.identity, segment, origin, port, writer)
    }

    fn seal_segment(&self, segment: &ClosedSegment) -> TaskResult<SegmentReceipt> {
        if let Some(port) = self.segment_identity {
            return self
                .service
                .seal_segment_strict(self.identity, segment, None, port);
        }
        self.service.publish_segment(self.identity, segment)
    }

    fn seal_segment_classified(&self, segment: &ClosedSegment) -> TaskResult<SegmentReceipt> {
        if let Some(port) = self.segment_identity {
            return self
                .service
                .seal_segment_strict(self.identity, segment, None, port);
        }
        self.service.seal_segment_classified(self.identity, segment)
    }

    fn seal_segment_with_origin(
        &self,
        segment: &ClosedSegment,
        origin: ContainerOrigin,
    ) -> TaskResult<SegmentReceipt> {
        if let Some(port) = self.segment_identity {
            return self
                .service
                .seal_segment_strict(self.identity, segment, Some(origin), port);
        }
        self.service
            .seal_segment_with_origin(self.identity, segment, origin)
    }
}

pub(crate) fn capture_writer_binding(
    writer: &dyn ScopedWriterGuard,
) -> TaskResult<CaptureWriterBinding<'_>> {
    let WriteScope::Broadcast {
        room_id,
        broadcast_id,
    } = writer.scope()?
    else {
        return Err(fault(
            ErrorCode::WriterUnverified,
            "writer does not hold a broadcast scope",
        ));
    };
    Ok(CaptureWriterBinding {
        owner: writer.owner()?,
        room_id,
        broadcast_id,
    })
}

pub(crate) fn seal_error(mut error: TaskError, classified: bool, origin: ErrorCode) -> TaskError {
    if classified && error.code == ErrorCode::DiskFull {
        error.code = origin;
    }
    error
}

fn route_lane(route: FrozenDispatch) -> RouteLane {
    RouteLane {
        lane: route.lane,
        rule_version_id: route.rule_version_id,
        parameters: route.parameters,
    }
}

fn decode_route(value: &serde_json::Value) -> TaskResult<Vec<FrozenDispatch>> {
    Ok(serde_json::from_value(value.clone())?)
}

fn segment_metadata(media: &VerifiedMedia) -> TaskResult<SegmentMetadata> {
    Ok(SegmentMetadata {
        media_id: media.media_id.clone(),
        sha256: media.sha256.clone(),
        file_bytes: media.file_bytes,
        duration_ms: media.duration_ms,
        streams: media.streams.clone(),
        first_pts: media.first_pts,
        timebase: media
            .timebase
            .as_ref()
            .map(|base| (base.numerator, base.denominator)),
        source_start_ms: media.source_start_ms,
        source_time_basis: media.source_time_basis.map(wire_string).transpose()?,
    })
}

fn prepare_recording_dir(root: &Path, relative: &str) -> TaskResult<()> {
    let mut directory = root.to_path_buf();
    for component in safe_parts(relative)? {
        directory.push(component);
        match fs::create_dir(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(io_failure(error)),
        }
        check_file_type(&directory, true)?;
    }
    Ok(())
}

pub(crate) fn checked_path(root: &Path, relative: &str) -> TaskResult<PathBuf> {
    let parts = safe_parts(relative)?;
    let mut current = root.to_path_buf();
    check_file_type(&current, true)?;
    for (index, part) in parts.iter().enumerate() {
        current.push(part);
        if index + 1 < parts.len() {
            check_file_type(&current, true)?;
        }
    }
    Ok(current)
}

pub(crate) fn managed_export_path(root: &Path, relative: &str) -> TaskResult<Option<PathBuf>> {
    let parts = safe_parts(relative)?;
    let mut path = root.to_owned();
    check_file_type(&path, true)?;
    let last = parts.len() - 1;
    for (index, part) in parts.into_iter().enumerate() {
        path.push(part);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_failure(error)),
        };
        if metadata.file_type().is_symlink()
            || is_reparse(&metadata)
            || (index < last && !metadata.is_dir())
            || (index == last && !metadata.is_file())
        {
            return Err(fault(
                ErrorCode::VerificationFailed,
                "managed export source is not an ordinary path",
            ));
        }
    }
    Ok(Some(path))
}

fn safe_parts(relative: &str) -> TaskResult<Vec<&str>> {
    let parts = relative.split('/').collect::<Vec<_>>();
    if parts.iter().any(|part| {
        let stem = part
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        part.is_empty()
            || *part == "."
            || *part == ".."
            || part.ends_with(['.', ' '])
            || part.chars().any(|c| {
                c.is_control() || matches!(c, '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
            })
            || matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            )
            || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.len() == 4
                && stem.as_bytes()[3].is_ascii_digit())
    }) {
        return Err(fault(
            ErrorCode::InvalidInput,
            "unsafe managed relative path",
        ));
    }
    Ok(parts)
}

pub(crate) fn check_file_type(path: &Path, directory: bool) -> TaskResult<()> {
    let metadata = fs::symlink_metadata(path).map_err(io_failure)?;
    if metadata.file_type().is_symlink()
        || is_reparse(&metadata)
        || (directory && !metadata.is_dir())
        || (!directory && !metadata.is_file())
    {
        return Err(fault(
            ErrorCode::VerificationFailed,
            "managed path is not an ordinary file or directory",
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn is_reparse(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes() & 0x0400 != 0
}

#[cfg(not(windows))]
fn is_reparse(_: &fs::Metadata) -> bool {
    false
}

pub(crate) fn fingerprint_file(path: &Path) -> TaskResult<Option<FileFingerprint>> {
    fingerprint_with_progress(path, || Ok(()))
}

pub(crate) fn fingerprint_with_progress(
    path: &Path,
    mut progress: impl FnMut() -> TaskResult<()>,
) -> TaskResult<Option<FileFingerprint>> {
    match fs::symlink_metadata(path) {
        Ok(_) => check_file_type(path, false)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_failure(error)),
    }
    let mut file = File::open(path).map_err(io_failure)?;
    let mut hash = Sha256::new();
    let mut file_bytes = 0;
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(io_failure)?;
        if count == 0 {
            break;
        }
        file_bytes += count as u64;
        hash.update(&buffer[..count]);
        progress()?;
    }
    Ok(Some(FileFingerprint {
        sha256: format!("{:x}", hash.finalize()),
        file_bytes,
    }))
}

#[cfg(unix)]
pub(crate) fn flush_parent(path: &Path) -> TaskResult<()> {
    let parent = path
        .parent()
        .ok_or_else(|| fault(ErrorCode::InvalidInput, "missing publication directory"))?;
    File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(io_failure)
}

#[cfg(not(unix))]
pub(crate) fn flush_parent(_: &Path) -> TaskResult<()> {
    Ok(())
}

pub(crate) fn io_failure(error: io::Error) -> TaskError {
    if error.kind() == io::ErrorKind::StorageFull {
        fault(ErrorCode::DiskFull, "media storage full")
    } else {
        fault(ErrorCode::StorageUnavailable, "media file operation failed")
    }
}

// An occupied non-file destination counts as a conflict and remains untouched.
pub(crate) fn final_file(path: &Path) -> TaskResult<Option<FileFingerprint>> {
    match fingerprint_file(path) {
        Err(error) if error.code == ErrorCode::VerificationFailed => Ok(Some(FileFingerprint {
            sha256: String::new(),
            file_bytes: 0,
        })),
        result => result,
    }
}

#[test]
fn seal_full_error_is_attributed_to_the_actual_boundary() {
    let media = io_failure(io::Error::from(io::ErrorKind::StorageFull));
    let sqlite = fault(ErrorCode::DiskFull, "LiveClip disk full");
    assert_eq!(
        seal_error(media.clone(), true, ErrorCode::DiskLow).code,
        ErrorCode::DiskLow
    );
    assert_eq!(
        seal_error(sqlite.clone(), true, ErrorCode::DbNoSpace).code,
        ErrorCode::DbNoSpace
    );
    assert_eq!(seal_error(media.clone(), false, ErrorCode::DiskLow), media);
    assert_eq!(
        seal_error(sqlite.clone(), false, ErrorCode::DbNoSpace),
        sqlite
    );
    let denied = io_failure(io::Error::from(io::ErrorKind::PermissionDenied));
    assert_eq!(seal_error(denied.clone(), true, ErrorCode::DiskLow), denied);
    let busy = fault(ErrorCode::StorageBusy, "database busy");
    assert_eq!(seal_error(busy.clone(), true, ErrorCode::DbNoSpace), busy);
}
