use super::*;
use liveclip_service::*;
use media_process::WriterIdentity;
use serde_json::json;
use std::{
    path::PathBuf,
    process::{Child, Command},
    sync::atomic::{AtomicI64, Ordering},
    thread,
    time::{Duration, Instant},
};

const NOW: i64 = 1000;
const LEASE: Duration = Duration::from_millis(100);
const NONCE: [u8; 16] = [17; 16];
const TARGET: &str = "导出 成品";
const SCRATCH_BYTES: &[u8] = b"trusted synthetic prefix";
const PAYLOADS: [(&str, ExportItemKind, &[u8]); 3] = [
    ("clip.mp4", ExportItemKind::Video, b"synthetic clip"),
    ("clip.srt", ExportItemKind::Subtitles, b""),
    (
        "manifest.json",
        ExportItemKind::Manifest,
        br#"{"fixture":true}"#,
    ),
];

struct TestClock(AtomicI64);
impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct TestOwnership;
impl EventWake for TestOwnership {
    fn wake(&self) {}
}
impl WriterGuard for TestOwnership {
    fn previous_owner_status(&self, _: &TaskFence) -> TaskResult<PreviousOwnerStatus> {
        Ok(PreviousOwnerStatus::Reclaimed)
    }
}
impl WriterOwnershipPort for TestOwnership {
    fn acquire(&self, _: &WriteScope) -> TaskResult<Box<dyn WriterGuard>> {
        Ok(Box::new(Self))
    }
}

pub(crate) struct References;
struct HeldSource(PathBuf, media_process::FileGuard);
impl HeldExportMedia for HeldSource {
    fn readonly_path(&self) -> &Path {
        &self.0
    }
}
impl MediaReferencePort for References {
    fn resolve_readonly(&self, _: &str) -> TaskResult<PathBuf> {
        unreachable!("test requests a pinned managed file")
    }

    fn hold_export_media(
        &self,
        request: &ExportMediaReference<'_>,
    ) -> TaskResult<Option<Box<dyn HeldExportMedia>>> {
        let ExportMediaLocator::Managed(path) = request.locator else {
            panic!("expected managed source");
        };
        Ok(Some(Box::new(HeldSource(
            path.into(),
            media_process::FileGuard::open(path).map_err(storage)?,
        ))))
    }
}

struct Fixture {
    root: PathBuf,
    clock: Arc<TestClock>,
    store: LiveclipStore,
    directories: ExportDirectories,
    service: LiveclipService,
}

impl Fixture {
    fn open(root: &Path, now: i64) -> Self {
        let private = root.join("私有 根");
        fs::create_dir_all(root.join("导出 位置").join("目标 父目录")).unwrap();
        fs::create_dir_all(private.join("writer")).unwrap();
        let writer_root = private.join("writer");
        let store = LiveclipStore::open(&private).unwrap();
        let clock = Arc::new(TestClock(AtomicI64::new(now)));
        let directories =
            ExportDirectories::new(&private, store.clone(), clock.clone(), move |export_id| {
                WriterScope::open(&writer_root.join(export_id), NONCE).map_err(io_error)
            })
            .unwrap();
        let service = LiveclipService::new(
            store.clone(),
            clock.clone(),
            Arc::new(TestOwnership),
            Arc::new(TestOwnership),
        )
        .with_export_directories(Arc::new(directories.clone()))
        .with_media_references(Arc::new(References));
        Self {
            root: root.into(),
            clock,
            store,
            directories,
            service,
        }
    }

    fn parent(&self) -> PathBuf {
        self.root.join("导出 位置").join("目标 父目录")
    }

    fn target(&self) -> PathBuf {
        self.parent().join(TARGET)
    }

    fn scratch_path(&self, receipt: &ExportReceipt, key: &str) -> PathBuf {
        self.root
            .join("私有 根/export-scratch")
            .join(format!("export-{}", receipt.export_id))
            .join(format!("generation-{key}"))
    }

    fn reserve(&self) -> (String, ExportReceipt) {
        let (project_id, receipt) = reserve_for(&self.service, &self.directories, &self.parent());
        let scope = self.root.join("私有 根/writer").join(&receipt.export_id);
        fs::create_dir(&scope).unwrap();
        WriterScope::initialize(&scope, NONCE).unwrap();
        record(
            &self.directories.0.ledger,
            "test-reservation.json",
            &(project_id.clone(), &receipt.task_id),
        )
        .unwrap();
        (project_id, receipt)
    }

