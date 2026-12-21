#![forbid(unsafe_code)]
use media_process::Managed;
use std::{process::Command, thread, time::Duration};
fn main() {
    let pid = std::env::var_os("R11_CHILD_PID").expect("fixture PID path required");
    let t = media_process::Tools {
        ffmpeg: std::env::var_os("R11_FFMPEG")
            .expect("fixture ffmpeg required")
            .into(),
        ffprobe: "unused".into(),
    };
    let mut c = Command::new(t.ffmpeg);
    c.args([
        "-v",
        "error",
        "-re",
        "-f",
        "lavfi",
        "-i",
        "testsrc=size=96x64:rate=10",
        "-f",
        "null",
        "-",
    ]);
    let p = Managed::spawn(&mut c).unwrap();
    std::fs::write(pid, p.id().to_string()).unwrap();
    thread::sleep(Duration::from_secs(30));
    drop(p);
}
