#![forbid(unsafe_code)]
use live_recorder::*;
use media_process::*;
use std::{
    io::{self, Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
struct C(u64);
impl Clock for C {
    fn now_ms(&self) -> u64 {
        self.0
    }
}
struct D(u64);
impl Disk for D {
    fn available(&self, _: &std::path::Path) -> io::Result<u64> {
        Ok(self.0)
    }
}
struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
// ---- 媒体工具定位（L11c-2b3）：只从环境变量取，不回落到任何默认目录 ----

/// 红线根：工具路径等于或位于其下一律拒绝。红线根字符串只出现在这份清单里。
const FORBIDDEN_ROOTS: [&str; 4] = [
    r"E:\LiveClipStudio",
    r"E:\直播素材",
    r"E:\直播回放下载",
    r"C:\Users\SampleUser\AppData\Local\AIXKOM电商工具箱",
];

/// 纯字符串规范化（不访问文件系统）：去掉 `\\?\`、`\\.\`、`\??\` 前缀，`/` 改 `\`，解析 `.`
/// 与 `..`，去掉分量尾部的点与空格，合并重复分隔符，转大写。只接受 `X:\…`；含 `~` 的分量
/// 可能是 8.3 短名，无法按字符串判断，拒绝。
fn lexical_key(text: &str) -> Result<String, &'static str> {
    let mut text = text.trim().replace('/', "\\");
    for prefix in [r"\\?\", r"\\.\", r"\??\"] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest.to_owned();
            break;
        }
    }
    let drive = match text.as_bytes() {
        [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic() => letter.to_ascii_uppercase(),
        _ => return Err("必须是带盘符的绝对路径（X:\\…）"),
    };
    let mut parts = Vec::new();
    for part in text[3..].split('\\') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ if part.contains('~') => return Err("含 `~`（可能是 8.3 短名），无法按字符串判断"),
            _ => {
                let part = part.trim_end_matches(['.', ' ']);
                if !part.is_empty() {
                    parts.push(part);
                }
            }
        }
    }
    Ok(format!("{}:\\{}", char::from(drive), parts.join("\\")).to_uppercase())
}

/// 路径落在红线根下（或无法按字符串判断）就 panic。先于对该路径的任何文件系统访问调用。
fn refuse_forbidden(path: &Path) {
    let text = path.to_string_lossy();
    let key = lexical_key(&text).unwrap_or_else(|why| panic!("媒体工具路径 {text} 不可用：{why}"));
    let protected = r"\APPDATA\LOCAL\AIXKOM电商工具箱";
    if key.ends_with(protected) || key.contains(&format!("{protected}\\")) {
        panic!("拒绝读取本地工具箱数据目录");
    }
    for root in FORBIDDEN_ROOTS {
        let root_key = lexical_key(root).expect("红线根是带盘符的绝对路径");
        if key == root_key || key.starts_with(&format!("{root_key}\\")) {
            panic!("媒体工具路径 {text} 落在红线目录 {root} 下，拒绝（L11c-2b3）");
        }
    }
}

/// 从环境变量取工具路径；未设置时 panic，不回落。返回前做红线拒绝（纯字符串）。
fn env_path(key: &str, what: &str) -> PathBuf {
    let path = PathBuf::from(std::env::var_os(key).unwrap_or_else(|| {
        panic!(
            "未设置 {key}：请通过 tools/dev/check-guarded.ps1 -MediaToolsDirectory <获批工具目录> 运行，\
             或手工把 {key} 设为{what}的绝对路径（L11c-2b3：不再回落到任何默认目录）"
        )
    }));
    refuse_forbidden(&path);
    path
}

/// 规范化（解析链接）后再做一次红线拒绝，返回规范化路径。
fn canonical(key: &str, path: &Path) -> PathBuf {
    let canonical = path
        .canonicalize()
        .unwrap_or_else(|error| panic!("{key}={} 无法解析：{error}", path.display()));
    refuse_forbidden(&canonical);
    canonical
}