    fn claim(&self) -> TaskFence {
        let now = self.clock.now_ms();
        self.store
            .claim_kinds("export-worker", now, now + 100, &[TaskKind::Export])
            .unwrap()
            .unwrap()
            .lease
            .identity
    }

    fn writer_finished(
        &self,
        export: &ExportReceipt,
        current: &TaskFence,
        prior: Option<&TaskFence>,
    ) {
        let identity = |owner: &TaskFence| WriterIdentity {
            task_id: owner.task_id.clone(),
            owner_id: owner.owner_id.clone(),
            generation: owner.generation,
            fence: owner.fence.clone(),
        };
        let scope = (self.directories.0.writer_scope)(&export.export_id).unwrap();
        let mut guard = scope.try_acquire().unwrap().unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "liveclip_publication::tests::writer_worker"]);
        let mut writer = guard
            .spawn_writer(
                identity(current),
                prior.map(identity).as_ref(),
                &mut command,
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if matches!(writer.poll_reclaim().unwrap(), WriterStatus::Reclaimed(_)) {
                assert!(writer.output().unwrap().status.success());
                return;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn recover(&self) -> RecoveryBatch {
        self.service
            .recover_non_capture_expired_batch(NonCaptureRecoveryScope::Export, None, 8)
            .unwrap()
    }
}

pub(crate) fn reserve_for(
    service: &LiveclipService,
    directories: &ExportDirectories,
    parent: &Path,
) -> (String, ExportReceipt) {
    let room = service
        .mutate_room(
            &revision("create-room", 0),
            &MonitorChange::Create(RoomSettings {
                provider: "fixture".into(),
                room_key: "offline-room".into(),
                display_name: "离线".into(),
                source_ref: "fixture".into(),
                media_settings: json!({}),
                route_settings: json!([{"lane":"product","rule_version_id":null,"parameters":{}}]),
            }),
        )
        .unwrap();
    let room = service
        .mutate_room(
            &revision("arm-room", room.revision),
            &MonitorChange::SetArmed {
                room_id: room.room_id,
                armed: true,
            },
        )
        .unwrap();
    let recording = service
        .claim_broadcast(&BroadcastClaim {
            room_id: room.room_id,
            identity: BroadcastIdentity::ProviderStable("offline-session".into()),
            recording_task: TaskSubmission {
                request_id: "recording".into(),
                kind: TaskKind::Recording,
                input_version: 1,
                input: json!({}),
                max_attempts: 3,
            },
        })
        .unwrap();
    let owner = service
        .claim("fixture-recorder", LEASE)
        .unwrap()
        .unwrap()
        .lease
        .identity;
    let work = directories
        .0
        .store
        .recording_work(&owner, directories.0.clock.now_ms())
        .unwrap();
    let staging = format!(
        "{}/attempt-{}-segment-0.pending",
        work.relative_dir, work.view.attempt
    );
    let target = format!(
        "{}/attempt-{}-segment-0.ts",
        work.relative_dir, work.view.attempt
    );
    fs::create_dir_all(
        directories
            .0
            .store
            .storage_directory()
            .join(&work.relative_dir),
    )
    .unwrap();
    fs::write(
        directories.0.store.storage_directory().join(&staging),
        b"source",
    )
    .unwrap();
    let media = VerifiedMedia {
        media_id: "test-media".into(),
        sha256: digest(b"source"),
        file_bytes: 6,
        duration_ms: 3000,
        streams: json!([{"index":0}]),
        first_pts: Some(0),
        timebase: Some(TimeBase {
            numerator: 1,
            denominator: 1000,
        }),
        source_start_ms: None,
        source_time_basis: None,
    };
    service
        .seal_segment_with_origin(
            &owner,
            &ClosedSegment {
                segment: 0,
                staged_relative_path: staging,
                destination_relative_path: target,
                media: media.clone(),
            },
            ContainerOrigin {
                stream_index: 0,
                pts: 0,
                numerator: 1,
                denominator: 1000,
            },
        )
        .unwrap();
    service.finish(&owner, &TaskFinish::Succeeded).unwrap();
    let project = service
        .create_project(
            &revision("project", 0),
            "offline",
            std::slice::from_ref(&media.media_id),
        )
        .unwrap();
    let track = service
        .import_srt_with_offset(
            &revision("srt", 0),
            &media.media_id,
            "1\n00:00:00,100 --> 00:00:01,100\nOffline\n",
            0,
        )
        .unwrap();
    let rules = service
        .write_rule_version(
            &revision("rules", 0),
            &RulePackChange::Create {
                display_name: "offline".into(),
                rules: json!({}),
            },
        )
        .unwrap();
    let draft = service
        .create_draft(&ReviewDraft {
            task_id: recording.task_id.clone(),
            project_id: project.project_id.clone(),
            media_id: media.media_id.clone(),
            transcript_id: track.transcript_id,
            rule_version_id: rules.rule_version_id,
            plan: ReviewPlan {
                version: 1,
                settings: json!({}),
                segments: vec![PlanSegment {
                    media_id: media.media_id,
                    media_sha256: media.sha256,
                    source: TimeSpan {
                        start_ms: 20,
                        end_ms: 2000,
                    },
                }],
            },
            operator_id: "fixture".into(),
            evidence_segment_ids: vec![],
        })
        .unwrap();
    service
        .revise(&ReviewUpdate {
            task_id: recording.task_id,
            review_id: draft.review_id.clone(),
            expected_revision: 1,
            operator_id: "fixture".into(),
            change: ReviewChange::Approve,
            evidence_segment_ids: vec![],
            reason: String::new(),
        })
        .unwrap();
    let destination_key = directories.authorize_destination(parent, TARGET).unwrap();
    let submission = service
        .submit_export(
            &revision("export", 2),
            &ExportSubmission {
                review_id: draft.review_id,
                review_revision: 2,
                destination_key,
            },
        )
        .unwrap();
    let receipt = service.export_receipt(&submission.task_id).unwrap();
    (project.project_id, receipt)
}

fn revision(id: &str, expected_revision: u64) -> RevisionRequest {
    RevisionRequest {
        request_id: id.into(),
        expected_revision,
    }
}

fn temp() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("L10b-3 真实 NTFS ")
        .tempdir()
        .unwrap()
}

