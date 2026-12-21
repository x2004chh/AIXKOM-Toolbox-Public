use media_process::{Managed, Tools};
use std::{
    fs,
    io::{self, BufRead},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const ROLE: &str = "AIXKOM_L8_JOB_FIXTURE_ROLE";
const ROOT: &str = "AIXKOM_L8_JOB_FIXTURE_ROOT";
const DEADLINE: Duration = Duration::from_secs(35);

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

/// 与 `offline.rs` 同一变量。本 crate 无 sha2，指纹由 check-guarded 预检核对。
fn tool(key: &str, what: &str) -> PathBuf {
    let path = env_path(key, what);
    canonical(key, &path);
    path
}

fn fixture_command(root: &Path, role: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "job_fixture_child", "--nocapture"])
        .env(ROLE, role)
        .env(ROOT, root);
    command
}

#[test]
fn job_fixture_child() {
    let Ok(role) = std::env::var(ROLE) else {
        return;
    };
    let root = std::path::PathBuf::from(std::env::var_os(ROOT).unwrap());
    match role.as_str() {
        "leaf" => thread::sleep(Duration::from_secs(90)),
        "owner" => {
            let _managed = Managed::spawn(&mut fixture_command(&root, "root")).unwrap();
            thread::sleep(Duration::from_secs(90));
        }
        "root" | "exit-root" => {
            // The leaf inherits both pipe writers and remains in the recording Job.
            let mut leaf = fixture_command(&root, "leaf")
                .stdin(Stdio::null())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit())
                .spawn()
                .unwrap();
            fs::write(
                root.join("tree"),
                format!("{} {}", std::process::id(), leaf.id()),
            )
            .unwrap();
            if role == "root" {
                let mut signal = String::new();
                io::stdin().lock().read_line(&mut signal).unwrap();
                fs::write(root.join("signal"), signal).unwrap();
                thread::sleep(Duration::from_secs(90));
            } else {
                wait_for(Duration::from_secs(15), || {
                    root.join("signal").is_file().then_some(())
                });
            }
            // This process deliberately exits or is killed while the leaf remains alive.
            assert!(leaf.try_wait().unwrap().is_none());
        }
        _ => panic!("unexpected fixture role"),
    }
}

fn wait_for<T>(timeout: Duration, mut get: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(result) = get() {
            return result;
        }
        assert!(Instant::now() < deadline, "recording fixture timed out");
        thread::sleep(Duration::from_millis(20));
    }
}

fn startup_ticks(pid: u32) -> Option<u64> {
    let command = format!(
        "$p=Get-Process -Id {pid} -ErrorAction SilentlyContinue; if ($p) {{ if (!$p.StartTime) {{ exit 2 }}; $p.StartTime.ToUniversalTime().Ticks }}; exit 0"
    );
    let result = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &command])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "process identity query failed: {result:?}"
    );
    String::from_utf8(result.stdout)
        .unwrap()
        .trim()
        .parse()
        .ok()
}

fn running_tree(root: &Path) -> [(u32, u64); 2] {
    let pids = wait_for(Duration::from_secs(10), || {
        let content = fs::read_to_string(root.join("tree")).ok()?;
        let mut pids = content.split_ascii_whitespace();
        Some([
            pids.next()?.parse::<u32>().ok()?,
            pids.next()?.parse::<u32>().ok()?,
        ])
    });
    pids.map(|pid| (pid, startup_ticks(pid).expect("fixture process started")))
}

fn assert_reclaimed(tree: [(u32, u64); 2]) {
    for (pid, start) in tree {
        wait_for(Duration::from_secs(8), || {
            (startup_ticks(pid) != Some(start)).then_some(())
        });
    }
}

fn at(steps: &[(&str, Duration)], stage: &str) -> Duration {
    steps.iter().find(|(name, _)| *name == stage).unwrap().1
}

#[test]
fn ffmpeg_stops_on_q_and_keeps_playable_media() {
    let root = TestRoot::new("q");
    let output_path = root.0.join("normal.ts");
    let tools = Tools {
        ffmpeg: tool("R11_FFMPEG", "获批 ffmpeg.exe"),
        ffprobe: tool("R11_FFPROBE", "获批 ffprobe.exe"),
    };
    let mut encoder = Command::new(&tools.ffmpeg);
    encoder
        .args([
            "-v",
            "error",
            "-re",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=96x64:rate=10",
            "-an",
            "-c:v",
            "mpeg2video",
            "-g",
            "10",
            "-flush_packets",
            "1",
            "-f",
            "mpegts",
        ])
        .arg(&output_path);
    let child = Managed::spawn(&mut encoder).unwrap();
    let pid = child.id();
    let start_ticks = startup_ticks(pid).unwrap();
    wait_for(Duration::from_secs(8), || {
        fs::metadata(&output_path)
            .ok()
            .filter(|stat| stat.len() > 4096)
    });
    let start = Instant::now();
    let mut steps = Vec::new();
    let report = child
        .finish_recording(
            Duration::ZERO,
            || Err(io::ErrorKind::Interrupted.into()),
            || false,
            |stage| steps.push((stage.as_str(), start.elapsed())),
        )
        .unwrap();
    let finished = start.elapsed();
    assert!(!report.is_unverified());
    assert!(report.pipes_eof());
    assert!(report.output().unwrap().status.success());
    assert_eq!(steps.len(), 1);
    assert!(finished < Duration::from_secs(10));
    assert_ne!(startup_ticks(pid), Some(start_ticks));
    let media = tools.validate(&output_path).unwrap();
    assert!(media.has_video);
    assert_eq!(
        report.into_result().unwrap_err().kind(),
        io::ErrorKind::Interrupted
    );
    println!(
        "ffmpeg q={:?} direct_exit_and_eof={finished:?} duration_ms={}",
        at(&steps, "graceful_requested"),
        media.duration_ms
    );
}

