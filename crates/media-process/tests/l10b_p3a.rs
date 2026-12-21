#![cfg(windows)]

use media_process::{HeldRecordingFile, WriterIdentity, WriterScope, WriterSessionStatus};
use std::{
    env,
    ffi::OsStr,
    fs, io,
    path::Path,
    process::{Child, Command},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const NONCE: [u8; 16] = [73; 16];
const ROLE: &str = "AIXKOM_P3A_WRITER_ROLE";

struct Fixture(std::path::PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "录制 回收 {} {} {sequence}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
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
        task_id: "recording".into(),
        owner_id: format!("host-{generation}"),
        generation,
        fence: format!("fence-{generation}"),
    }
}

fn helper(directory: &Path, test: &str, role: &str) -> Command {
    let mut command = Command::new(env::current_exe().unwrap());
    command
        .args(["--exact", test, "--nocapture"])
        .env(ROLE, role)
        .current_dir(directory);
    command
}

fn until(condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !condition() {
        assert!(Instant::now() < deadline, "fixture did not reach boundary");
        thread::sleep(Duration::from_millis(10));
    }
}

struct TestChild(Child);

impl Drop for TestChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn same_session_drains_multiple_commands_and_a_descendant() {
    const TEST: &str = "same_session_drains_multiple_commands_and_a_descendant";
    match env::var(ROLE).ok().as_deref() {
        Some("root") => {
            #[allow(
                clippy::zombie_processes,
                reason = "the Job must supervise a leaf after its parent exits"
            )]
            let child = helper(Path::new("."), TEST, "leaf").spawn().unwrap();
            assert!(child.id() > 0);
            return;
        }
        Some("leaf") => {
            println!("leaf-stdout");
            eprintln!("leaf-stderr");
            fs::write("leaf-ready", "").unwrap();
            until(|| Path::new("release").is_file());
            return;
        }
        Some("second") => {
            println!("second-stdout");
            eprintln!("second-stderr");
            return;
        }
        None => {}
        _ => unreachable!(),
    }

    let root = Fixture::new();
    let scope = WriterScope::initialize(&root.0, NONCE).unwrap();
    let mut guard = scope.try_acquire().unwrap().unwrap();
    let mut session = guard.begin_writer_session(identity(1), None).unwrap();
    let mut polls = 0;
    let first = session
        .run_checked(
            &mut helper(&root.0, TEST, "root"),
            Duration::from_secs(10),
            || {
                if root.0.join("leaf-ready").exists() {
                    polls += 1;
                    assert!(scope.try_acquire().unwrap().is_none());
                    if polls == 6 {
                        fs::write(root.0.join("release"), "").unwrap();
                    }
                }
                Ok(())
            },
        )
        .unwrap();
    assert!(polls >= 6);
    assert!(String::from_utf8_lossy(&first.stdout).contains("leaf-stdout"));
    assert!(String::from_utf8_lossy(&first.stderr).contains("leaf-stderr"));
    let second = session
        .run_checked(
            &mut helper(&root.0, TEST, "second"),
            Duration::from_secs(5),
            || Ok(()),
        )
        .unwrap();
    assert!(String::from_utf8_lossy(&second.stdout).contains("second-stdout"));
    assert!(String::from_utf8_lossy(&second.stderr).contains("second-stderr"));
    let receipt = session.finish().unwrap();
    assert_eq!(receipt.commands_started, 2);
    assert_eq!(receipt.commands_exited_with_eof, 2);
    assert!(receipt.job_empty);
    drop(guard);
    let reopened = scope.try_acquire().unwrap().unwrap();
    assert_eq!(
        reopened.previous_session_status(&identity(1)),
        WriterSessionStatus::Reclaimed(receipt)
    );
    assert_eq!(
        reopened.previous_session_status(&identity(2)),
        WriterSessionStatus::Unverified
    );
}

#[test]
fn killed_host_with_pending_session_cannot_be_reclaimed() {
    const TEST: &str = "killed_host_with_pending_session_cannot_be_reclaimed";
    match env::var(ROLE).ok().as_deref() {
        Some("host") => {
            let scope = WriterScope::open(Path::new(&env::current_dir().unwrap()), NONCE).unwrap();
            let mut guard = scope.try_acquire().unwrap().unwrap();
            let mut session = guard.begin_writer_session(identity(1), None).unwrap();
            let _ = session.run_checked(
                &mut helper(Path::new("."), TEST, "worker"),
                Duration::from_secs(20),
                || Ok(()),
            );
            return;
        }
        Some("worker") => {
            fs::write("worker-ready", "").unwrap();
            until(|| Path::new("release").is_file());
            return;
        }
        None => {}
        _ => unreachable!(),
    }

    let root = Fixture::new();
    let scope = WriterScope::initialize(&root.0, NONCE).unwrap();
    let mut host = TestChild(helper(&root.0, TEST, "host").spawn().unwrap());
    until(|| root.0.join("worker-ready").is_file());
    assert!(scope.try_acquire().unwrap().is_none());
    host.0.kill().unwrap();
    assert!(!host.0.wait().unwrap().success());
    let mut guard = scope.try_acquire().unwrap().unwrap();
    assert_eq!(
        guard.previous_session_status(&identity(1)),
        WriterSessionStatus::Unverified
    );
    assert!(
        guard
            .begin_writer_session(identity(2), Some(&identity(1)))
            .is_err()
    );
}

#[test]
fn held_recording_file_flushes_without_reopen_and_pins_both_names() {
    let root = Fixture::new();
    let staging = root.0.join("暂存 封片.ts");
    let final_name = OsStr::new("发布 封片.ts");
    let destination = root.0.join(final_name);
    fs::write(&staging, b"pending").unwrap();
    let mut held = HeldRecordingFile::open(&root.0, staging.file_name().unwrap()).unwrap();
    assert!(fs::rename(&staging, root.0.join("renamed")).is_err());
    assert!(fs::write(&staging, b"replacement").is_err());
    assert!(fs::OpenOptions::new().write(true).open(&staging).is_err());
    assert!(held.flush_and_link(final_name).unwrap());
    assert!(fs::rename(&destination, root.0.join("renamed")).is_err());
    assert_eq!(fs::read(&destination).unwrap(), b"pending");
    assert!(held.flush_and_link(final_name).unwrap());
    drop(held);
    fs::write(root.0.join("foreign.ts"), b"pending").unwrap();
    let mut held = HeldRecordingFile::open(&root.0, staging.file_name().unwrap()).unwrap();
    assert!(!held.flush_and_link(OsStr::new("foreign.ts")).unwrap());
}

#[test]
fn timed_out_session_reclaims_only_after_forced_drain() {
    const TEST: &str = "timed_out_session_reclaims_only_after_forced_drain";
    if env::var(ROLE).ok().as_deref() == Some("slow") {
        until(|| Path::new("never-created").is_file());
        return;
    }
    let root = Fixture::new();
    let scope = WriterScope::initialize(&root.0, NONCE).unwrap();
    let mut guard = scope.try_acquire().unwrap().unwrap();
    let mut session = guard.begin_writer_session(identity(1), None).unwrap();
    let mut command = helper(&root.0, TEST, "slow");
    let failure = session
        .run_checked(&mut command, Duration::from_millis(150), || Ok(()))
        .unwrap_err();
    assert_eq!(failure.kind(), io::ErrorKind::TimedOut);
    assert!(
        session
            .run_checked(&mut command, Duration::from_secs(1), || Ok(()))
            .is_err()
    );
    assert_eq!(session.finish().unwrap().commands_exited_with_eof, 1);
}
