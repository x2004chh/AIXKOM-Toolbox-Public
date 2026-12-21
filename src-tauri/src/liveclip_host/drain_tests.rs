use super::{
    WallClock,
    export_tests::{BoundedSynthetic, ExportFixture},
    ownership::writer_identity,
    scheduler::Scheduler,
    tests::{DeniedPorts, NoWake},
};
use liveclip_export::{ExportMediaExecutor, ManagedExportExecutor};
use liveclip_service::*;
use media_process::{WriterScope, WriterSessionStatus};
use serde_json::json;
use std::{
    fs, io,
    path::Path,
    process::Command,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

const CHILD: &str = "AIXKOM_L10B4_DRAIN_CHILD";
const WAIT: Duration = Duration::from_secs(10);

#[test]
fn export_job_forced_stop_fixture() {
    if let Some(ready) = std::env::var_os(CHILD) {
        fs::write(ready, b"running").unwrap();
        thread::sleep(Duration::from_secs(45));
    }
}

fn command(ready: &Path) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "liveclip_host::drain_tests::export_job_forced_stop_fixture",
        ])
        .env(CHILD, ready);
    command
}

fn await_child(path: &Path) {
    let deadline = Instant::now() + WAIT;
    while !path.is_file() {
        assert!(Instant::now() < deadline, "owned child did not start");
        thread::sleep(Duration::from_millis(10));
    }
}

fn queue_recording(service: &LiveclipService) -> SubmissionReceipt {
    let room = service.rooms(false).unwrap().remove(0);
    service
        .claim_broadcast(&BroadcastClaim {
            room_id: room.room_id,
            identity: BroadcastIdentity::ProviderStable("next-broadcast".into()),
            recording_task: TaskSubmission {
                request_id: "recording-competition".into(),
                kind: TaskKind::Recording,
                input_version: 1,
                input: json!({}),
                max_attempts: 3,
            },
        })
        .unwrap()
}

#[test]
fn host_scheduler_yields_export_with_a_reclaimed_job_and_durable_checkpoint() {
    let root = super::tests::temp();
    let fixture = ExportFixture::new(root.path());
    let work = fixture.claim();
    let owner = work.task.lease.identity.clone();
    let ready = root.path().join("export ready");
    let checkpoint = Checkpoint {
        version: 1,
        position: json!({
            "export_id": fixture.receipt.export_id, "plan_sha256": fixture.receipt.plan_sha256,
            "strategy": 1, "next_segment": 0,
        }),
    };
    let (signal, started) = mpsc::channel();
    let elapsed = thread::scope(|scope| {
        let observer = scope.spawn(|| {
            await_child(&ready);
            let start = Instant::now();
            let record = queue_recording(&fixture.runtime.service);
            assert!(signal.send(start).is_ok());
            record
        });
        let result = fixture
            .runtime
            .run_claimed(work, &BoundedSynthetic, |writer, attempt, deadline| {
                let executor = ManagedExportExecutor::begin(
                    writer,
                    attempt.owner,
                    attempt.previous,
                    deadline,
                )?;
                let mut decision = CheckpointDecision::Continue;
                let child = executor.run_checked(
                    &mut command(&ready),
                    "fixture encode",
                    Duration::from_secs(20),
                    &mut || {
                        decision = attempt
                            .context
                            .control
                            .checkpoint(&checkpoint)
                            .map_err(|e| io::Error::other(e.message))?;
                        if decision == CheckpointDecision::Continue {
                            Ok(())
                        } else {
                            Err(io::Error::other("competition"))
                        }
                    },
                );
                assert!(child.is_err());
                assert_eq!(decision, CheckpointDecision::Yield);
                let (receipt, guard) = executor.finish()?;
                assert!(receipt.job_empty);
                assert_eq!(receipt.commands_started, 1);
                assert_eq!(receipt.commands_exited_with_eof, 1);
                Ok(HeldExportStage::new(
                    ExportStageOutcome::Suspended(decision),
                    guard,
                ))
            })
            .unwrap();
        let start = started.recv_timeout(WAIT).unwrap();
        assert_eq!(
            result,
            ExportRunOutcome::Suspended(CheckpointDecision::Yield)
        );
        let record = observer.join().unwrap();
        let round = fixture
            .scheduler
            .dispatch_round(&[TaskKind::Recording])
            .unwrap();
        assert!(round.export.is_some(), "export slot should be reusable");
        assert!(round.claims.iter().any(|work| {
            work.as_ref()
                .is_ok_and(|work| work.task.lease.identity.task_id == record.task_id)
        }));
        start.elapsed()
    });
    println!(
        "L10b-4 host competition slot release: {} ms",
        elapsed.as_millis()
    );
    assert!(elapsed < Duration::from_secs(30), "{elapsed:?}");
    assert!(
        elapsed >= Duration::from_secs(2),
        "the living child must reach forced Job stop"
    );
    let task = fixture.runtime.store.task(&owner.task_id).unwrap();
    assert_eq!(task.state, TaskState::Queued);
    assert_eq!(task.checkpoint, Some(checkpoint));
    let writer = fixture
        .runtime
        .scopes
        .export_scope(&fixture.receipt.export_id, false)
        .unwrap();
    let native = writer.try_acquire().unwrap().unwrap();
    assert!(matches!(
        native.previous_session_status(&writer_identity(&owner)),
        WriterSessionStatus::Reclaimed(_)
    ));
}