pub(crate) fn artifacts(path: &Path) -> Vec<VerifiedExportItem> {
    PAYLOADS
        .iter()
        .map(|(name, kind, bytes)| {
            fs::write(path.join(name), bytes).unwrap();
            VerifiedExportItem {
                relative_path: (*name).into(),
                kind: *kind,
                sha256: digest(bytes),
                file_bytes: bytes.len() as u64,
                verification: json!({"synthetic":true}),
            }
        })
        .collect()
}

fn assert_contents(root: &Path, receipt: &ExportReceipt) {
    assert_eq!(fs::read_dir(root).unwrap().count(), 3);
    assert_eq!(receipt.items.len(), 3);
    for (name, _, bytes) in PAYLOADS {
        assert_eq!(fs::read(root.join(name)).unwrap(), bytes);
        let item = receipt
            .items
            .iter()
            .find(|item| item.relative_path == name)
            .unwrap();
        assert_eq!(item.state, "published");
        assert_eq!(item.sha256.as_deref(), Some(digest(bytes).as_str()));
        assert_eq!(item.file_bytes, Some(bytes.len() as u64));
    }
}

struct Synthetic<'a> {
    fixture: &'a Fixture,
    owner: &'a TaskFence,
    receipt: &'a ExportReceipt,
    prior: Option<&'a TaskFence>,
    expected_prefix: Option<&'a [u8]>,
}

impl ExportPort for Synthetic<'_> {
    fn estimate_export_space(&self, _: &FrozenExportInput) -> TaskResult<ExportSpaceEstimate> {
        Ok(ExportSpaceEstimate {
            scratch_bytes: 4096,
            staging_bytes: 4096,
        })
    }

    fn stage_with_context(
        &self,
        _: &FrozenExportInput,
        staging: &ExportStaging,
        context: &ExportStageContext<'_>,
    ) -> ExportStageOutcome {
        let prefix = context.scratch.directory.join("segment-000000.mp4");
        match self.expected_prefix {
            Some(bytes) => {
                assert!(context.checkpoint.is_some());
                assert_eq!(fs::read(&prefix).unwrap(), bytes);
            }
            None => assert!(context.checkpoint.is_none()),
        }
        if self.expected_prefix != Some(SCRATCH_BYTES) {
            fs::write(&prefix, SCRATCH_BYTES).unwrap();
        }
        self.fixture
            .writer_finished(self.receipt, self.owner, self.prior);
        let checkpoint = Checkpoint {
            version: 1,
            position: json!({
                "export_id": self.receipt.export_id, "plan_sha256": self.receipt.plan_sha256, "strategy": 1, "next_segment": 1,
            }),
        };
        assert_eq!(
            context.control.checkpoint(&checkpoint).unwrap(),
            CheckpointDecision::Continue
        );
        ExportStageOutcome::Ready(artifacts(&staging.staging_dir))
    }
}

