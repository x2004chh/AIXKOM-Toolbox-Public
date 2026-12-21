#![cfg(windows)]

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use media_process::{
    ManagedWriter, WriterIdentity, WriterReclaimEvidence, WriterScope, WriterStatus,
};

const NONCE: [u8; 16] = [7; 16];
const ROLE: &str = "AIXKOM_L10B_2_TEST_ROLE";
const TREE_TEST: &str = "descendant_keeps_job_active_after_root_exits";
const CRASH_TEST: &str = "host_loss_without_clearance_preserves_read_access";
const RECEIPT_TEST: &str = "durable_clearance_survives_host_loss";
const JOURNAL: &str = ".writer-ownership.json";
const LOCK: &str = ".writer-ownership.lock";

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "回收 夹具 {} {nonce} {sequence}",
            std::process::id()
        ));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("已记账 旧片"), b"old").unwrap();
        Self(dir)
    }

    fn read_only(&self) {
        assert_eq!(fs::read(self.0.join("已记账 旧片")).unwrap(), b"old");
        assert!(!self.0.join("unexpected-writer").exists());
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // A terminated child may still hold handles while Windows finishes cleanup.
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut delay = Duration::from_millis(25);
        loop {
            match fs::remove_dir_all(&self.0) {
                Ok(()) => break,
                Err(error) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if !matches!(error.raw_os_error(), Some(32 | 5 | 145)) || remaining.is_zero() {
                        panic!(
                            "failed to remove fixture {} (OS error {:?}): {error}",
                            self.0.display(),
                            error.raw_os_error()
                        );
                    }
                    thread::sleep(delay.min(remaining));
                    delay = (delay * 2).min(Duration::from_millis(500));
                }
            }
        }
    }
}

fn identity(generation: u64) -> WriterIdentity {
    WriterIdentity {
        task_id: "capture-1".into(),
        owner_id: format!("host-instance-{generation}"),
        generation,
        fence: format!("fence-{generation}"),
    }
}

fn helper(path: &Path, test: &str, role: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", test, "--nocapture"]);
    command.env(ROLE, role).current_dir(path);
    command
}

fn role() -> Option<String> {
    std::env::var(ROLE).ok()
}

fn wait_for<T>(mut sample: impl FnMut() -> Option<T>) -> T {
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(result) = sample() {
            return result;
        }
        assert!(Instant::now() < until, "test process timed out");
        thread::sleep(Duration::from_millis(15));
    }
}

fn ready(path: &Path, name: &str) {
    wait_for(|| path.join(name).is_file().then_some(()));
}

fn receipt(writer: &mut ManagedWriter<'_>) -> WriterReclaimEvidence {
    wait_for(|| match writer.poll_reclaim().unwrap() {
        WriterStatus::Reclaimed(evidence) => Some(evidence),
        _ => None,
    })
}

#[test]
fn descendant_keeps_job_active_after_root_exits() {
    match role().as_deref() {
        Some("tree") => {
            let here = std::env::current_dir().unwrap();
            // Ten inherited writers force a retry beyond the initial Job PID buffer.
            for index in 0..10 {
                let mut child = helper(&here, TREE_TEST, "leaf")
                    .env("AIXKOM_L10B_2_TEST_LEAF", index.to_string())
                    .spawn()
                    .unwrap();
                ready(&here, &format!("leaf-{index}"));
                assert!(child.try_wait().unwrap().is_none());
            }
            return;
        }
        Some("leaf") => {
            let index = std::env::var("AIXKOM_L10B_2_TEST_LEAF").unwrap();
            println!("inherited stdout on leaf {index}");
            eprintln!("inherited stderr on leaf {index}");
            fs::write(format!("leaf-{index}"), std::process::id().to_string()).unwrap();
            ready(Path::new("."), "release-leaves");
            return;
        }
        None => {}
        _ => unreachable!(),
    }
    let dir = Fixture::new();
    let scope = WriterScope::initialize(&dir.0, NONCE).unwrap();
    let mut guard = scope.try_acquire().unwrap().unwrap();
    let mut writer = guard
        .spawn_writer(identity(1), None, &mut helper(&dir.0, TREE_TEST, "tree"))
        .unwrap();

    let observation = wait_for(|| match writer.poll_reclaim().unwrap() {
        WriterStatus::Active(observation)
            if observation.root_exited && observation.active_processes >= 10 =>
        {
            Some(observation)
        }
        WriterStatus::Reclaimed(_) => panic!("root exit was mistaken for Job exit"),
        _ => None,
    });
    for index in 0..10 {
        let pid: usize = fs::read_to_string(dir.0.join(format!("leaf-{index}")))
            .unwrap()
            .parse()
            .unwrap();
        assert!(observation.member_pids.contains(&pid), "{observation:?}");
    }
    assert!(!observation.pipes_eof);
    assert!(scope.try_acquire().unwrap().is_none());
    dir.read_only();

    writer.terminate_job();
    let proof = receipt(&mut writer);
    assert_eq!(proof.identity, identity(1));
    assert_eq!(proof.root_pid, writer.id());
    assert!(proof.observation.pipes_eof && proof.observation.root_exited);
    assert!(proof.observation.member_pids.is_empty());
    assert_eq!(proof.observation.active_processes, 0);
    let output = writer.output().unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("inherited stdout"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("inherited stderr"));
    dir.read_only();
}