#[test]
fn drain_waits_for_live_job_receipt_listener_and_critical_write_with_empty_store() {
    let root = super::tests::temp();
    let store = LiveclipStore::open(root.path()).unwrap();
    let service = Arc::new(LiveclipService::new(
        store,
        Arc::new(WallClock),
        Arc::new(NoWake),
        Arc::new(DeniedPorts),
    ));
    let scheduler = Scheduler::new(service, None);
    let listener = scheduler.register_listener().unwrap();
    let critical_write = scheduler.register_critical_write().unwrap();
    let slot = scheduler.try_reserve_source().unwrap();

    let state = root.path().join("作业 证据");
    fs::create_dir(&state).unwrap();
    let scope = WriterScope::initialize(&state, [7; 16]).unwrap();
    let owner = TaskFence {
        task_id: "fixture-job".into(),
        owner_id: "fixture".into(),
        generation: 1,
        fence: "fence".into(),
    };
    let ready = root.path().join("drain ready");
    let start = Instant::now();
    thread::scope(|threads| {
        let child = threads.spawn(|| {
            let executor =
                ManagedExportExecutor::begin(&scope, &owner, None, start + WAIT).unwrap();
            let stopped =
                executor.run_checked(&mut command(&ready), "fixture drain", WAIT, &mut || {
                    if listener.stop_requested() {
                        Err(io::Error::other("drain"))
                    } else {
                        Ok(())
                    }
                });
            assert!(stopped.is_err());
            let (receipt, guard) = executor.finish().unwrap();
            assert!(
                receipt.job_empty && receipt.commands_started == receipt.commands_exited_with_eof
            );
            drop(guard);
        });
        await_child(&ready);
        let pending = scheduler.begin_drain().unwrap();
        assert_eq!(pending.service.workers_pending, 0);
        assert_eq!(pending.occupied_slots, 1);
        assert_eq!(pending.listeners_pending, 1);
        assert_eq!(pending.critical_writes_pending, 1);
        assert!(!pending.complete);
        assert!(scheduler.try_reserve_source().is_none());
        assert!(scheduler.register_listener().is_err());
        child.join().unwrap();
    });
    drop(slot);
    assert!(!scheduler.drain_progress().unwrap().complete);
    listener.complete();
    assert!(!scheduler.drain_progress().unwrap().complete);
    critical_write.complete();
    assert!(scheduler.drain_progress().unwrap().complete);
}

#[test]
fn drain_preserves_a_persisted_stop_decision() {
    let root = super::tests::temp();
    let fixture = ExportFixture::new(root.path());
    let service = &fixture.runtime.service;
    let record = queue_recording(service);
    let mut round = fixture
        .scheduler
        .dispatch_round(&[TaskKind::Recording])
        .unwrap();
    let work = round.claims.pop().unwrap().unwrap();
    let now = WallClock.now_ms();
    let owner = &work.task.lease.identity;
    assert_eq!(owner.task_id, record.task_id);
    let view = fixture
        .runtime
        .store
        .recording_work(owner, now)
        .unwrap()
        .view;
    service
        .stop_recording_checked(
            &RevisionRequest {
                request_id: "stop-and-dispatch-first".into(),
                expected_revision: view.revision,
            },
            &view.recording_id,
            StopMode::SaveAndDispatch,
        )
        .unwrap();
    assert!(!fixture.scheduler.begin_drain().unwrap().complete);
    assert_eq!(
        fixture
            .runtime
            .store
            .recording_stop_mode(owner, WallClock.now_ms())
            .unwrap()
            .as_deref(),
        Some("save_and_dispatch")
    );
}