#[test]
fn writer_worker() {}

#[test]
fn publication_worker() {
    let Some(root) = std::env::var_os("L10B_3_CHILD_ROOT") else {
        return;
    };
    let fixture = Fixture::open(Path::new(&root), NOW);
    let (project, receipt) = fixture.reserve();
    let owner = fixture.claim();
    fixture
        .service
        .run_export_with_context(
            &owner,
            &project,
            &Synthetic {
                fixture: &fixture,
                owner: &owner,
                receipt: &receipt,
                prior: None,
                expected_prefix: None,
            },
            LEASE,
        )
        .unwrap();
    panic!("child should have stopped at its crash point");
}

pub(super) fn crash_point(point: &str) {
    if std::env::var("L10B_3_CHILD_POINT").as_deref() != Ok(point) {
        return;
    }
    let root = PathBuf::from(std::env::var_os("L10B_3_CHILD_ROOT").unwrap());
    fs::write(root.join("停在这里"), point).unwrap();
    loop {
        thread::park();
    }
}

struct TestChild(Child);
impl Drop for TestChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn kill_at(root: &Path, point: &str) -> (Fixture, String, ExportReceipt) {
    let mut child = TestChild(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "liveclip_publication::tests::publication_worker",
                "--nocapture",
            ])
            .env("L10B_3_CHILD_ROOT", root)
            .env("L10B_3_CHILD_POINT", point)
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if fs::read_to_string(root.join("停在这里")).as_deref().ok() == Some(point) {
            break;
        }
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "child exited before {point}"
        );
        assert!(Instant::now() < deadline, "child did not reach {point}");
        thread::sleep(Duration::from_millis(10));
    }
    child.0.kill().unwrap();
    assert!(!child.0.wait().unwrap().success());
    let fixture = Fixture::open(root, NOW + 200);
    let (project, task_id): (String, String) =
        required_record(&fixture.directories.0.ledger, "test-reservation.json").unwrap();
    let receipt = fixture.store.export_receipt(&task_id).unwrap();
    (fixture, project, receipt)
}

#[test]
fn real_kill_reopens_to_all_four_evidence_states_and_keeps_unknown() {
    for (phase, mutation, expected) in [
        ("before-rename", false, IntentState::Partial),
        ("before-rename", true, IntentState::Conflict),
        ("after-rename", false, IntentState::Published),
        ("after-rename", true, IntentState::Prepared),
        ("before-settle", false, IntentState::Published),
    ] {
        let root = temp();
        let (fixture, _, receipt) = kill_at(root.path(), phase);
        let intent = fixture
            .store
            .export_intent(&receipt.task_id)
            .unwrap()
            .unwrap();
        assert_eq!(intent.state, IntentState::Prepared);
        assert!(
            !fixture
                .directories
                .sweep_published_scratch(&receipt.task_id)
                .unwrap()
        );
        if mutation {
            if fixture.target().exists() {
                fs::rename(fixture.target(), fixture.parent().join("原真目录")).unwrap();
            }
            fs::create_dir(fixture.target()).unwrap();
            artifacts(&fixture.target());
        }
        if phase == "after-rename" && !mutation {
            let Publication::Export(publication) = &intent.publication else {
                panic!("expected export")
            };
            let held = fixture
                .directories
                .hold_export_publication_evidence(&intent.intent_id, publication)
                .unwrap();
            assert!(matches!(
                held.evidence(),
                ExportPublicationEvidence::Published(_)
            ));
            assert!(fs::rename(fixture.target(), fixture.parent().join("替换目录")).is_err());
            assert!(
                fs::rename(
                    fixture.target().join("clip.mp4"),
                    fixture.parent().join("替换文件")
                )
                .is_err()
            );
            drop(held);
        }
        let result = fixture.recover();
        assert_eq!(
            fixture
                .store
                .export_intent(&receipt.task_id)
                .unwrap()
                .unwrap()
                .state,
            expected
        );
        let settled = fixture.store.export_receipt(&receipt.task_id).unwrap();
        match expected {
            IntentState::Published => {
                assert_eq!(result.recovered.len(), 1);
                assert_contents(&fixture.target(), &settled);
                let registration = fixture
                    .store
                    .published_export_scratch(&receipt.task_id)
                    .unwrap()
                    .unwrap();
                assert!(
                    !fixture
                        .scratch_path(&receipt, &registration.scratch.key)
                        .exists()
                );
            }
            IntentState::Prepared => {
                assert_eq!(result.deferred[0].code, ErrorCode::InsufficientEvidence);
                assert!(settled.items.iter().all(|item| item.state == "verified"));
                assert_eq!(fixture.recover().deferred.len(), 1);
            }
            _ => {
                assert_eq!(result.recovered.len(), 1);
                assert!(settled.items.iter().all(|item| item.state == "failed"));
                assert!(
                    fixture
                        .store
                        .published_export_scratch(&receipt.task_id)
                        .unwrap()
                        .is_none()
                );
            }
        }
    }
}

