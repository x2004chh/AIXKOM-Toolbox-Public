use super::{
    WallClock,
    export::{self, ExportRuntime, PublishedSweep},
    ownership::{CaptureOwnership, ExportDestinationOwnership, WorkspaceWriters},
    scheduler::{ClaimedWork, Scheduler},
    tests::{DeniedPorts, NoWake},
};
use crate::liveclip_publication::tests::{References, artifacts, reserve_for};
use liveclip_export::ManagedExportExecutor;
use liveclip_service::*;
use media_process::FileGuard;
use std::{fs, path::Path, sync::Arc};

pub(super) struct ExportFixture {
    pub runtime: ExportRuntime,
    pub scheduler: Scheduler,
    pub receipt: ExportReceipt,
}

impl ExportFixture {
    pub(super) fn new(root: &Path) -> Self {
        let store = LiveclipStore::open(root).unwrap();
        let scopes = root.join("writer 账本");
        let ledger = root.join("授权 账本");
        let scratch = root.join("暂存 工作区");
        let destination = root.join("导出 目标");
        for path in [&scopes, &ledger, &scratch, &destination] {
            fs::create_dir(path).unwrap();
        }
        let scopes = Arc::new(WorkspaceWriters::open(&scopes).unwrap());
        let clock = Arc::new(WallClock);
        let wake = Arc::new(NoWake);
        let directories = export::directories(
            &ledger,
            &scratch,
            store.clone(),
            clock.clone(),
            scopes.clone(),
        )
        .unwrap();
        let service = Arc::new(
            LiveclipService::new(
                store.clone(),
                clock.clone(),
                wake.clone(),
                Arc::new(CaptureOwnership {
                    recordings: Ok(scopes.clone()),
                    destinations: Arc::new(ExportDestinationOwnership {
                        store: store.clone(),
                        scopes: Ok(scopes.clone()),
                    }),
                }),
            )
            .with_export_directories(Arc::new(directories.clone()))
            .with_media_references(Arc::new(References)),
        );
        let (_project, receipt) = reserve_for(&service, &directories, &destination);
        let scheduler = Scheduler::new(service.clone(), Some(Arc::new(DeniedPorts)))
            .with_export_sweep(PublishedSweep {
                directories: directories.clone(),
                store: store.clone(),
                clock,
                wake,
            });
        let media = Err(super::fault(
            ErrorCode::CapabilityUnavailable,
            "test_injects_stage",
            false,
        ));
        Self {
            scheduler,
            receipt,
            runtime: ExportRuntime {
                scopes,
                store,
                media,
                service,
                directories,
            },
        }
    }

    pub(super) fn claim(&self) -> ClaimedWork {
        let round = self.scheduler.dispatch_round(&[TaskKind::Export]).unwrap();
        round.export.unwrap().run().unwrap().1.unwrap()
    }
}

pub(super) struct BoundedSynthetic;
impl ExportPort for BoundedSynthetic {
    fn stage(
        &self,
        _: &ApprovedPlan,
        _: &ExportStaging,
        _: &dyn JobControl,
    ) -> TaskResult<Vec<VerifiedExportItem>> {
        unreachable!("fenced stage")
    }

    fn estimate_export_space(&self, _: &FrozenExportInput) -> TaskResult<ExportSpaceEstimate> {
        Ok(ExportSpaceEstimate {
            scratch_bytes: 4096,
            staging_bytes: 4096,
        })
    }
}

#[test]
fn session_export_settles_then_the_host_sweeps_published_scratch() {
    let root = super::tests::temp();
    let fixture = ExportFixture::new(root.path());
    let work = fixture.claim();
    let owner = work.task.lease.identity.clone();
    let mut pinned = None;
    let mut scratch = None;
    let result = fixture
        .runtime
        .run_claimed(work, &BoundedSynthetic, |scope, attempt, deadline| {
            let executor =
                ManagedExportExecutor::begin(scope, attempt.owner, attempt.previous, deadline)?;
            let prefix = attempt.context.scratch.directory.join("checkpoint-prefix");
            fs::write(&prefix, b"retained until verification").unwrap();
            pinned = Some(FileGuard::open(&prefix).unwrap());
            scratch = Some(attempt.context.scratch.directory.clone());
            let items = artifacts(&attempt.staging.staging_dir);
            let (receipt, guard) = executor.finish()?;
            assert!(receipt.job_empty);
            Ok(HeldExportStage::new(
                ExportStageOutcome::Ready(items),
                guard,
            ))
        })
        .unwrap();
    assert!(matches!(result, ExportRunOutcome::Published(ref receipt) if receipt.items.len() == 3));
    let scratch = scratch.unwrap();
    assert!(scratch.is_dir());
    drop(pinned);
    let (recovered, work) = fixture
        .scheduler
        .dispatch_round(&[])
        .unwrap()
        .export
        .unwrap()
        .run()
        .unwrap();
    assert!(recovered.deferred.is_empty());
    assert!(work.is_none());
    assert!(!scratch.exists());
    let receipt = fixture
        .runtime
        .store
        .export_receipt(&owner.task_id)
        .unwrap();
    assert_eq!(receipt.state, "published");
    let scope = fixture
        .runtime
        .scopes
        .export_scope(&receipt.export_id, false)
        .unwrap();
    assert_eq!(
        ManagedExportExecutor::previous_status(&scope, &owner).unwrap(),
        PreviousOwnerStatus::Reclaimed
    );
}
