//! Local recording service. Call from a blocking worker, never from a UI or async thread.
use reqwest::blocking::Client;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const RECORDER_HASH: &str = "436f2654622755dafb1c1ef82f8975d719a7341281e9789b0b82e981b164302c";
const FFMPEG_HASH: &str = "3256173f3f8bffd7df12227c68adf68025edb1832273a9530688a7bb1ed8edec";
const FFPROBE_HASH: &str = "f0d36ecbbdd3bcfac3efa078c96c7271c2e68b3810595552ac3b7f17e9a65c52";
const LOCAL: &str = "127.0.0.1";
const STOPPING: &str = "录制服务正在关闭";
const BAD_RESPONSE: &str = "录制服务返回了无法识别的数据";
const PORT_ERROR: &str = "分配录制服务本机端口失败";
const MAX_RESPONSE: u64 = 32 * 1024 * 1024;

fn regular_metadata(path: &Path) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    if meta.is_symlink() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(meta)
}

fn file_digest(path: &Path) -> io::Result<[u8; 32]> {
    if !regular_metadata(path)?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut hash = Sha256::new();
    io::copy(&mut fs::File::open(path)?, &mut hash)?;
    Ok(hash.finalize().into())
}

fn files(dir: &Path, prefix: &str, entries: &mut Vec<(String, PathBuf)>) -> io::Result<()> {
    if !regular_metadata(dir)?.is_dir() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    for item in fs::read_dir(dir)? {
        let item = item?;
        let name = item
            .file_name()
            .into_string()
            .map_err(|_| io::ErrorKind::InvalidData)?;
        let path = item.path();
        if regular_metadata(&path)?.is_dir() {
            files(&path, &format!("{prefix}{name}/"), entries)?;
        } else {
            entries.push((format!("{prefix}{name}"), path));
        }
    }
    Ok(())
}