#[test]
fn real_kill_before_flush_reuses_or_rebuilds_synthetic_checkpoint_prefix() {
    for tamper in [false, true] {
        let root = temp();
        let (fixture, project, receipt) = kill_at(root.path(), "before-flush");
        assert!(
            fixture
                .store
                .export_intent(&receipt.task_id)
                .unwrap()
                .is_none()
        );
        let scratch_parent = fixture
            .root
            .join("私有 根/export-scratch")
            .join(format!("export-{}", receipt.export_id));
        let path = fs::read_dir(&scratch_parent)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.is_dir())
            .unwrap();
        assert_eq!(
            fs::read(path.join("segment-000000.mp4")).unwrap(),
            SCRATCH_BYTES
        );
        if tamper {
            fs::write(path.join("segment-000000.mp4"), b"tampered").unwrap();
        }

        // Capture the prior owner during a read using its original lease, then advance the clock.
        let prior = fixture
            .store
            .expired_non_capture_leases(NOW + 200)
            .unwrap()
            .into_iter()
            .find(|lease| lease.identity.task_id == receipt.task_id)
            .unwrap()
            .identity;
        assert_eq!(fixture.recover().recovered.len(), 1);
        let owner = fixture.claim();
        let result = fixture
            .service
            .run_export_with_context(
                &owner,
                &project,
                &Synthetic {
                    fixture: &fixture,
                    owner: &owner,
                    receipt: &receipt,
                    prior: Some(&prior),
                    expected_prefix: Some(if tamper { b"tampered" } else { SCRATCH_BYTES }),
                },
                LEASE,
            )
            .unwrap();
        let ExportRunOutcome::Published(settled) = result else {
            panic!("expected published")
        };
        assert_contents(&fixture.target(), &settled);
        assert!(!path.exists());
    }
}

#[test]
fn real_kill_after_settling_leaves_owned_scratch_for_restart_sweep() {
    let root = temp();
    let (fixture, _, receipt) = kill_at(root.path(), "after-settle");
    let registered = fixture
        .store
        .published_export_scratch(&receipt.task_id)
        .unwrap()
        .unwrap();
    let scratch = fixture.scratch_path(&receipt, &registered.scratch.key);
    assert!(scratch.join("segment-000000.mp4").is_file());
    let guard = fixture
        .directories
        .acquire_export_scratch(&receipt.export_id)
        .unwrap();
    assert!(
        matches!(fixture.directories.sweep_published_scratch(&receipt.task_id),
        Err(error) if error.code == ErrorCode::StorageBusy)
    );
    drop(guard);
    let busy = media_process::FileGuard::open(&scratch.join("segment-000000.mp4")).unwrap();
    assert!(
        fixture
            .directories
            .sweep_published_scratch(&receipt.task_id)
            .is_err()
    );
    assert!(scratch.join("segment-000000.mp4").is_file());
    drop(busy);
    assert!(
        fixture
            .directories
            .sweep_published_scratch(&receipt.task_id)
            .unwrap()
    );
    assert!(
        !fixture
            .directories
            .sweep_published_scratch(&receipt.task_id)
            .unwrap()
    );
    assert!(!scratch.exists());
    assert_contents(&fixture.target(), &receipt);
}

