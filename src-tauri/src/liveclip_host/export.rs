use super::{
    fault,
    ownership::WorkspaceWriters,
    scheduler::{ClaimedWork, WORK_LEASE},
};
use crate::liveclip_publication::ExportDirectories;
use liveclip_export::{ManagedExportExecutor, MediaExport};
use liveclip_service::{
    Clock, ErrorCode, EventWake, ExportPort, ExportRunOutcome, ExportWriterAttempt,
    HeldExportStage, LiveclipService, LiveclipStore, TaskFilter, TaskKind, TaskResult, TaskState,
};
use media_process::WriterScope;
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

const MAX_EXPORT_RUNTIME: Duration = Duration::from_secs(3600);

/// Read-only status probing and exclusive IO use the same persisted export-to-scope binding.
pub(super) fn directories(
    ledger: &Path,
    scratch: &Path,
    store: LiveclipStore,
    clock: Arc<dyn Clock>,
    scopes: Arc<WorkspaceWriters>,
) -> TaskResult<ExportDirectories> {
    let resolver = Arc::clone(&scopes);
    ExportDirectories::new_at(ledger, scratch, store, clock, move |id| {
        resolver.export_scope(id, false)
    })
    .map(|directories| {
        directories.with_writer_session_evidence(move |id, prior| {
            ManagedExportExecutor::previous_status(&scopes.export_scope(id, false)?, prior)
        })
    })
}

pub(crate) struct ExportRuntime {
    pub(super) directories: ExportDirectories,
    pub(super) service: Arc<LiveclipService>,
    pub(super) store: LiveclipStore,
    pub(super) scopes: Arc<WorkspaceWriters>,
    pub(super) media: TaskResult<MediaExport>,
}

impl ExportRuntime {
    pub(crate) fn directories(&self) -> &ExportDirectories {
        &self.directories
    }
    pub(crate) fn write_ready(&self) -> TaskResult<()> {
        self.media.as_ref().map(|_| ()).map_err(Clone::clone)
    }

    /// Use only for an export slot claimed by an ExportPass. The prepared intent recovery path
    /// is handled by the pass before it can offer new work.
    pub(crate) fn run(&self, work: ClaimedWork) -> TaskResult<ExportRunOutcome> {
        let media = self.media.as_ref().map_err(Clone::clone)?;
        self.run_claimed(work, media, |scope, attempt, deadline| {
            media.stage_with_writer(scope, attempt, deadline)
        })
    }

    pub(super) fn run_claimed(
        &self,
        work: ClaimedWork,
        adapter: &dyn ExportPort,
        stage: impl FnOnce(
            &WriterScope,
            ExportWriterAttempt<'_>,
            Instant,
        ) -> TaskResult<HeldExportStage>,
    ) -> TaskResult<ExportRunOutcome> {
        let ClaimedWork { task, mut slot } = work;
        if task.request.kind != TaskKind::Export {
            return Err(fault(
                ErrorCode::InvalidInput,
                "liveclip_export_claim_invalid",
                false,
            ));
        }
        let owner = task.lease.identity;
        let receipt = self.store.export_receipt(&owner.task_id)?;
        let review = self.store.review_details(&receipt.review_id)?;
        let deadline = Instant::now() + MAX_EXPORT_RUNTIME;
        self.service.run_export_with_writer(
            &owner,
            &review.project_id,
            adapter,
            WORK_LEASE,
            |attempt| {
                let writer = self
                    .scopes
                    .export_scope(&receipt.export_id, attempt.previous.is_none())?;
                let staged = stage(&writer, attempt, deadline);
                if staged.is_err() {
                    // The writer might have started. Only a held stage proves Job empty and EOF.
                    slot.retain_unverified();
                }
                staged
            },
        )
    }
}

pub(super) struct PublishedSweep {
    pub directories: ExportDirectories,
    pub store: LiveclipStore,
    pub clock: Arc<dyn Clock>,
    pub wake: Arc<dyn EventWake>,
}

impl PublishedSweep {
    pub(super) fn page(&self, after: Option<&str>, limit: u32) -> TaskResult<Option<String>> {
        let page = self.store.tasks(
            &TaskFilter {
                kind: Some(TaskKind::Export),
                state: Some(TaskState::Succeeded),
                limit,
            },
            after,
        )?;
        for item in page.items {
            let Some(record) = self.store.published_export_scratch(&item.task_id)? else {
                continue;
            };
            if let Err(error) = self.directories.sweep_published_scratch(&item.task_id)
                && self
                    .store
                    .record_export_cleanup_failure(
                        &record.scratch.owner,
                        &record.export_id,
                        error.code,
                        self.clock.now_ms(),
                    )
                    .is_ok()
            {
                self.wake.wake();
            }
        }
        Ok(page.next_after)
    }
}