#[test]
fn host_loss_without_clearance_preserves_read_access() {
    match role().as_deref() {
        Some("pending-owner") => {
            let here = std::env::current_dir().unwrap();
            let scope = WriterScope::open(&here, NONCE).unwrap();
            let mut guard = scope.try_acquire().unwrap().unwrap();
            let _writer = guard
                .spawn_writer(
                    identity(1),
                    None,
                    &mut helper(&here, CRASH_TEST, "pending-leaf"),
                )
                .unwrap();
            ready(&here, "leaf-ready");
            fs::write("owner-ready", b"live").unwrap();
            ready(&here, "release-pending");
            return;
        }
        Some("pending-leaf") => {
            fs::write("未记账 暂存片", b"staging").unwrap();
            fs::write("leaf-ready", b"active").unwrap();
            ready(Path::new("."), "release-pending");
            return;
        }
        None => {}
        _ => unreachable!(),
    }

    let dir = Fixture::new();
    let scope = WriterScope::initialize(&dir.0, NONCE).unwrap();
    let mut host = helper(&dir.0, CRASH_TEST, "pending-owner").spawn().unwrap();
    ready(&dir.0, "owner-ready");
    assert!(scope.try_acquire().unwrap().is_none());
    dir.read_only();
    host.kill().unwrap();
    assert!(!host.wait().unwrap().success());
    let mut guard = wait_for(|| scope.try_acquire().unwrap());
    assert_eq!(
        guard.previous_owner_status(&identity(1)),
        WriterStatus::Unverified
    );
    assert_eq!(fs::read(dir.0.join("未记账 暂存片")).unwrap(), b"staging");
    // Simulate an application receipt for the old file. It does not certify
    // writer lifetime, and the staged file must survive either app state.
    fs::write(dir.0.join("应用 回执"), b"old media committed").unwrap();
    assert_eq!(
        guard.previous_owner_status(&identity(1)),
        WriterStatus::Unverified
    );
    let mut second = helper(&dir.0, CRASH_TEST, "unexpected");
    assert!(
        guard
            .spawn_writer(identity(2), Some(&identity(1)), &mut second)
            .is_err()
    );
    assert!(guard.spawn_writer(identity(2), None, &mut second).is_err());
    dir.read_only();
}

