use crate::{
    Tools,
    staging::{Piece, Staging},
    verify,
};
use liveclip_service::{
    CaptureRecoveryIntent, CaptureRecoveryPort, CaptureRecoveryRequest, ContainerOrigin, ErrorCode,
    ExpiredLeaseCursor, FileFingerprint, HeldCaptureRecoveryEvidence, LiveclipService,
    RecoveryBatch, TaskResult, TaskView, VerifiedCaptureStaging, WriterGuard,
};
use media_process::{HeldRecordingFile, StorageError};
use std::fs::File;
use std::path::PathBuf;

/// Exclusive staging lock for a caller conducting more than one probe.
pub struct CaptureStagingGuard(Staging);

/// Recovery for the host's managed storage root, independent of room authorization.
pub struct CaptureRecovery {
    pub storage_root: PathBuf,
    pub tools: Tools,
}

impl CaptureRecoveryPort for CaptureRecovery {
    fn verify_staging(
        &self,
        request: &CaptureRecoveryRequest,
    ) -> TaskResult<Vec<VerifiedCaptureStaging>> {
        let staging = self.lock_staging(request)?;
        let mut verified = Vec::new();
        for intent in &request.pending {
            let Some(path) = closed_staging_path(&staging, request, intent)? else {
                continue;
            };

            // The L1 recovery writer guard has already confirmed reclamation. No old
            // lease heartbeat is possible or needed during this bounded verification.
            let media = match verify::media(
                &self.tools,
                &path,
                intent.intent_id.clone(),
                &|| Ok(()),
                false,
            ) {
                Ok((media, _, _)) => media,
                Err(error) if error.code == ErrorCode::VerificationFailed => continue,
                Err(error) => return Err(error),
            };
            let fingerprint = FileFingerprint {
                sha256: media.sha256,
                file_bytes: media.file_bytes,
            };
            if fingerprint == intent.expected {
                verified.push(VerifiedCaptureStaging {
                    intent_id: intent.intent_id.clone(),
                    fingerprint,
                });
            }
        }
        Ok(verified)
    }

    fn hold_intent_evidence(
        &self,
        request: &CaptureRecoveryRequest,
        intent: &CaptureRecoveryIntent,
        origin: Option<ContainerOrigin>,
        _writer: &dyn WriterGuard,
    ) -> TaskResult<Option<Box<dyn HeldCaptureRecoveryEvidence>>> {
        let guard = self.hold_staging(request)?;
        let staging = &guard.0;
        let Some(path) = closed_staging_path(staging, request, intent)? else {
            return Ok(None);
        };
        let name = path.file_name().expect("checked capture name");
        let piece =
            Piece::parse(name.to_str().expect("ASCII capture name")).expect("checked piece");
        let journal_path = staging.journal(piece);
        let journal_name = journal_path.file_name().expect("checked journal name");
        let file = HeldRecordingFile::open(&staging.dir, name).map_err(held_error)?;
        let held_journal = file.open_journal(journal_name).map_err(held_error)?;

        // Recheck only after both names have been pinned. Keep their handles
        // through decode, fingerprint, origin, publish and the final commit.
        if !staging.proves_closed(piece, intent.expected.file_bytes)? {
            return Ok(None);
        }
        let (media, _) = match verify::media_from_held_file(
            &self.tools,
            &path,
            intent.intent_id.clone(),
            file.file(),
        ) {
            Err(error) if error.code == ErrorCode::VerificationFailed => return Ok(None),
            result => result?,
        };
        let fingerprint = FileFingerprint {
            sha256: media.sha256,
            file_bytes: media.file_bytes,
        };
        if fingerprint != intent.expected {
            return Ok(None);
        }
        let observed = if origin.is_some() {
            self.probe_origin_with_staging(&guard, request, intent)?
        } else {
            None
        };
        Ok(Some(Box::new(HeldIntent {
            _guard: guard,
            _journal: held_journal,
            file,
            destination: piece.names().1,
            fingerprint,
            observed,
        })))
    }

    fn verify_container_origin(
        &self,
        request: &CaptureRecoveryRequest,
        intent: &CaptureRecoveryIntent,
        _expected: ContainerOrigin,
    ) -> TaskResult<Option<ContainerOrigin>> {
        let staging = self.lock_staging(request)?;
        let Some(path) = closed_staging_path(&staging, request, intent)? else {
            return Ok(None);
        };
        verify::probe_origin(&self.tools, &path)
    }
}