#[test]
fn permit_verifies_every_binding_and_is_single_use() {
    let root = temp();
    let (fixture, _, receipt) = kill_at(root.path(), "after-rename");
    let intent = fixture
        .store
        .export_intent(&receipt.task_id)
        .unwrap()
        .unwrap();
    let (_, permit) = fixture
        .store
        .settle_export_intent_with_cleanup(
            &intent.identity,
            &intent.intent_id,
            &ExportIntentResolution::Published,
            true,
            NOW + 200,
        )
        .unwrap();
    let permit = permit.unwrap();
    let scratch = &permit.registration().scratch;
    let mut wrong = scratch.owner.clone();
    wrong.fence.push('x');
    assert!(
        permit
            .consume("wrong-export", &scratch.key, &scratch.owner)
            .is_err()
    );
    assert!(
        permit
            .consume(&receipt.export_id, "wrong-scratch", &scratch.owner)
            .is_err()
    );
    assert!(
        permit
            .consume(&receipt.export_id, &scratch.key, &wrong)
            .is_err()
    );
    assert!(
        permit
            .consume(&receipt.export_id, &scratch.key, &scratch.owner)
            .is_ok()
    );
    assert!(
        permit
            .consume(&receipt.export_id, &scratch.key, &scratch.owner)
            .is_err()
    );
}

#[test]
fn absent_and_conflict_never_issue_permits() {
    for resolution in [
        ExportIntentResolution::Absent(error(ErrorCode::InsufficientEvidence, "fixture absent")),
        ExportIntentResolution::Conflict(error(ErrorCode::PublicationConflict, "fixture conflict")),
    ] {
        let root = temp();
        let (fixture, _, receipt) = kill_at(root.path(), "before-rename");
        let intent = fixture
            .store
            .export_intent(&receipt.task_id)
            .unwrap()
            .unwrap();
        let (_, permit) = fixture
            .store
            .settle_export_intent_with_cleanup(
                &intent.identity,
                &intent.intent_id,
                &resolution,
                true,
                NOW + 200,
            )
            .unwrap();
        assert!(permit.is_none());
    }
}

#[test]
fn capacity_samples_distinguish_real_volumes_with_no_allocations() {
    let root = temp();
    let fixture = Fixture::open(root.path(), NOW);
    let same = fixture
        .directories
        .available_export_space(root.path(), &fixture.parent())
        .unwrap();
    assert!(same.shared_volume);
    let minimum = same.scratch_bytes.min(same.staging_bytes);
    assert!(matches!(
        same.require(ExportSpaceEstimate { scratch_bytes: minimum, staging_bytes: 1 }),
        Err(error) if error.code == ErrorCode::DiskFull
    ));
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"));
    let separate = fixture
        .directories
        .available_export_space(root.path(), workspace)
        .unwrap();
    assert!(!separate.shared_volume);
    for request in [
        ExportSpaceEstimate {
            scratch_bytes: separate.scratch_bytes + 1,
            staging_bytes: 0,
        },
        ExportSpaceEstimate {
            scratch_bytes: 0,
            staging_bytes: separate.staging_bytes + 1,
        },
    ] {
        assert!(
            matches!(separate.require(request), Err(error) if error.code == ErrorCode::DiskFull)
        );
    }
    assert!(fs::read_dir(fixture.parent()).unwrap().next().is_none());
    assert!(
        fs::read_dir(fixture.root.join("私有 根/export-scratch"))
            .unwrap()
            .next()
            .is_none()
    );
}