struct TestRoot(std::path::PathBuf);
impl TestRoot {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!("aixkom-l8-{tag}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for TestRoot {
    fn drop(&mut self) {
        for name in ["tree", "signal", "normal.ts"] {
            let _ = fs::remove_file(self.0.join(name));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

#[test]
fn unresponsive_tree_is_terminated_after_both_grace_periods() {
    let root = TestRoot::new("grace");
    let child = Managed::spawn(&mut fixture_command(&root.0, "root")).unwrap();
    let tree = running_tree(&root.0);
    assert_eq!(child.id(), tree[0].0);
    let start = Instant::now();
    let mut steps = Vec::new();
    let report = child
        .finish_recording(
            DEADLINE,
            || Err(io::ErrorKind::Interrupted.into()),
            || false,
            |stage| steps.push((stage.as_str(), start.elapsed())),
        )
        .unwrap();
    assert_eq!(fs::read(root.0.join("signal")).unwrap(), b"q\n");
    let names: Vec<_> = steps.iter().map(|(name, _)| *name).collect();
    assert_eq!(
        names,
        [
            "graceful_requested",
            "grace_period_expired",
            "job_termination_requested",
            "unverified"
        ]
    );
    assert!(at(&steps, "grace_period_expired") >= Duration::from_secs(10));
    assert!(at(&steps, "job_termination_requested") >= Duration::from_secs(15));
    assert!(at(&steps, "unverified") >= Duration::from_secs(20));
    assert!(report.is_unverified());
    assert!(report.pipes_eof());
    assert!(!report.output().unwrap().status.success());
    assert_reclaimed(tree);
    println!("unresponsive stages={steps:?} direct_exit=true pipes_eof=true tree_absent=true");
}

#[test]
fn explicit_force_reaps_leaf_without_waiting_for_q() {
    let root = TestRoot::new("force");
    let child = Managed::spawn(&mut fixture_command(&root.0, "root")).unwrap();
    let tree = running_tree(&root.0);
    let start = Instant::now();
    let mut steps = Vec::new();
    let report = child
        .finish_recording(
            DEADLINE,
            || panic!("force must take precedence over the normal stop check"),
            || true,
            |stage| steps.push((stage.as_str(), start.elapsed())),
        )
        .unwrap();
    assert_eq!(steps.len(), 2);
    assert!(at(&steps, "job_termination_requested") < Duration::from_secs(1));
    assert!(at(&steps, "unverified") >= Duration::from_secs(5));
    assert!(!root.0.join("signal").exists());
    assert!(report.is_unverified() && report.pipes_eof() && report.output().is_some());
    assert_reclaimed(tree);
    println!("explicit-force stages={steps:?} direct_exit=true pipes_eof=true tree_absent=true");
}

#[test]
fn root_exit_releases_inherited_pipes() {
    let root = TestRoot::new("root-exit");
    let child = Managed::spawn(&mut fixture_command(&root.0, "exit-root")).unwrap();
    let tree = running_tree(&root.0);
    fs::write(root.0.join("signal"), b"exit").unwrap();
    let start = Instant::now();
    let report = child
        .finish_recording(DEADLINE, || Ok(()), || false, |_| {})
        .unwrap();
    assert!(report.pipes_eof() && report.output().unwrap().status.success());
    assert_reclaimed(tree);
    println!(
        "root exit and descendant pipe EOF after {:?}",
        start.elapsed()
    );
}

struct Owner(Child);
impl Drop for Owner {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn killing_owner_closes_job_and_reaps_the_tree() {
    let root = TestRoot::new("owner-kill");
    let mut owner = Owner(
        fixture_command(&root.0, "owner")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let tree = running_tree(&root.0);
    let start = Instant::now();
    owner.0.kill().unwrap();
    assert!(!owner.0.wait().unwrap().success());
    assert_reclaimed(tree);
    println!("owner killed and tree absent after {:?}", start.elapsed());
}