#[test]
fn durable_clearance_survives_host_loss() {
    match role().as_deref() {
        Some("cleared-owner") => {
            let here = std::env::current_dir().unwrap();
            let scope = WriterScope::open(&here, NONCE).unwrap();
            let mut guard = scope.try_acquire().unwrap().unwrap();
            let mut writer = guard
                .spawn_writer(identity(1), None, &mut helper(&here, RECEIPT_TEST, "exit"))
                .unwrap();
            let proof = receipt(&mut writer);
            // Deliberately leave the simulated application receipt unwritten.
            fs::write("owner-ready", proof.root_pid.to_string()).unwrap();
            ready(&here, "release-cleared");
            return;
        }
        Some("exit") => return,
        None => {}
        _ => unreachable!(),
    }

    let dir = Fixture::new();
    let scope = WriterScope::initialize(&dir.0, NONCE).unwrap();
    let mut host = helper(&dir.0, RECEIPT_TEST, "cleared-owner")
        .spawn()
        .unwrap();
    let pid: u32 = wait_for(|| {
        fs::read_to_string(dir.0.join("owner-ready"))
            .ok()?
            .parse()
            .ok()
    });
    assert!(scope.try_acquire().unwrap().is_none());
    host.kill().unwrap();
    assert!(!host.wait().unwrap().success());
    let mut guard = wait_for(|| scope.try_acquire().unwrap());
    let WriterStatus::Reclaimed(proof) = guard.previous_owner_status(&identity(1)) else {
        panic!("durable receipt missing after host loss");
    };
    assert_eq!(proof.root_pid, pid);
    assert!(!dir.0.join("应用 回执").exists());
    fs::write(dir.0.join("应用 回执"), b"old media committed").unwrap();
    assert_eq!(
        guard.previous_owner_status(&identity(1)),
        WriterStatus::Reclaimed(proof)
    );
    // Simulated reuse of the same raw PID: only the original complete owner tuple matches.
    for different in [
        identity(2),
        WriterIdentity {
            owner_id: "reused pid".into(),
            ..identity(1)
        },
        WriterIdentity {
            fence: "reused pid".into(),
            ..identity(1)
        },
        WriterIdentity {
            task_id: "reused pid".into(),
            ..identity(1)
        },
    ] {
        assert_eq!(
            guard.previous_owner_status(&different),
            WriterStatus::Unverified
        );
    }

    let mut next = helper(&dir.0, RECEIPT_TEST, "exit");
    assert!(
        guard
            .spawn_writer(identity(2), Some(&identity(3)), &mut next)
            .is_err()
    );
    assert!(
        guard
            .spawn_writer(identity(1), Some(&identity(1)), &mut next)
            .is_err()
    );
    assert!(guard.spawn_writer(identity(2), None, &mut next).is_err());
    let mut writer = guard
        .spawn_writer(identity(2), Some(&identity(1)), &mut next)
        .unwrap();
    assert_eq!(receipt(&mut writer).identity, identity(2));
    dir.read_only();
}

#[test]
fn moved_evidence_wrong_nonce_and_missing_evidence_block_writes() {
    let original = Fixture::new();
    let other = Fixture::new();
    let scope = WriterScope::initialize(&original.0, NONCE).unwrap();
    let other_scope = WriterScope::initialize(&other.0, NONCE).unwrap();
    assert!(WriterScope::initialize(&original.0, NONCE).is_err());
    let foreign = WriterScope::open(&original.0, [6; 16]).unwrap();
    assert_eq!(
        foreign.try_acquire().err().unwrap().kind(),
        io::ErrorKind::InvalidData
    );
    fs::copy(original.0.join(JOURNAL), other.0.join(JOURNAL)).unwrap();
    assert_eq!(
        other_scope.try_acquire().err().unwrap().kind(),
        io::ErrorKind::InvalidData
    );
    fs::remove_file(original.0.join(JOURNAL)).unwrap();
    assert_eq!(
        scope.try_acquire().err().unwrap().kind(),
        io::ErrorKind::NotFound
    );
    fs::write(original.0.join(JOURNAL), b"{\"torn\"").unwrap();
    assert_eq!(
        scope.try_acquire().err().unwrap().kind(),
        io::ErrorKind::InvalidData
    );
    fs::remove_file(original.0.join(LOCK)).unwrap();
    assert!(scope.try_acquire().is_err());
    original.read_only();
    other.read_only();
}

#[test]
fn missing_executable_keeps_the_durable_launch_pending() {
    let dir = Fixture::new();
    let scope = WriterScope::initialize(&dir.0, NONCE).unwrap();
    let mut guard = scope.try_acquire().unwrap().unwrap();
    let mut missing = Command::new(dir.0.join("not-a-program.exe"));
    assert!(guard.spawn_writer(identity(1), None, &mut missing).is_err());
    assert!(scope.try_acquire().unwrap().is_none());
    drop(guard);

    let mut reopened = scope.try_acquire().unwrap().unwrap();
    assert_eq!(
        reopened.previous_owner_status(&identity(1)),
        WriterStatus::Unverified
    );
    let mut second = helper(&dir.0, CRASH_TEST, "unexpected");
    assert!(
        reopened
            .spawn_writer(identity(2), None, &mut second)
            .is_err()
    );
    dir.read_only();
}