// Include all bundled Python modules and native libraries in the integrity check.
pub(crate) fn recorder_digest(dir: &Path) -> io::Result<String> {
    let mut entries = Vec::new();
    files(dir, "", &mut entries)?;
    entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut hash = Sha256::new();
    for (name, path) in entries {
        hash.update(name.as_bytes());
        hash.update([0]);
        hash.update(file_digest(&path)?);
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn binaries() -> Result<(PathBuf, PathBuf, PathBuf), String> {
    let exe = std::env::current_exe().map_err(|_| "无法定位工具箱程序")?;
    let runtime = exe.parent().ok_or("无法定位录制组件")?.join("runtime");
    let packaged = runtime.join("douyin/Aix.Recorder");
    let (recorder, tools, expected) = (packaged, runtime.join("liveclip/bin"), RECORDER_HASH);
    if recorder_digest(&recorder).map_err(|_| "未找到完整的抖音录制组件，请检查安装目录")?
        != expected
    {
        return Err("抖音录制组件版本不符或文件已变更，请检查安装目录".into());
    }
    let ffmpeg = tools.join("ffmpeg.exe");
    let ffprobe = tools.join("ffprobe.exe");
    for (path, expected) in [(&ffmpeg, FFMPEG_HASH), (&ffprobe, FFPROBE_HASH)] {
        let digest = file_digest(path).map_err(|_| "未找到录制所需的 FFmpeg 或 FFprobe")?;
        let actual: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        if actual != expected {
            return Err("录制所需的 FFmpeg 或 FFprobe 版本不符".into());
        }
    }
    Ok((recorder.join("Aix.Recorder.exe"), ffmpeg, ffprobe))
}

#[derive(Clone)]
struct Endpoint {
    client: Client,
    base: String,
    token: String,
}

impl Endpoint {
    fn request(
        &self,
        route: &str,
        body: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, String> {
        let url = format!("{}{route}", self.base);
        let request = if let Some(data) = body {
            self.client
                .post(url)
                .header("Content-Type", "application/json")
                .body(serde_json::to_vec(&data).map_err(|_| "录制请求参数无效")?)
        } else {
            self.client.get(url)
        };
        let response = request
            .bearer_auth(&self.token)
            .timeout(timeout)
            .send()
            .map_err(|err| {
                if err.is_timeout() {
                    "录制服务响应超时，请稍后刷新房间状态"
                } else {
                    "暂时无法连接本机录制服务，请稍后重试"
                }
            })?;
        if !response.status().is_success() {
            return Err(match response.status().as_u16() {
                401 | 403 => "本机录制服务会话失效，请重新启动工具箱",
                404 => "录制服务未找到该房间或操作",
                _ => "录制服务暂时无法处理该操作，请刷新状态",
            }
            .into());
        }
        let mut bytes = Vec::new();
        response
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| BAD_RESPONSE)?;
        if bytes.len() as u64 > MAX_RESPONSE {
            return Err(BAD_RESPONSE.into());
        }
        let mut result: Value = serde_json::from_slice(&bytes).map_err(|_| BAD_RESPONSE)?;
        if result
            .get("code")
            .and_then(Value::as_i64)
            .ok_or(BAD_RESPONSE)?
            != 0
        {
            // Provider messages can include signed stream URLs or session details.
            return Err(match route {
                "/record/add" => "添加失败，请检查房间链接或确认该主播是否已存在",
                r if r.starts_with("/studio/login/") => {
                    "无法完成抖音登录操作，请检查浏览器和登录状态"
                }
                _ => "录制服务未完成操作，请刷新房间状态后重试",
            }
            .into());
        }
        Ok(result
            .get_mut("data")
            .map(Value::take)
            .unwrap_or(Value::Null))
    }
}

struct Instance {
    child: Child,
    api: Endpoint,
    ready: bool,
}

pub(super) struct Engine {
    root: PathBuf,
    videos: PathBuf,
    instance: Mutex<Option<Instance>>,
    closing: AtomicBool,
}

impl Engine {
    pub(super) fn new(root: &Path, videos: &Path) -> Self {
        Self {
            root: root.to_owned(),
            videos: videos.to_owned(),
            instance: Mutex::new(None),
            closing: AtomicBool::new(false),
        }
    }

    fn launch(&self) -> Result<Instance, String> {
        let (exe, ffmpeg, ffprobe) = binaries()?;
        for dir in [&self.root, &self.videos] {
            fs::create_dir_all(dir).map_err(|_| "无法创建录制数据或视频目录")?;
        }
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(2))
            .build()
            .map_err(|_| "无法创建本机录制服务连接")?;
        let listener = TcpListener::bind((LOCAL, 0)).map_err(|_| PORT_ERROR)?;
        let browser = TcpListener::bind((LOCAL, 0)).map_err(|_| PORT_ERROR)?;
        let port = listener.local_addr().map_err(|_| PORT_ERROR)?.port();
        let cdp = browser.local_addr().map_err(|_| PORT_ERROR)?.port();
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let mut command = Command::new(exe);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        for (key, _) in std::env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("RLIVE_")
            {
                command.env_remove(key);
            }
        }
        command
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .env("PYTHONUTF8", "1")
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env("RLIVE_HOST", LOCAL)
            .env("RLIVE_PORT", port.to_string())
            .env("RLIVE_DATA", &self.root)
            .env("RLIVE_SAVE_DIR", &self.videos)
            .env("RLIVE_FFMPEG", ffmpeg)
            .env("RLIVE_FFPROBE", ffprobe)
            .env("RLIVE_CDP_PORT", cdp.to_string())
            .env("RLIVE_CDP_PROFILE", self.root.join("browser-profile"))
            .env("RLIVE_DOUYIN_HEADLESS", "1")
            .env("RLIVE_DOUYIN_MODE", "cdp")
            .env("RLIVE_DOMAINS", "record,convert")
            .env("RLIVE_DEBUG", "0")
            .env("AIX_RECORDER_TOKEN", &token)
            .env("AIX_PARENT_PID", std::process::id().to_string());
        if self.closing.load(Ordering::Acquire) {
            return Err(STOPPING.into());
        }
        drop((listener, browser));
        let child = command
            .spawn()
            .map_err(|_| "启动抖音录制服务失败，请检查组件和运行权限")?;
        Ok(Instance {
            child,
            api: Endpoint {
                client,
                base: format!("http://{LOCAL}:{port}/api"),
                token,
            },
            ready: false,
        })
    }

    fn endpoint(&self) -> Result<Endpoint, String> {
        let mut slot = self.instance.lock().map_err(|_| "录制服务状态不可用")?;
        if self.closing.load(Ordering::Acquire) {
            return Err(STOPPING.into());
        }
        if let Some(instance) = slot.as_mut()
            && instance
                .child
                .try_wait()
                .map_err(|_| "无法查询录制进程状态")?
                .is_some()
        {
            *slot = None;
        }
        if slot.is_none() {
            *slot = Some(self.launch()?);
        }
        let instance = slot.as_mut().ok_or("未能启动录制服务")?;
        let deadline = Instant::now() + Duration::from_secs(25);
        while !instance.ready {
            if self.closing.load(Ordering::Acquire) {
                return Err(STOPPING.into());
            }
            if instance
                .child
                .try_wait()
                .map_err(|_| "无法查询录制进程状态")?
                .is_some()
            {
                return Err("录制服务启动时退出，请检查组件及数据目录".into());
            }
            if instance
                .api
                .request("/health", None, Duration::from_secs(1))
                .is_ok()
            {
                instance.ready = true;
                break;
            }
            if Instant::now() >= deadline {
                // Keep the child. A later call retries readiness without opening a second writer.
                return Err("录制服务仍在启动，请稍后刷新".into());
            }
            thread::sleep(Duration::from_millis(200));
        }
        Ok(instance.api.clone())
    }

    pub(super) fn call(&self, route: &str, body: Option<Value>) -> Result<Value, String> {
        if !route.starts_with('/')
            || route.contains("//")
            || route.contains("..")
            || route.contains(['\\', '#', '\r', '\n'])
        {
            return Err("无效的录制服务请求".into());
        }
        self.endpoint()?
            .request(route, body, Duration::from_secs(45))
    }

    // Only an explicit WeChat query should navigate the account page.
    pub(super) fn verify_douyin_login(&self) -> Result<Value, String> {
        self.endpoint()?.request(
            "/studio/login/verify",
            Some(json!({})),
            Duration::from_secs(19),
        )
    }

    // An official login window belongs to exactly one recorder process.
    pub(super) fn process_id(&self) -> Option<u32> {
        let mut guard = self.instance.lock().ok()?;
        let instance = guard.as_mut()?;
        matches!(instance.child.try_wait(), Ok(None)).then(|| instance.child.id())
    }

    pub(super) fn running(&self) -> bool {
        let Ok(mut slot) = self.instance.try_lock() else {
            return !self.closing.load(Ordering::Acquire);
        };
        slot.as_mut()
            .is_some_and(|s| matches!(s.child.try_wait(), Ok(None)))
    }

    pub(super) fn stop(&self) {
        if self.closing.swap(true, Ordering::AcqRel) {
            return;
        }
        let Some(mut instance) = self
            .instance
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        else {
            return;
        };
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(50) {
            if matches!(instance.child.try_wait(), Ok(Some(_))) {
                return;
            }
            // Shutdown can race cold start. Only retry until accepted, then let the
            // recorder close its segments. Its parent watcher also handles abnormal exit.
            if instance
                .api
                .request("/studio/shutdown", Some(json!({})), Duration::from_secs(3))
                .is_ok()
            {
                break;
            }
            thread::sleep(Duration::from_millis(250));
        }
        while start.elapsed() < Duration::from_secs(50) {
            if matches!(instance.child.try_wait(), Ok(Some(_))) {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
}

#[test]
#[ignore = "requires a disposable empty directory and a loopback HTTP MP4 fixture"]
fn douyin_loopback() -> Result<(), String> {
    let url = std::env::var("AIXKOM_DY_FIXTURE_URL").map_err(|_| "缺少本机 MP4 测试地址")?;
    let parsed = reqwest::Url::parse(&url).map_err(|_| "测试地址无效")?;
    if !url.starts_with("http://127.0.0.1:")
        || parsed.host_str() != Some(LOCAL)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || !parsed.path().to_ascii_lowercase().ends_with(".mp4")
    {
        return Err("测试仅允许 127.0.0.1 上的 HTTP MP4 文件".into());
    }
    let root = PathBuf::from(std::env::var_os("AIXKOM_DY_FIXTURE_ROOT").ok_or("缺少测试目录")?);
    if !root.is_absolute() {
        return Err("测试目录须使用绝对路径".into());
    }
    if !root.try_exists().map_err(|_| "无法检查测试目录")? {
        fs::create_dir(&root).map_err(|_| "无法创建独立测试目录")?;
    }
    if !regular_metadata(&root).is_ok_and(|meta| meta.is_dir())
        || fs::read_dir(&root)
            .map_err(|_| "无法检查测试目录")?
            .next()
            .is_some()
    {
        return Err("测试目录必须是独立空目录".into());
    }

    let videos = root.join("videos");
    let engine = Engine::new(&root.join("data"), &videos);
    let run = || -> Result<(), String> {
        let added = engine.call(
            "/record/add",
            Some(json!({
                "url": parsed.as_str(), "anchor": "本机试录", "naming_anchor": "本机试录",
                "format": "mp4", "interval": 0, "segment": 0, "record_danmaku": false,
                "start": true
            })),
        )?;
        let id = added["items"][0]["id"]
            .as_u64()
            .ok_or("本机试录任务未创建")?;
        let route = format!("/studio/files/{id}?completed_only=true");
        let deadline = Instant::now() + Duration::from_secs(70);
        while Instant::now() < deadline {
            let list = engine.call("/record/list?size=500", None)?;
            let task = list["items"]
                .as_array()
                .and_then(|items| items.iter().find(|t| t["id"].as_u64() == Some(id)))
                .ok_or("本机试录任务丢失")?;
            if task["status"] == "error" {
                return Err("本机试录失败，请检查本机 MP4 和可用空间".into());
            }
            if let Some(sessions) = task["naming_sessions"].as_array() {
                for session in sessions.iter().filter(|s| s["status"] == "needs_input") {
                    let sid = session["session_id"].as_str().ok_or("试录缺少命名会话")?;
                    engine.call(
                        "/studio/naming/skip",
                        Some(json!({"id":id, "session_id":sid})),
                    )?;
                }
            }
            let files = engine.call(&route, None)?;
            if files.as_array().is_some_and(|items| !items.is_empty()) {
                let json =
                    serde_json::to_vec_pretty(&files).map_err(|_| "无法序列化试录文件列表")?;
                fs::write(root.join("files.json"), json).map_err(|_| "无法保存试录文件列表")?;
                return Ok(());
            }
            thread::sleep(Duration::from_millis(500));
        }
        Err("等待本机试录封片超时".into())
    };
    let result = run();
    engine.stop();
    result
}