#[test]
fn wrong_export_and_strategy_checkpoint_are_rejected_before_rendering() {
    for wrong_export in [true, false] {
        let root = temp();
        let (fixture, project, receipt) = kill_at(root.path(), "before-flush");
        let old_scratch = fixture
            .root
            .join("私有 根/export-scratch")
            .join(format!("export-{}", receipt.export_id));
        let entries_before = fs::read_dir(&old_scratch).unwrap().count();
        fixture.recover();
        let owner = fixture.claim();
        fixture.store.checkpoint(&owner, &Checkpoint { version: 1, position: json!({
            "export_id": if wrong_export { "another-export" } else { &receipt.export_id },
            "plan_sha256": receipt.plan_sha256, "strategy": if wrong_export { 1 } else { 2 },
            "next_segment": 1,
        }) }, false, fixture.clock.now_ms()).unwrap();
        let error = fixture
            .service
            .run_export_with_context(
                &owner,
                &project,
                &Synthetic {
                    fixture: &fixture,
                    owner: &owner,
                    receipt: &receipt,
                    prior: None,
                    expected_prefix: None,
                },
                LEASE,
            )
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(entries_before, fs::read_dir(&old_scratch).unwrap().count());
        assert!(!fixture.target().exists());
        assert!(
            fixture
                .store
                .export_intent(&receipt.task_id)
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn stale_authorized_parent_and_junction_are_rejected() {
    use std::os::windows::process::CommandExt;
    let root = temp();
    let fixture = Fixture::open(root.path(), NOW);
    let (_, receipt) = fixture.reserve();
    let parent = fixture.parent();
    let original = root.path().join("导出 位置").join("原目标 父目录");
    fs::rename(&parent, &original).unwrap();
    fs::create_dir(&parent).unwrap();
    let publication = ExportPublication {
        destination_key: receipt.destination_key,
        staging_key: "ignored".into(),
        sha256: String::new(),
        file_bytes: 0,
        items: Vec::new(),
    };
    assert!(
        matches!(fixture.directories.final_fingerprint(&publication),
        Err(error) if error.code == ErrorCode::VerificationFailed)
    );
    fs::remove_dir(&parent).unwrap();
    let cmd = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join("System32")
        .join("cmd.exe");
    let status = Command::new(cmd)
        .current_dir(root.path())
        .raw_arg(format!(
            r#"/d /c mklink /J "{}" "{}""#,
            parent.display(),
            original.display()
        ))
        .output()
        .unwrap();
    assert!(status.status.success(), "{status:?}");
    assert!(
        matches!(fixture.directories.final_fingerprint(&publication),
        Err(error) if error.code == ErrorCode::VerificationFailed)
    );
    fs::remove_dir(&parent).unwrap();
    assert!(original.is_dir());
}

#[test]
fn session_scratch_proof_uses_exact_protocol_and_preserves_unknowns() {
    use liveclip_export::ManagedExportExecutor;
    use media_process::WriterSessionStatus;

    for case in ["reclaimed", "legacy", "active", "pending", "torn"] {
        let root = temp();
        let fixture = Fixture::open(root.path(), NOW);
        let (_, receipt) = fixture.reserve();
        let owner = fixture.claim();
        let identity = WriterIdentity {
            task_id: owner.task_id.clone(),
            owner_id: owner.owner_id.clone(),
            generation: owner.generation,
            fence: owner.fence.clone(),
        };
        let scope = (fixture.directories.0.writer_scope)(&receipt.export_id).unwrap();
        let resolve = Arc::clone(&fixture.directories.0.writer_scope);
        let directories =
            fixture
                .directories
                .clone()
                .with_writer_session_evidence(move |id, owner| {
                    ManagedExportExecutor::previous_status(&resolve(id)?, owner)
                });
        let scratch = directories.acquire_scratch(&receipt.export_id).unwrap();
        let allocation = scratch.allocate(&owner, None, None).unwrap();
        let ExportScratchAllocation::Fresh(allocation) = allocation else {
            panic!("fresh scratch expected")
        };
        let marker = allocation.directory.join("prefix");
        fs::write(&marker, b"retain this").unwrap();

        let mut active = None;
        match case {
            "reclaimed" => {
                let mut guard = scope.try_acquire().unwrap().unwrap();
                let receipt = guard
                    .begin_writer_session(identity.clone(), None)
                    .unwrap()
                    .finish()
                    .unwrap();
                assert!(matches!(
                    guard.previous_session_status(&receipt.identity),
                    WriterSessionStatus::Reclaimed(_)
                ));
            }
            "legacy" => fixture.writer_finished(&receipt, &owner, None),
            "active" => active = scope.try_acquire().unwrap(),
            "pending" | "torn" => {
                let mut guard = scope.try_acquire().unwrap().unwrap();
                drop(guard.begin_writer_session(identity.clone(), None).unwrap());
                drop(guard);
                if case == "torn" {
                    let journal = fixture
                        .root
                        .join("私有 根/writer")
                        .join(&receipt.export_id)
                        .join(".writer-ownership.json");
                    fs::write(journal, b"{\"interrupted\":").unwrap();
                }
            }
            _ => unreachable!(),
        }
        // The capability probe must succeed while both scratch and the native writer are locked.
        assert!(
            directories
                .supports_export_settled_reclaim(&receipt.export_id)
                .is_ok()
        );
        assert!(
            fixture
                .directories
                .supports_export_settled_reclaim(&receipt.export_id)
                .is_ok()
        );
        let status = scratch.previous_owner_status(&owner);
        match case {
            "reclaimed" => assert_eq!(status.unwrap(), PreviousOwnerStatus::Reclaimed),
            "active" => assert_eq!(status.unwrap(), PreviousOwnerStatus::Active),
            "torn" => assert_eq!(status.unwrap_err().code, ErrorCode::WriterUnverified),
            _ => assert_eq!(status.unwrap(), PreviousOwnerStatus::Unverified),
        }
        if case == "legacy" {
            drop(scratch);
            let compatibility = fixture
                .directories
                .acquire_scratch(&receipt.export_id)
                .unwrap();
            assert_eq!(
                compatibility.previous_owner_status(&owner).unwrap(),
                PreviousOwnerStatus::Reclaimed
            );
        }
        assert_eq!(fs::read(marker).unwrap(), b"retain this");
        drop(active);
    }
}

#[test]
fn published_reader_pins_verified_video_and_allows_scratch_sweep() {
    let root = temp();
    let (fixture, _, receipt) = kill_at(root.path(), "after-settle");
    let receipt = fixture.store.export_receipt(&receipt.task_id).unwrap();
    let video = receipt
        .items
        .iter()
        .find(|item| item.kind == "video")
        .unwrap();
    let directory: PublishedExportRead = fixture
        .directories
        .open_published(&receipt.export_id)
        .unwrap();
    assert_eq!(
        fs::canonicalize(directory.directory_path().unwrap()).unwrap(),
        fs::canonicalize(fixture.target()).unwrap()
    );
    let source = fixture.target().join("clip.mp4");
    let (file, length, mime) = directory.video(video.item_no).unwrap();
    assert_eq!((length, mime), (PAYLOADS[0].2.len() as u64, "video/mp4"));
    assert!(
        fixture
            .directories
            .sweep_published_scratch(&receipt.task_id)
            .unwrap()
    );
    let intent = fixture
        .store
        .export_intent(&receipt.task_id)
        .unwrap()
        .unwrap();
    let Publication::Export(publication) = intent.publication else {
        panic!("expected export intent");
    };
    let recovery = fixture
        .directories
        .hold_export_publication_evidence(&intent.intent_id, &publication)
        .unwrap();
    assert!(matches!(
        recovery.evidence(),
        ExportPublicationEvidence::Published(_)
    ));
    drop(recovery);
    assert!(File::open(&source).is_ok());
    drop(directory);
    assert!(fs::rename(&source, source.with_extension("moved")).is_err());
    let target = fixture.target();
    let parent_path = target.parent().unwrap();
    let sibling = parent_path.join("sibling staging");
    fs::create_dir(&sibling).unwrap();
    let identity = DirectoryGuard::open(&sibling).unwrap().identity();
    let renamed = parent_path.join("sibling published");
    fs::rename(sibling, &renamed).unwrap();
    assert_eq!(DirectoryGuard::open(&renamed).unwrap().identity(), identity);
    drop(file);
    fs::write(&source, b"tampered").unwrap();
    assert!(
        fixture
            .directories
            .open_published(&receipt.export_id)
            .is_err()
    );
    fs::rename(&source, source.with_extension("moved")).unwrap();
}

#[test]
fn published_reader_rejects_renamed_but_unsettled_export() {
    let root = temp();
    let (fixture, _, receipt) = kill_at(root.path(), "after-rename");
    assert!(matches!(
        fixture.directories.open_published(&receipt.export_id),
        Err(error) if error.code == ErrorCode::VerificationFailed
    ));
}

#[test]
fn published_reader_rejects_identical_foreign_directory() {
    let root = temp();
    let (fixture, _, receipt) = kill_at(root.path(), "after-settle");
    let target = fixture.target();
    fs::rename(&target, target.with_extension("original")).unwrap();
    fs::create_dir(&target).unwrap();
    for (name, _, bytes) in PAYLOADS {
        fs::write(target.join(name), bytes).unwrap();
    }
    assert!(matches!(
        fixture.directories.open_published(&receipt.export_id),
        Err(error) if error.code == ErrorCode::VerificationFailed
    ));
}
