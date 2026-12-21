#![forbid(unsafe_code)]
use media_process::{Managed, Media, Tools};
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum State {
    Waiting,
    Recording,
    Backoff { until_ms: u64 },
    DiskFull,
    Interrupted,
    Stopped,
    Complete,
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Gap {
    pub at_ms: u64,
    pub reason: String,
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub state: State,
    pub failures: u32,
    pub gaps: Vec<Gap>,
    pub media: Vec<Media>,
    pub partial: Vec<PathBuf>,
}
impl Default for Manifest {
    fn default() -> Self {
        Self {
            version: 1,
            state: State::Waiting,
            failures: 0,
            gaps: vec![],
            media: vec![],
            partial: vec![],
        }
    }
}
pub trait Clock {
    fn now_ms(&self) -> u64;
}
pub trait Disk {
    fn available(&self, path: &Path) -> io::Result<u64>;
}
/// Save is durable and atomic. Caller must hold one writer lease per recording root.
pub trait ManifestStore {
    fn load(&self) -> io::Result<Manifest>;
    fn save(&mut self, m: &Manifest) -> io::Result<()>;
}
/// Immutable generations survive a torn latest write without replacing earlier state.
pub struct FileStore(pub PathBuf);
impl ManifestStore for FileStore {
    fn load(&self) -> io::Result<Manifest> {
        let mut names: Vec<_> = std::fs::read_dir(&self.0)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|s| s == "json"))
            .collect();
        names.sort();
        if let Some(p) = names.last() {
            let m: Manifest = serde_json::from_slice(&std::fs::read(p)?)?;
            if m.version != 1 {
                return Err(io::Error::other("unsupported manifest version"));
            }
            Ok(m)
        } else {
            Ok(Manifest::default())
        }
    }
    fn save(&mut self, m: &Manifest) -> io::Result<()> {
        std::fs::create_dir_all(&self.0)?;
        let next = std::fs::read_dir(&self.0)?
            .filter_map(Result::ok)
            .filter_map(|e| e.path().file_stem()?.to_str()?.parse::<u64>().ok())
            .max()
            .unwrap_or(0)
            + 1;
        let tmp = self.0.join(format!("{next:020}.pending"));
        let mut f = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp)?;
        f.write_all(&serde_json::to_vec(m)?)?;
        f.sync_all()?;
        std::fs::rename(tmp, self.0.join(format!("{next:020}.json")))
    }
}
pub struct Recorder<S> {
    pub tools: Tools,
    pub root: PathBuf,
    pub store: S,
    pub manifest: Manifest,
}
/// Recognize only the status reports observed with FFmpeg 9.0.2 at loglevel error.
/// Input-file diagnostics contain arbitrary URLs and must never supply a status.
fn classify_ffmpeg_failure(stderr: &str) -> &'static str {
    for line in stderr.lines() {
        let line = line.trim_end_matches('\r');
        let report = line
            .strip_prefix("Error opening input files: ")
            .or_else(|| {
                let rest = line.strip_prefix("[in#")?;
                let (index, rest) = rest.split_once(" @ ")?;
                if index.is_empty() || !index.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let (address, report) = rest.split_once("] Error opening input: ")?;
                if address.is_empty() || !address.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return None;
                }
                Some(report)
            });
        match report {
            Some("Server returned 429 Too Many Requests") => return "rate_limited",
            Some("Server returned 404 Not Found") => return "not_found",
            _ => {}
        }
    }
    "disconnected"
}
impl<S: ManifestStore> Recorder<S> {
    pub fn recover(tools: Tools, root: PathBuf, store: S, clock: &impl Clock) -> io::Result<Self> {
        let manifest = store.load()?;
        let mut r = Self {
            tools,
            root,
            store,
            manifest,
        };
        if r.manifest.state == State::Recording {
            r.manifest.state = State::Interrupted;
            r.manifest.gaps.push(Gap {
                at_ms: clock.now_ms(),
                reason: "process_interrupted".into(),
            });
        }
        r.reconcile()?;
        Ok(r)
    }
    pub fn reconcile(&mut self) -> io::Result<()> {
        self.manifest.partial.clear();
        for dir in std::fs::read_dir(&self.root)? {
            let dir = dir?;
            if !dir.file_type()?.is_dir()
                || !dir.file_name().to_string_lossy().starts_with("attempt-")
            {
                continue;
            }
            for file in std::fs::read_dir(dir.path())? {
                let p = file?.path();
                if p.extension().is_none_or(|s| s != "ts") {
                    continue;
                }
                if self.manifest.media.iter().any(|m| m.path == p) {
                    continue;
                }
                match self.tools.validate(&p) {
                    Ok(m) => self.manifest.media.push(m),
                    Err(_) => self.manifest.partial.push(p),
                }
            }
        }
        self.manifest.media.sort_by(|a, b| a.path.cmp(&b.path));
        self.store.save(&self.manifest)
    }
    pub fn failure(
        &mut self,
        clock: &impl Clock,
        reason: &str,
        retry_after_ms: u64,
    ) -> io::Result<()> {
        let delay = (2000u64.saturating_mul(1u64 << self.manifest.failures.min(5)))
            .min(60000)
            .max(retry_after_ms.min(300000));
        self.manifest.failures = self.manifest.failures.saturating_add(1);
        self.manifest.gaps.push(Gap {
            at_ms: clock.now_ms(),
            reason: reason.into(),
        });
        self.manifest.state = State::Backoff {
            until_ms: clock.now_ms().saturating_add(delay),
        };
        self.store.save(&self.manifest)
    }
    pub fn capture(
        &mut self,
        url: &str,
        clock: &impl Clock,
        disk: &impl Disk,
        timeout: Duration,
    ) -> io::Result<()> {
        self.capture_cancellable(
            url,
            clock,
            disk,
            timeout,
            &std::sync::atomic::AtomicBool::new(false),
        )
    }
    pub fn capture_cancellable(
        &mut self,
        url: &str,
        clock: &impl Clock,
        disk: &impl Disk,
        timeout: Duration,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> io::Result<()> {
        if !url.starts_with("http://127.0.0.1:") {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "offline loopback source required",
            ));
        }
        if matches!(
            self.manifest.state,
            State::Stopped | State::Complete | State::Recording
        ) {
            return Err(io::Error::other("task not runnable"));
        }
        if matches!(self.manifest.state,State::Backoff{until_ms} if clock.now_ms()<until_ms) {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "backoff"));
        }
        if disk.available(&self.root)? < 1024 * 1024 {
            self.manifest.state = State::DiskFull;
            self.manifest.gaps.push(Gap {
                at_ms: clock.now_ms(),
                reason: "disk_full".into(),
            });
            self.store.save(&self.manifest)?;
            return Ok(());
        }
        let mut index = 0;
        let dir = loop {
            let p = self.root.join(format!("attempt-{index:08}"));
            match std::fs::create_dir(&p) {
                Ok(()) => break p,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => index += 1,
                Err(e) => return Err(e),
            }
        };
        self.manifest.state = State::Recording;
        self.store.save(&self.manifest)?;
        let mut c = Command::new(&self.tools.ffmpeg);
        c.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-n",
            "-rw_timeout",
            "1000000",
            "-protocol_whitelist",
            "file,http,tcp,crypto",
            "-i",
            url,
            "-map",
            "0",
            "-c",
            "copy",
            "-f",
            "segment",
            "-segment_time",
            "1",
            "-reset_timestamps",
            "1",
            "-segment_list_type",
            "csv",
            "-segment_list",
        ])
        .arg(dir.join("segments.csv"))
        .arg(dir.join("%05d.ts"));
        let previous = self.manifest.media.len();
        let recording = Managed::spawn(&mut c).and_then(|process| {
            process.finish_recording(
                timeout,
                || {
                    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
                    }
                    if disk.available(&self.root)? < 1024 * 1024 {
                        return Err(io::Error::new(io::ErrorKind::StorageFull, "disk full"));
                    }
                    Ok(())
                },
                || false,
                |_| {},
            )
        });
        let result = match recording {
            Ok(report) if report.is_unverified() => {
                // Persist an explicit stop without scanning a tree whose cleanup is unverified.
                // Otherwise keep Recording so this instance cannot begin another attempt.
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    self.manifest.state = State::Stopped;
                    self.store.save(&self.manifest)?;
                }
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "recording process tree unverified",
                ));
            }
            Ok(report) => report.into_result(),
            Err(error) => Err(error),
        };
        self.reconcile()?;
        match result {
            Ok(o) if o.status.success() && self.manifest.media.len() > previous => {
                self.manifest.state = State::Complete;
                self.manifest.failures = 0;
                self.store.save(&self.manifest)
            }
            Ok(o) => {
                let err = String::from_utf8_lossy(&o.stderr);
                self.failure(clock, classify_ffmpeg_failure(&err), 0)
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                self.manifest.state = State::Stopped;
                self.store.save(&self.manifest)
            }
            Err(e) if e.kind() == io::ErrorKind::StorageFull => {
                self.manifest.state = State::DiskFull;
                self.manifest.gaps.push(Gap {
                    at_ms: clock.now_ms(),
                    reason: "disk_full".into(),
                });
                self.store.save(&self.manifest)
            }
            Err(_) => self.failure(clock, "timeout_or_spawn_failure", 0),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn captured_http_status_reports() {
        for (stderr, reason) in [
            (
                include_str!("../tests/fixtures/http_429.stderr"),
                "rate_limited",
            ),
            (
                include_str!("../tests/fixtures/http_404.stderr"),
                "not_found",
            ),
        ] {
            assert_eq!(classify_ffmpeg_failure(stderr), reason);
            // Each observed report form must also work independently.
            for line in stderr
                .lines()
                .filter(|line| line.contains("Server returned"))
            {
                assert_eq!(classify_ffmpeg_failure(line), reason);
            }
        }
    }
    #[test]
    fn url_numbers_are_not_http_statuses() {
        for stderr in [
            include_str!("../tests/fixtures/disconnect_429.stderr"),
            include_str!("../tests/fixtures/disconnect_404.stderr"),
        ] {
            assert_eq!(classify_ffmpeg_failure(stderr), "disconnected");
        }
        for url in [
            "http://127.0.0.1:54290/index.m3u8",
            "http://127.0.0.1:40404/index.m3u8",
            "http://127.0.0.1:12345/429/404/index.m3u8",
            "http://127.0.0.1:12345/index.m3u8?token=429404",
            "http://127.0.0.1:12345/stream/987654294041234567890.m3u8",
            "http://127.0.0.1:12345/Server returned 429 Too Many Requests",
        ] {
            for error in [
                "Connection refused",
                "Connection reset by peer",
                "Connection timed out",
                "End of file",
            ] {
                let stderr = format!(
                    "[tcp @ 429404] Connection to {url} failed: {error}\n[in#0 @ 404429] Error opening input: {error}\nError opening input file {url}.\nError opening input files: {error}\n"
                );
                assert_eq!(classify_ffmpeg_failure(&stderr), "disconnected", "{stderr}");
            }
        }
    }
    #[test]
    fn real_status_takes_precedence_over_url_numbers() {
        for (report, reason) in [
            ("Server returned 404 Not Found", "not_found"),
            ("Server returned 429 Too Many Requests", "rate_limited"),
        ] {
            let stderr = format!(
                "Error opening input file http://127.0.0.1:42940/404429?ts=429404.\nError opening input files: {report}\n"
            );
            assert_eq!(classify_ffmpeg_failure(&stderr), reason);
        }
        for line in [
            "Error opening input files: Server returned 429 Too Many Requests extra",
            "[http @ 123] URL: Server returned 404 Not Found",
            "timestamp=429404 Server returned 429 Too Many Requests",
        ] {
            assert_eq!(classify_ffmpeg_failure(line), "disconnected");
        }
    }
    struct C(u64);
    impl Clock for C {
        fn now_ms(&self) -> u64 {
            self.0
        }
    }
    #[derive(Default)]
    struct S(Manifest);
    impl ManifestStore for S {
        fn load(&self) -> io::Result<Manifest> {
            Ok(self.0.clone())
        }
        fn save(&mut self, m: &Manifest) -> io::Result<()> {
            self.0 = m.clone();
            Ok(())
        }
    }
    #[test]
    fn backoff_fake_clock() {
        let mut r = Recorder {
            tools: Tools {
                ffmpeg: "x".into(),
                ffprobe: "x".into(),
            },
            root: "x".into(),
            store: S::default(),
            manifest: Manifest::default(),
        };
        r.failure(&C(100), "429", 5000).unwrap();
        assert_eq!(r.manifest.state, State::Backoff { until_ms: 5100 });
        for _ in 0..10 {
            r.failure(&C(100), "disconnect", 0).unwrap()
        }
        assert_eq!(r.manifest.state, State::Backoff { until_ms: 60100 });
        assert_eq!(r.manifest.gaps.len(), 11);
    }
}
