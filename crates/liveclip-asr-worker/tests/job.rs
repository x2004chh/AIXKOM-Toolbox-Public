use media_process::Managed;
use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

#[test]
fn worker_is_reaped_on_job_timeout() {
    let Some(root) = env::var_os("AIX_WHISPER_JOB_FIXTURE") else {
        eprintln!("Job probe skipped. Set AIX_WHISPER_JOB_FIXTURE to the local fixture directory.");
        return;
    };
    let root = PathBuf::from(root);
    let model = root.join("转写模型.bin");
    let pcm = root.join("静音.pcm");
    let output = root.join(format!("stop-{}.json", std::process::id()));
    assert!(model.is_file() && pcm.is_file());

    let mut command = Command::new(env!("CARGO_BIN_EXE_liveclip-asr-worker"));
    command.arg(&model).arg(&pcm).arg(&output).args(["zh", "4"]);
    let worker = Managed::spawn(&mut command).expect("worker enters Job");
    let pid = worker.id();
    let result = worker.finish(Duration::from_millis(30));
    assert_eq!(
        result.expect_err("Job timed out").kind(),
        ErrorKind::TimedOut
    );
    assert!(!output.exists(), "terminated worker published JSON");

    let system_root = PathBuf::from(env::var_os("SystemRoot").expect("SystemRoot available"));
    let tasklist = Command::new(system_root.join("System32/tasklist.exe"))
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .stderr(Stdio::piped())
        .output()
        .expect("tasklist runs");
    assert!(tasklist.status.success());
    assert!(
        !String::from_utf8_lossy(&tasklist.stdout).contains(&format!("\"{pid}\"")),
        "worker PID {pid} still exists"
    );
    assert!(fs::metadata(&model).expect("model retained").is_file());
    eprintln!("Job timeout reaped worker PID {pid}. No output JSON was written.");
}