/// ffmpeg 的指纹在 `Fixture::new` 按 pin 核对；ffprobe 由 check-guarded 预检核对。
fn tool(key: &str, what: &str) -> PathBuf {
    let path = env_path(key, what);
    canonical(key, &path);
    path
}

fn tools() -> Tools {
    Tools {
        ffmpeg: tool("R11_FFMPEG", "获批 ffmpeg.exe"),
        ffprobe: tool("R11_FFPROBE", "获批 ffprobe.exe"),
    }
}
struct Server {
    url: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}
impl Server {
    fn new(root: PathBuf, mode: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        Self::with_listener(root, mode, listener)
    }
    fn with_listener(root: PathBuf, mode: &'static str, listener: TcpListener) -> Self {
        let url = format!("http://{}/index.m3u8", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let handle = thread::spawn(move || {
            let mut clients = Vec::new();
            while !done.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut s, _)) => {
                        let root = root.clone();
                        let closing = done.clone();
                        clients.push(thread::spawn(move || {
                        loop {
                        s.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
                        s.set_write_timeout(Some(Duration::from_secs(1))).unwrap();
                        // Consume the complete request before closing: unread request bytes
                        // make Windows reset the connection and truncate a valid HLS response.
                        let mut request = Vec::new();
                        let mut b = [0; 1024];
                        while !request.windows(4).any(|w| w == b"\r\n\r\n") && request.len() < 16384
                        {
                            if closing.load(Ordering::Relaxed) {return;}
                            let n = match s.read(&mut b) {
                                Ok(n)=>n,
                                Err(e) if matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::TimedOut)=>continue,
                                Err(_)=>return,
                            };
                            if n == 0 {
                                break;
                            }
                            request.extend_from_slice(&b[..n]);
                        }
                        if request.is_empty() { return; }
                        let req = String::from_utf8_lossy(&request);
                        let name = req
                            .split_whitespace()
                            .nth(1)
                            .unwrap_or("/")
                            .trim_start_matches('/');
                        if name.contains("..") || name.contains(':') {
                            return;
                        }
                        if mode == "disconnect" {
                            return;
                        }
                        if mode == "slow" {
                            thread::sleep(Duration::from_millis(1300));
                            return;
                        }

                        let (status, data) = match mode {
                            "429" => ("429 Too Many Requests", vec![]),
                            "404" => ("404 Not Found", vec![]),
                            _ => ("200 OK", std::fs::read(root.join(name)).unwrap_or_default()),
                        };
                        let h = format!(
                            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: keep-alive\r\nRetry-After: 2\r\n\r\n",
                            data.len()
                        );
                        if s.write_all(h.as_bytes()).is_err() || s.write_all(&data).is_err() { return; }
                        }
                        }));
                    }
                    Err(_) => thread::sleep(Duration::from_millis(5)),
                }
            }
            for client in clients {
                client.join().unwrap();
            }
        });
        Self {
            url,
            stop,
            handle: Some(handle),
        }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.handle.take().unwrap().join().unwrap();
    }
}
static MEDIA_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
struct Fixture {
    root: Temp,
    t: Tools,
    _lock: std::sync::MutexGuard<'static, ()>,
}
impl Fixture {
    fn new() -> Self {
        let lock = MEDIA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let t = tools();
        let mut hash = Command::new("powershell.exe");
        hash.env("R11_VERIFY_FFMPEG", &t.ffmpeg).args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "(Get-FileHash -LiteralPath $env:R11_VERIFY_FFMPEG -Algorithm SHA256).Hash",
        ]);
        let out = Managed::spawn(&mut hash)
            .unwrap()
            .finish(Duration::from_secs(10))
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "3256173F3F8BFFD7DF12227C68ADF68025EDB1832273A9530688A7BB1ED8EDEC"
        );

        assert!(out.status.success());
        assert!(t.ffprobe.is_file(), "ffprobe unavailable");
        let root = Temp(std::env::temp_dir().join(format!("aixkom-r11-{}", std::process::id())));
        std::fs::create_dir(&root.0).unwrap();
        Self {
            root,
            t,
            _lock: lock,
        }
    }
    fn recorder(&self) -> Recorder<FileStore> {
        let dir = self.root.0.join("recording");
        std::fs::create_dir(&dir).unwrap();
        let journal = dir.join("journal");
        std::fs::create_dir(&journal).unwrap();
        Recorder::recover(self.t.clone(), dir, FileStore(journal), &C(0)).unwrap()
    }
    fn source(&self) -> PathBuf {
        let root = &self.root;
        let t = &self.t;
        let source = root.0.join("source");
        std::fs::create_dir(&source).unwrap();
        let mut c = Command::new(&t.ffmpeg);
        c.args([
            "-v",
            "error",
            "-n",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=96x64:rate=10",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=16000",
            "-t",
            "3",
            "-c:v",
            "libx264",
            "-threads",
            "1",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "10",
            "-c:a",
            "aac",
            "-f",
            "hls",
            "-hls_time",
            "1",
            "-hls_playlist_type",
            "vod",
            "-hls_list_size",
            "0",
        ])
        .arg(source.join("index.m3u8"));
        let out = Managed::spawn(&mut c)
            .unwrap()
            .finish(Duration::from_secs(20))
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        source
    }
    fn recorded(&self) -> Recorder<FileStore> {
        let source = self.source();
        let playlist = std::fs::read_to_string(source.join("index.m3u8")).unwrap();
        let server = Server::new(source, "ok");
        let mut r = self.recorder();
        r.capture(&server.url, &C(0), &D(u64::MAX), Duration::from_secs(10))
            .unwrap();
        assert_eq!(r.manifest.state, State::Complete, "playlist {playlist}");
        assert!(
            r.manifest.media.len() >= 2,
            "{:?}; playlist {playlist}",
            r.manifest
        );
        r
    }
}
fn failure(mode: &'static str, reason: &str) {
    let f = Fixture::new();
    let server = Server::new(f.root.0.clone(), mode);
    let mut r = f.recorder();
    r.capture(&server.url, &C(0), &D(u64::MAX), Duration::from_secs(5))
        .unwrap();
    assert!(matches!(r.manifest.state, State::Backoff { .. }));
    assert_eq!(r.manifest.gaps.len(), 1);
    assert_eq!(r.manifest.gaps[0].reason, reason);
    assert!(r.manifest.media.is_empty());
}
#[test]
fn http_429() {
    failure("429", "rate_limited");
}
#[test]
fn http_404() {
    failure("404", "not_found");
}
#[test]
fn disconnect() {
    failure("disconnect", "disconnected");
}
#[test]
fn disconnect_on_port_containing_429() {
    let f = Fixture::new();
    // Bounded attempts, keeping the successful listener to avoid a bind race.
    let mut errors = Vec::new();
    let listener = (42900..42920).find_map(|port| match TcpListener::bind(("127.0.0.1", port)) {
        Ok(listener) => Some(listener),
        Err(e) => {
            errors.push(format!("{port}: {e}"));
            None
        }
    });
    let Some(listener) = listener else {
        eprintln!("SKIP disconnect_on_port_containing_429: all 20 ports unavailable: {errors:?}");
        return;
    };
    let server = Server::with_listener(f.root.0.clone(), "disconnect", listener);
    assert!(server.url.contains(":429"));
    let mut r = f.recorder();
    r.capture(&server.url, &C(0), &D(u64::MAX), Duration::from_secs(5))
        .unwrap();
    assert!(matches!(r.manifest.state, State::Backoff { .. }));
    assert_eq!(r.manifest.gaps.len(), 1);
    assert_eq!(r.manifest.gaps[0].reason, "disconnected");
    assert!(r.manifest.media.is_empty());
}
#[test]
fn slow_response() {
    failure("slow", "disconnected");
}
#[test]
fn hls_playable_segments() {
    let f = Fixture::new();
    let r = f.recorded();
    for m in &r.manifest.media {
        assert!(m.has_video && m.duration_ms > 0);
        assert_eq!(f.t.validate(&m.path).unwrap(), *m);
    }
}
#[test]
fn disk_low_before_capture() {
    let f = Fixture::new();
    let mut r = f.recorder();
    r.capture(
        "http://127.0.0.1:1/index.m3u8",
        &C(0),
        &D(0),
        Duration::from_secs(1),
    )
    .unwrap();
    assert_eq!(r.manifest.state, State::DiskFull);
    assert!(!r.root.join("attempt-00000000").exists());
    assert_eq!(r.store.load().unwrap().state, State::DiskFull);
}
#[test]
fn disk_low_during_capture() {
    struct Filling(std::cell::Cell<u32>);
    impl Disk for Filling {
        fn available(&self, _: &std::path::Path) -> io::Result<u64> {
            let n = self.0.get();
            self.0.set(n + 1);
            Ok(if n == 0 { u64::MAX } else { 0 })
        }
    }
    let f = Fixture::new();
    let server = Server::new(f.root.0.clone(), "slow");
    let mut r = f.recorder();
    r.capture(
        &server.url,
        &C(0),
        &Filling(std::cell::Cell::new(0)),
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(r.manifest.state, State::DiskFull);
    assert!(r.root.join("attempt-00000000").is_dir());
    assert_eq!(r.store.load().unwrap().state, State::DiskFull);
}
#[test]
fn task_cancel() {
    let f = Fixture::new();
    let server = Server::new(f.root.0.clone(), "slow");
    let mut r = f.recorder();
    r.capture_cancellable(
        &server.url,
        &C(0),
        &D(u64::MAX),
        Duration::from_secs(5),
        &AtomicBool::new(true),
    )
    .unwrap();
    assert_eq!(r.manifest.state, State::Stopped);
    assert_eq!(r.store.load().unwrap().state, State::Stopped);
}
#[test]
fn graceful_encoder_stop() {
    let f = Fixture::new();
    // Stop a real running encoder, then recover its final transport-stream output.
    let outpath = f.root.0.join("stopped.ts");
    let mut c = Command::new(&f.t.ffmpeg);
    c.args([
        "-v",
        "error",
        "-re",
        "-f",
        "lavfi",
        "-i",
        "testsrc=size=96x64:rate=10",
        "-c:v",
        "libx264",
        "-threads",
        "1",
        "-f",
        "mpegts",
    ])
    .arg(&outpath);
    let p = Managed::spawn(&mut c).unwrap();
    thread::sleep(Duration::from_secs(2));
    assert!(p.stop(Duration::from_secs(3)).unwrap().status.success());
    assert!(f.t.validate(&outpath).unwrap().has_video);
}
#[test]
fn kill_rust_owner_job_reaps_ffmpeg() {
    let f = Fixture::new();
    // Force-kill the Rust owner, not its Job; Windows must reap the encoder.
    use std::os::windows::process::CommandExt;
    let pidfile = f.root.0.join("child.pid");
    let mut owner = Command::new(env!("CARGO_BIN_EXE_r11-crash-owner"))
        .env("R11_CHILD_PID", &pidfile)
        .env("R11_FFMPEG", &f.t.ffmpeg)
        .creation_flags(0x08000000 | 0x00004000)
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    while !pidfile.exists() {
        assert!(start.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(20));
    }
    let pid = std::fs::read_to_string(&pidfile).unwrap();
    owner.kill().unwrap();
    owner.wait().unwrap();
    thread::sleep(Duration::from_millis(200));
    let mut c = Command::new("powershell.exe");
    c.args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(format!(
            "if (Get-Process -Id {} -ErrorAction SilentlyContinue) {{ exit 1 }}",
            pid.trim()
        ));
    assert!(
        Managed::spawn(&mut c)
            .unwrap()
            .finish(Duration::from_secs(10))
            .unwrap()
            .status
            .success()
    );
}
#[test]
fn interrupted_manifest_recovery() {
    let f = Fixture::new();
    let mut r = f.recorder();
    r.manifest.state = State::Recording;
    r.store.save(&r.manifest).unwrap();
    let r = Recorder::recover(f.t.clone(), r.root.clone(), r.store, &C(3000)).unwrap();
    assert_eq!(r.manifest.state, State::Interrupted);
    assert_eq!(r.manifest.gaps[0].reason, "process_interrupted");
    assert_eq!(r.manifest.gaps[0].at_ms, 3000);
}
#[test]
fn torn_pending_manifest() {
    let f = Fixture::new();
    let mut r = f.recorder();
    r.manifest.state = State::Stopped;
    r.store.save(&r.manifest).unwrap();
    std::fs::write(r.store.0.join("99999999999999999999.pending"), b"torn").unwrap();
    assert_eq!(r.store.load().unwrap().state, State::Stopped);
}
#[test]
fn invalid_segment_preserved() {
    let f = Fixture::new();
    let mut r = f.recorder();
    let dir = r.root.join("attempt-00000000");
    std::fs::create_dir(&dir).unwrap();
    let p = dir.join("broken.ts");
    std::fs::write(&p, b"broken").unwrap();
    r.reconcile().unwrap();
    assert_eq!(r.manifest.partial, vec![p.clone()]);
    assert_eq!(std::fs::read(p).unwrap(), b"broken");
    assert!(r.manifest.media.is_empty());
}
#[test]
fn completed_files_retained() {
    let f = Fixture::new();
    let r = f.recorded();
    let before: Vec<_> = r
        .manifest
        .media
        .iter()
        .map(|m| (m.path.clone(), std::fs::read(&m.path).unwrap()))
        .collect();
    let r = Recorder::recover(f.t.clone(), r.root.clone(), r.store, &C(3000)).unwrap();
    assert_eq!(r.manifest.media.len(), before.len());
    for (p, bytes) in before {
        assert_eq!(std::fs::read(p).unwrap(), bytes);
    }
}
#[test]
fn fake_clock_backoff() {
    let f = Fixture::new();
    let mut r = f.recorder();
    r.failure(&C(100), "disconnect", 0).unwrap();
    assert_eq!(r.manifest.state, State::Backoff { until_ms: 2100 });
    assert_eq!(
        r.capture(
            "http://127.0.0.1:1/index.m3u8",
            &C(2099),
            &D(u64::MAX),
            Duration::from_secs(1)
        )
        .unwrap_err()
        .kind(),
        io::ErrorKind::WouldBlock
    );
    for _ in 0..10 {
        r.failure(&C(100), "disconnect", 0).unwrap();
    }
    assert_eq!(r.manifest.state, State::Backoff { until_ms: 60100 });
}
#[test]
fn single_broadcast_claim() {
    let mut q = live_monitor::MemoryQueue::default();
    assert!(live_monitor::observe(&mut q, "room", Some("live")).unwrap());
    assert!(!live_monitor::observe(&mut q, "room", Some("live")).unwrap());
    assert_eq!(q.jobs.len(), 1);
}
#[test]
fn serialized_restart_dedup() {
    let mut q = live_monitor::MemoryQueue::default();
    assert!(live_monitor::observe(&mut q, "room", Some("live")).unwrap());
    let mut q =
        serde_json::from_slice::<live_monitor::MemoryQueue>(&serde_json::to_vec(&q).unwrap())
            .unwrap();
    assert!(!live_monitor::observe(&mut q, "room", Some("live")).unwrap());
    assert_eq!(q.jobs.len(), 1);
}
#[test]
fn manual_stop_no_resume() {
    assert!(!live_monitor::should_resume(
        1, "url", 1, "url", true, "stopped", false
    ));
    assert!(!live_monitor::should_resume(
        1, "url", 1, "changed", true, "paused", false
    ));
    assert!(live_monitor::should_resume(
        1, "url", 1, "url", true, "paused", false
    ));
}