impl CaptureRecovery {
    pub fn hold_staging(
        &self,
        request: &CaptureRecoveryRequest,
    ) -> TaskResult<CaptureStagingGuard> {
        self.lock_staging(request).map(CaptureStagingGuard)
    }

    pub fn probe_origin_with_staging(
        &self,
        guard: &CaptureStagingGuard,
        request: &CaptureRecoveryRequest,
        intent: &CaptureRecoveryIntent,
    ) -> TaskResult<Option<ContainerOrigin>> {
        if guard.0.relative != request.relative_dir
            || guard.0.dir != self.storage_root.join(&request.relative_dir)
        {
            return Err(crate::error(
                ErrorCode::VerificationFailed,
                "staging guard differs from recovery request",
            ));
        }
        let Some(path) = closed_staging_path(&guard.0, request, intent)? else {
            return Ok(None);
        };
        verify::probe_origin(&self.tools, &path)
    }

    fn lock_staging(&self, request: &CaptureRecoveryRequest) -> TaskResult<Staging> {
        Staging::lock_recording(
            &self.storage_root,
            &request.recording_id,
            request.attempt,
            &request.relative_dir,
        )
    }
}

struct HeldIntent {
    file: HeldRecordingFile,
    _journal: File,
    _guard: CaptureStagingGuard,
    destination: String,
    fingerprint: FileFingerprint,
    observed: Option<ContainerOrigin>,
}

impl HeldCaptureRecoveryEvidence for HeldIntent {
    fn fingerprint(&self) -> TaskResult<&FileFingerprint> {
        Ok(&self.fingerprint)
    }

    fn origin(&self) -> TaskResult<Option<ContainerOrigin>> {
        Ok(self.observed)
    }

    fn flush_and_publish(&mut self) -> TaskResult<bool> {
        self.file
            .flush_and_link(self.destination.as_ref())
            .map_err(held_error)
    }
}

fn held_error(problem: StorageError) -> liveclip_service::TaskError {
    match problem {
        StorageError::Os { source, .. } => crate::storage(source),
        _ => crate::error(
            ErrorCode::VerificationFailed,
            "capture file identity is unstable",
        ),
    }
}

fn closed_staging_path(
    staging: &Staging,
    request: &CaptureRecoveryRequest,
    intent: &CaptureRecoveryIntent,
) -> TaskResult<Option<PathBuf>> {
    let Some(name) = intent
        .staging_relative_path
        .strip_prefix(&request.relative_dir)
        .and_then(|suffix| suffix.strip_prefix('/'))
    else {
        return Ok(None);
    };
    let Some(piece) = Piece::parse(name) else {
        return Ok(None);
    };
    let (ready, destination) = piece.names();
    if ready != name
        || piece.attempt == 0
        || piece.attempt > request.attempt
        || intent.destination_relative_path != format!("{}/{destination}", staging.relative)
        || !staging.proves_closed(piece, intent.expected.file_bytes)?
    {
        return Ok(None);
    }
    Ok(Some(staging.dir.join(ready)))
}

/// Recording recovery entry for host scheduling. Select one path per sweep.
pub fn recover_recording_jobs(
    service: &LiveclipService,
    adapter: Option<&dyn CaptureRecoveryPort>,
) -> TaskResult<Vec<TaskView>> {
    match adapter {
        Some(adapter) => service.recover_capture_with(adapter),
        None => service.recover_expired(),
    }
}

/// Recording recovery that checks origins. Use once per sweep in place of legacy recovery.
pub fn recover_recording_jobs_with_origins(
    service: &LiveclipService,
    adapter: Option<&dyn CaptureRecoveryPort>,
) -> TaskResult<Vec<TaskView>> {
    match adapter {
        Some(adapter) => service.recover_capture_with_origins(adapter),
        None => service.recover_expired(),
    }
}

/// Recover one bounded page of recording jobs using exact container-origin evidence.
pub fn recover_recording_jobs_batch_with_origins(
    service: &LiveclipService,
    adapter: &dyn CaptureRecoveryPort,
    after: Option<&ExpiredLeaseCursor>,
    limit: u32,
) -> TaskResult<RecoveryBatch> {
    service.recover_capture_batch_with_origins(adapter, after, limit)
}

pub fn recover_recording_jobs_batch_with_held_evidence(
    service: &LiveclipService,
    adapter: &dyn CaptureRecoveryPort,
    after: Option<&ExpiredLeaseCursor>,
    limit: u32,
) -> TaskResult<RecoveryBatch> {
    service.recover_capture_batch_with_held_evidence(adapter, after, limit)
}
