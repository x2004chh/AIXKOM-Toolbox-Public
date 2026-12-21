mod snapshot;

use super::{
    WallClock, fault,
    scheduler::{ClaimedWork, WORK_LEASE},
    storage_error,
};
use liveclip_legacy::{LegacyAdapter, PreviewReport, prepare_import};
use liveclip_service::{
    Clock, ErrorCode, LegacyCompatibility, LegacyImportProgress, LegacyImportService,
    LegacyPreview, LiveclipService, RevisionRequest, ShutdownHook, SubmissionReceipt, TaskFinish,
    TaskKind, TaskResult, WorkerQueue,
};
use media_process::DirectoryGuard;
use serde::Serialize;
use snapshot::OfflineRoot;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;

const TTL: Duration = Duration::from_secs(300);
const MAX_PREVIEWS: usize = 16;
const IMPORT_PAGE: u32 = 32;

#[derive(Clone, Copy)]
pub(crate) enum LegacyRootEvidence {
    Unproven,
    /// The native UI obtained explicit confirmation that the selected root is an offline copy.
    UserConfirmedOfflineCopy,
}

#[derive(Serialize)]
pub(crate) struct LegacyPreviewTicket {
    pub reference: String,
    pub expires_at_ms: i64,
    pub partial: bool,
    pub report: PreviewReport,
}

struct Preview {
    root: OfflineRoot,
    snapshot: LegacyPreview,
    evidence_hash: [u8; 32],
    deadline: Instant,
}

pub(crate) struct LegacyRuntime {
    service: Arc<LiveclipService>,
    previews: Mutex<HashMap<Uuid, Arc<Preview>>>,
}

impl LegacyRuntime {
    pub(super) fn new(service: Arc<LiveclipService>) -> Self {
        Self {
            service,
            previews: Mutex::default(),
        }
    }

    /// Native-only. Pass the path and guard from Selections::take_legacy_root.
    pub(crate) fn preview(
        &self,
        path: PathBuf,
        directory: DirectoryGuard,
        evidence: LegacyRootEvidence,
    ) -> TaskResult<LegacyPreviewTicket> {
        if !matches!(evidence, LegacyRootEvidence::UserConfirmedOfflineCopy) {
            return Err(fault(
                ErrorCode::InsufficientEvidence,
                "liveclip_legacy_root_not_quiescent",
                false,
            ));
        }
        let root = OfflineRoot::new(path, directory)?;
        let (report, evidence_hash) = root.inspect()?;
        let deadline = Instant::now() + TTL;
        let reference = Uuid::new_v4();
        let mut previews = self.previews.lock().map_err(|_| lock_error())?;
        previews.retain(|_, preview| preview.deadline > Instant::now());
        if previews.len() >= MAX_PREVIEWS {
            return Err(fault(
                ErrorCode::StorageBusy,
                "liveclip_legacy_preview_capacity",
                true,
            ));
        }
        let partial = report
            .preview
            .records
            .iter()
            .any(|record| record.compatibility != LegacyCompatibility::Imported);
        previews.insert(
            reference,
            Arc::new(Preview {
                root,
                snapshot: report.preview.clone(),
                evidence_hash,
                deadline,
            }),
        );
        Ok(LegacyPreviewTicket {
            reference: reference.simple().to_string(),
            expires_at_ms: WallClock.now_ms().saturating_add(TTL.as_millis() as i64),
            partial,
            report,
        })
    }

    pub(crate) fn confirm(
        &self,
        command: &RevisionRequest,
        reference: &str,
        indices: &[u32],
    ) -> TaskResult<SubmissionReceipt> {
        if command.expected_revision != 0 {
            return Err(fault(
                ErrorCode::RevisionConflict,
                "liveclip_legacy_confirm_revision",
                false,
            ));
        }
        let id = Uuid::parse_str(reference).map_err(|_| expired())?;
        let preview = {
            let mut previews = self.previews.lock().map_err(|_| lock_error())?;
            previews.retain(|_, preview| preview.deadline > Instant::now());
            previews.get(&id).cloned().ok_or_else(expired)?
        };
        prepare_import(&preview.snapshot, indices)?;
        // Retain the read-only proof through the confirmation write.
        let proof = preview.root.prove()?;
        let checked = LegacyAdapter::new(preview.root.access(&proof))
            .preview_with_report(preview.root.path())?;
        if checked.preview != preview.snapshot
            || proof.hash() != preview.evidence_hash
            || preview.root.prove()?.hash() != preview.evidence_hash
        {
            return Err(fault(
                ErrorCode::VerificationFailed,
                "liveclip_legacy_snapshot_changed",
                false,
            ));
        }
        if Instant::now() >= preview.deadline {
            return Err(expired());
        }
        // Only selected importable rows become historical data. Format diagnostics
        // are retained by L1 as unresolved evidence with no target record.
        let mut selected = indices.to_vec();
        for (index, row) in checked.preview.records.iter().enumerate() {
            if row.sanitized_payload.is_null()
                && matches!(
                    row.compatibility,
                    LegacyCompatibility::Unsupported | LegacyCompatibility::Quarantined
                )
            {
                selected.push(index as u32);
            }
        }
        self.service
            .submit_import(&command.request_id, &checked.preview, &selected)
    }

    /// Use the durable cursor of the confirmed L4 task. No access to the old tree is needed.
    pub(crate) fn run(&self, work: ClaimedWork) -> TaskResult<LegacyImportProgress> {
        let ClaimedWork { task, slot: _slot } = work;
        if task.request.kind != TaskKind::Import {
            return Err(fault(
                ErrorCode::InvalidInput,
                "liveclip_legacy_claim_invalid",
                false,
            ));
        }
        let owner = task.lease.identity;
        let mut progress = self.service.legacy_import_progress(&owner.task_id)?;
        while matches!(progress.batch.state.as_str(), "confirmed" | "importing") {
            if !self.service.drain_progress()?.accepting_tasks {
                self.service.finish(&owner, &TaskFinish::Yielded)?;
                break;
            }
            self.service.heartbeat(&owner, WORK_LEASE)?;
            progress = self.service.commit_legacy_import_batch(
                &owner,
                progress.next_record,
                IMPORT_PAGE,
            )?;
        }
        Ok(progress)
    }
}

fn expired() -> liveclip_service::TaskError {
    fault(
        ErrorCode::InvalidInput,
        "liveclip_legacy_preview_invalid_or_expired",
        false,
    )
}

fn lock_error() -> liveclip_service::TaskError {
    storage_error("liveclip_legacy_preview_lock_failed")
}
