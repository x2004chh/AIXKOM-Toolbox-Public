use std::{
    fs, thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use super::*;

#[test]
fn launch_faults_leave_no_retry_grant_or_untracked_active_writer() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let base = std::env::temp_dir().join(format!("注入 启动故障 {} {stamp}", std::process::id()));
    fs::create_dir(&base).unwrap();
    let command_path =
        PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/cmd.exe");

    for phase in 0..4 {
        let path = base.join(phase.to_string());
        fs::create_dir(&path).unwrap();
        fs::write(path.join("已记账 旧片"), b"old").unwrap();
        let scope = WriterScope::initialize(&path, [11; 16]).unwrap();
        let mut guard = scope.try_acquire().unwrap().unwrap();
        let id = |generation| WriterIdentity {
            task_id: "recording".into(),
            generation,
            owner_id: "fixture-host".into(),
            fence: format!("fence-{generation}"),
        };
        let mut command = Command::new(&command_path);
        command
            .args(["/D", "/C", "echo started>started.txt"])
            .current_dir(&path);
        let result = guard.spawn_with(id(1), None, &mut command, |stage| {
            let current = match stage {
                SpawnStage::BeforeSpawn => 0,
                SpawnStage::BeforeAssign(_) => 1,
                SpawnStage::BeforeResume(_) => 2,
                SpawnStage::AfterResume => 3,
            };
            if phase != current {
                return Ok(());
            }
            assert!(scope.try_acquire().unwrap().is_none());
            // On the last fault the real child has already run. At every earlier
            // boundary it must have performed no user-mode writes.
            if phase == 3 {
                let until = Instant::now() + Duration::from_secs(10);
                while !path.join("started.txt").exists() {
                    assert!(
                        Instant::now() < until,
                        "resumed child never reached fixture write"
                    );
                    thread::sleep(Duration::from_millis(10));
                }
            }
            Err(io::Error::other("injected launch failure"))
        });
        assert_eq!(result.err().unwrap().to_string(), "injected launch failure");
        assert_eq!(path.join("started.txt").exists(), phase == 3);
        drop(guard);

        let mut reopened = scope.try_acquire().unwrap().unwrap();
        assert_eq!(
            reopened.previous_owner_status(&id(1)),
            WriterStatus::Unverified
        );
        let persisted = fs::read(path.join(JOURNAL_FILE)).unwrap();
        let record: Record = serde_json::from_slice(&persisted).unwrap();
        assert!(
            matches!(record.state, State::Pending { writer, assigned_root_pid }
            if writer == id(1) && assigned_root_pid.is_some() == (phase >= 2))
        );
        let mut retry = Command::new(&command_path);
        retry
            .args(["/D", "/C", "echo duplicate>duplicate.txt"])
            .current_dir(&path);
        assert!(
            reopened
                .spawn_writer(id(2), Some(&id(1)), &mut retry)
                .is_err()
        );
        assert!(!path.join("duplicate.txt").exists());
        assert_eq!(fs::read(path.join("已记账 旧片")).unwrap(), b"old");
    }

    fs::remove_dir_all(&base).unwrap();
}
