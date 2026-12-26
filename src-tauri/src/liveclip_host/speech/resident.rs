//! CUDA session shared across jobs. The worker never opens user audio or writes files.
use super::process::JSON_LIMIT;
use liveclip_service::TaskResult;
use std::{
    io::{Read, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Mutex, Once, mpsc},
    thread,
    time::{Duration, Instant},
};
static SESSION: Mutex<Option<Session>> = Mutex::new(None);
static REAPER: Once = Once::new();
struct Session {
    child: Child,
    exe: PathBuf,
    model: PathBuf,
    last: Instant,
}
impl Drop for Session {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}
pub(crate) fn release() {
    if let Ok(mut s) = SESSION.try_lock() {
        s.take();
    }
}
fn spawn(exe: &Path, model: &Path) -> Option<Session> {
    let child = Command::new(exe)
        .env_clear()
        .env("SystemRoot", std::env::var_os("SystemRoot")?)
        .env("CUDA_CACHE_DISABLE", "1")
        .current_dir(exe.parent()?)
        .creation_flags(0x08000000)
        .arg("--resident")
        .arg(model)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    Some(Session {
        child,
        exe: exe.into(),
        model: model.into(),
        last: Instant::now(),
    })
}
pub(super) fn infer(
    exe: &Path,
    model: &Path,
    pcm: &[u8],
    threads: u8,
    limit: Duration,
    mut check: impl FnMut() -> TaskResult<()>,
) -> TaskResult<Option<Vec<u8>>> {
    REAPER.call_once(|| {
        thread::spawn(|| {
            loop {
                thread::sleep(Duration::from_secs(5));
                if let Ok(mut v) = SESSION.try_lock()
                    && v.as_ref()
                        .is_some_and(|s| s.last.elapsed() >= Duration::from_secs(60))
                {
                    v.take();
                }
            }
        });
    });
    let mut slot = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    let session = slot
        .take()
        .filter(|s| s.model == model && s.exe == exe)
        .or_else(|| spawn(exe, model));
    let Some(mut s) = session else {
        return Ok(None);
    };
    let Some(mut writer) = s.child.stdin.take() else {
        return Ok(None);
    };
    let Some(mut reader) = s.child.stdout.take() else {
        return Ok(None);
    };
    let start = Instant::now();
    let (tx, rx) = mpsc::channel();
    let data = pcm.to_vec();
    let job = thread::spawn(move || {
        let row = (|| -> std::io::Result<Vec<u8>> {
            writer.write_all(&(data.len() as u32).to_le_bytes())?;
            writer.write_all(&[threads])?;
            writer.write_all(&data)?;
            writer.flush()?;
            let mut header = [0; 4];
            reader.read_exact(&mut header)?;
            let n = u32::from_le_bytes(header);
            if n == 0 || u64::from(n) > JSON_LIMIT {
                return Err(std::io::Error::other("invalid worker frame"));
            }
            let mut row = vec![0; n as usize];
            reader.read_exact(&mut row)?;
            Ok(row)
        })();
        let _ = tx.send((row, writer, reader));
    });
    let mut result = Ok(None);
    loop {
        if let Err(e) = check() {
            result = Err(e);
            break;
        }
        if start.elapsed() >= limit {
            break;
        }
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok((Ok(row), input, output)) => {
                s.child.stdin = Some(input);
                s.child.stdout = Some(output);
                s.last = Instant::now();
                *slot = Some(s);
                let _ = job.join();
                return Ok(Some(row));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            _ => break,
        }
    }
    drop(s);
    let _ = job.join();
    result
}
