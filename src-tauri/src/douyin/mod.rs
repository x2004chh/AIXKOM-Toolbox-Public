//! Douyin rooms use the same local supervisor as LiveClip Studio. Native room records
//! remain the catalog. Only a positive action in this tool can arm a room.
mod avatars;
pub(crate) mod background;
mod engine;
pub(crate) use engine::recorder_digest as bundled_tree_digest;
mod library;
mod wechat;

use crate::liveclip_host::LiveclipInstance;
use engine::Engine;
use liveclip_service::{
    LiveclipManagement, MonitorChange, MonitorRoom, RevisionRequest, RoomSettings,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

type Reply = Result<Value, String>;
const INVALID: &str = "请粘贴一个抖音主播主页、直播间地址或抖音分享短链接";
const OFFLINE: &str = "正在退出，已停止接收录制操作";
const STORAGE: &str = "无法保存监控设置，请检查工具箱数据目录是否可写";
const BUSY: &str = "请先暂停监控，等待录像保存完成后再操作";
fn text<'a>(item: &'a Value, key: &str) -> &'a str {
    item[key].as_str().unwrap_or("").trim()
}

fn public_page(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.len() > 8192 {
        return Err(INVALID.into());
    }
    if (3..=24).contains(&raw.len()) && raw.bytes().all(|c| c.is_ascii_digit()) {
        return Ok(format!("https://live.douyin.com/{raw}"));
    }
    let links = Regex::new(r#"(?i)https?://[^\s<>"'，。；！？、）】]+"#).unwrap();
    let mut matches = links.find_iter(raw);
    let input = matches
        .next()
        .ok_or(INVALID)?
        .as_str()
        .trim_end_matches(['.', ',', ';', ')', ']', '}']);
    if matches.next().is_some()
        || input.contains(['\\', '@'])
        || input.chars().any(char::is_control)
    {
        return Err(INVALID.into());
    }
    let url = reqwest::Url::parse(input).map_err(|_| INVALID)?;
    if url.port().is_some() || url.password().is_some() || !url.username().is_empty() {
        return Err(INVALID.into());
    }
    let segments: Vec<_> = url.path().trim_matches('/').split('/').collect();
    let key = |s: &str| {
        (2..=200).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    let digits = |s: &str| (3..=24).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    match (url.host_str().unwrap_or_default(), segments.as_slice()) {
        (
            "www.douyin.com" | "douyin.com" | "www.iesdouyin.com",
            ["user", id] | ["share", "user", id],
        ) if key(id) => Ok(format!("https://www.douyin.com/user/{id}")),
        ("live.douyin.com", [id])
        | ("www.douyin.com" | "douyin.com", ["live", id] | ["follow", "live", id])
            if digits(id) =>
        {
            Ok(format!("https://live.douyin.com/{id}"))
        }
        ("v.douyin.com", [id]) if key(id) => Ok(format!("https://v.douyin.com/{id}/")),
        _ => Err(INVALID.into()),
    }
}
fn page(room: &MonitorRoom) -> Option<String> {
    let legacy = &room.settings.media_settings["legacy"];
    if !matches!(text(legacy, "platform"), "" | "douyin") {
        return None;
    }
    public_page(text(legacy, "monitor_page")).ok()
}
fn change(
    host: &LiveclipInstance,
    revision: u64,
    op: MonitorChange,
) -> Result<MonitorRoom, String> {
    host.service()
        .mutate_room(
            &RevisionRequest {
                expected_revision: revision,
                request_id: uuid::Uuid::new_v4().simple().to_string(),
            },
            &op,
        )
        .map_err(|_| "房间保存失败，请刷新后确认房间状态和地址是否重复".into())
}
fn rooms(host: &LiveclipInstance) -> Result<Vec<MonitorRoom>, String> {
    host.service()
        .rooms(false)
        .map_err(|_| "读取直播间失败，请重新打开工具箱".into())
}
fn save_room(
    host: &LiveclipInstance,
    all: &[MonitorRoom],
    old: Option<&MonitorRoom>,
    request: &Value,
) -> Result<MonitorRoom, String> {
    let raw = text(request, "url");
    let link = public_page(raw)?;
    if old.is_some_and(|room| page(room).as_deref() != Some(&link)) {
        return Err("请新增房间来更换直播地址，以保留原房间的录像记录".into());
    }
    if all.iter().any(|room| {
        page(room).as_deref() == Some(&link) && !old.is_some_and(|r| r.room_id == room.room_id)
    }) {
        return Err("这个抖音房间已在列表中".into());
    }
    let interval = request["interval"].as_u64().unwrap_or(60);
    if !(10..=3600).contains(&interval) {
        return Err("检查间隔须为 10 到 3600 秒".into());
    }
    let quality = match text(request, "quality") {
        "" | "原画" => "原画",
        "高清" => "高清",
        "标清" => "标清",
        _ => return Err("请选择原画、高清或标清".into()),
    };
    let mut name = text(request, "name").to_owned();
    if name.is_empty() {
        name = Regex::new(r"【([^【】\r\n]{1,80})】\s*正在直播")
            .unwrap()
            .captures(raw)
            .map(|c| c[1].trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                format!(
                    "抖音直播 · {}",
                    link.trim_end_matches('/')
                        .rsplit('/')
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(12)
                        .collect::<String>()
                )
            });
    }
    if name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err("房间名请使用 1 到 80 个字符".into());
    }
    // The store keeps soft-deleted room keys. A fresh ID allows re-adding a room
    // without rebinding old media. The canonical URL check above rejects live duplicates.
    let mut settings = old
        .map(|room| room.settings.clone())
        .unwrap_or_else(|| RoomSettings {
            provider: "direct-hls".into(),
            room_key: format!("dy-{}", uuid::Uuid::new_v4().simple()),
            source_ref: "native-authorization-pending".into(),
            display_name: String::new(),
            media_settings: json!({"legacy":{
                "platform":"douyin", "monitor_page":link, "format":"mp4",
                "recording_mode":"stream", "naming_enabled":1, "record_danmaku":0
            }}),
            route_settings: json!([]),
        });
    settings.display_name = name;
    settings.media_settings["quality"] = json!(quality);
    let legacy = &mut settings.media_settings["legacy"];
    legacy["interval"] = json!(interval);
    legacy["transcribe"] = json!(request["transcribe"].as_bool().unwrap_or(false));
    match old {
        Some(r) => change(
            host,
            r.revision,
            MonitorChange::Update {
                room_id: r.room_id.clone(),
                settings,
            },
        ),
        None => change(host, 0, MonitorChange::Create(settings)),
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Binding {
    id: u64,
    url: String,
    armed: bool,
}
type Bindings = BTreeMap<String, Binding>;
fn matching<'a>(rows: &'a [Value], binding: &Binding) -> Option<&'a Value> {
    rows.iter()
        .find(|row| row["id"] == binding.id && row["url"] == binding.url)
}
fn authorized(rooms: &[MonitorRoom], bindings: &Bindings, row: &Value) -> bool {
    rooms.iter().any(|r| {
        !r.armed
            && !r.removed
            && bindings.get(&r.room_id).is_some_and(|b| {
                b.armed
                    && row["id"] == b.id
                    && row["url"] == b.url
                    && page(r).as_deref() == Some(&b.url)
            })
    })
}
fn resumable(binding: &Binding, row: &Value) -> bool {
    binding.armed
        && row["url"] == binding.url
        && row["id"] == binding.id
        && (row["status"] == "paused"
            || (row["status"] == "stopped" && row["error_code"] == "INTERRUPTED_STOP"))
}
fn live(s: &str) -> bool {
    matches!(
        s,
        "waiting"
            | "monitoring"
            | "resolving"
            | "connecting"
            | "recording"
            | "reconnecting"
            | "running"
            | "stopping"
    )
}

// Each field must be present, even if a measurement is explicitly null.
// Unknown fields, duplicate keys and free-form recorder messages stay private.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StreamProbe {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    width: Option<u32>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    height: Option<u32>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    fps: Option<f64>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    bitrate_kbps: Option<u32>,
    partial: bool,
}

fn stream_info(status: &str, note: &Value) -> Option<Value> {
    if !matches!(status, "recording" | "stopping") {
        return None;
    }
    let raw = note.as_str()?.strip_prefix("AIXQ1:")?;
    if raw.len() > 512 || !raw.trim_start().starts_with('{') {
        return None;
    }
    let probe: StreamProbe = serde_json::from_str(raw).ok()?;
    let limited = match (probe.width, probe.height) {
        (Some(w @ 1..=16384), Some(h @ 1..=16384)) => w.min(h) < 1080,
        (None, None) => false,
        _ => return None,
    };
    if probe
        .fps
        .is_some_and(|v| !v.is_finite() || v <= 0.0 || v > 1000.0)
        || probe
            .bitrate_kbps
            .is_some_and(|v| !(1..=1_000_000).contains(&v))
    {
        return None;
    }
    Some(json!({
        "width": probe.width, "height": probe.height, "fps": probe.fps,
        "bitrate_kbps": probe.bitrate_kbps, "partial": probe.partial, "limited": limited,
    }))
}

fn display(room: &MonitorRoom, row: Option<&Value>, armed: bool, library: Option<&Value>) -> Value {
    let r = row.unwrap_or(&Value::Null);
    let code = text(r, "error_code");
    let (status, message) = match text(r, "status") {
        "recording" => ("recording", "正在录制"),
        "reconnecting" => ("checking", "直播流中断，正在重新连接"),
        "connecting" | "resolving" | "running" => ("checking", "正在检查开播状态"),
        "waiting" | "monitoring"
            if code == "RESOLVE_FAILED"
                && text(r, "error_message").contains("暂时无法确认目标直播间") =>
        {
            ("monitoring", "未确认目标直播间，已跳过推荐直播，将自动重试")
        }
        "waiting" | "monitoring" if code == "RESOLVE_FAILED" => (
            "monitoring",
            "暂时无法检查开播，将自动重试。可登录抖音后再试",
        ),
        "waiting" | "monitoring" => ("monitoring", "等待开播，开播后自动录制"),
        "stopping" => ("stopping", "正在保存录像"),
        "error" if code == "DISK_LOW" => ("error", "磁盘空间不足，请释放空间后重新启用"),
        "error" => ("error", "录制已中断，请检查网络或抖音登录后重试"),
        _ if armed => ("checking", "正在恢复监控"),
        _ => ("paused", ""),
    };
    let duration = r["recording_started_at"]
        .as_i64()
        .filter(|t| *t > 0)
        .map(|started| (chrono::Utc::now().timestamp() - started).max(0))
        .unwrap_or_default();
    json!({"room_id":room.room_id,"status":status,"armed":armed || live(text(r,"status")),
        "anchor":text(r,"anchor"),"duration":duration,
        "stream":stream_info(status, &r["quality_note"]),
        "file_size":r["file_size"].as_u64().unwrap_or_default(),"message":message,"library":library})
}

#[derive(Default)]
struct Snapshot {
    ready: bool,
    refreshed: Option<std::time::Instant>,
    rows: Vec<Value>,
    avatars: BTreeMap<String, String>,
    library: BTreeMap<String, Value>,
    logged_in: bool,
    saved_at:u64,
    protected:bool,
    checked_at:u64,
    verdict:String,
    issue: String,
}
pub(crate) struct Recorder {
    wechat: wechat::Remote,
    root: PathBuf,
    videos: PathBuf,
    engine: Engine,
    control: Mutex<()>,
    snap: Mutex<Snapshot>,
    started: AtomicBool,
    closing: AtomicBool,
    stopped: AtomicBool,
    active: AtomicBool,
}
impl Recorder {
    pub(crate) fn new(root: &Path, install: &Path) -> Arc<Self> {
        let state = root.join("douyin-recorder");
        let videos = install
            .parent()
            .filter(|d| d.ends_with("成品"))
            .and_then(Path::parent)
            .map(|base| base.join("直播录像"))
            .unwrap_or_else(|| state.join("videos"));
        Arc::new(Self {
            wechat: wechat::Remote::new(&state),
            engine: Engine::new(&state, &videos),
            root: state,
            videos,
            control: Mutex::new(()),
            snap: Mutex::new(Snapshot::default()),
            started: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            active: AtomicBool::new(false),
        })
    }
    fn path(&self) -> PathBuf {
        self.root.join("monitors.json")
    }
    pub(crate) fn initialized(&self) -> bool {
        self.path().is_file()
            || self.wechat.configured()
            || self.root.join("monitor-v1.dpapi").is_file()
    }
    pub(crate) fn remote(&self, request: Value) -> Reply {
        self.active.store(true, Ordering::Release);
        background::call(self.root.parent().ok_or(OFFLINE)?, request)
    }
    pub(crate) fn active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }
    pub(crate) fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
    pub(crate) fn shutdown(self: &Arc<Self>) {
        if self.closing.swap(true, Ordering::AcqRel) {
            return;
        }
        if !self.started.load(Ordering::Acquire) && !self.engine.running() {
            self.stopped.store(true, Ordering::Release);
            return;
        }
        let owner = self.clone();
        thread::spawn(move || {
            let _lock = owner.control.lock().unwrap_or_else(|e| e.into_inner());
            owner.engine.stop();
            owner.active.store(false, Ordering::Release);
            owner.stopped.store(true, Ordering::Release);
        });
    }
    fn bindings(&self) -> Result<Bindings, String> {
        match fs::read(self.path()) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|_| "无法读取监控设置，已暂停自动恢复以保护原记录".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Bindings::default()),
            Err(_) => Err("监控配置不可读，请检查工具箱数据目录".into()),
        }
    }
    fn write(&self, bindings: &Bindings) -> Result<(), String> {
        fs::create_dir_all(&self.root).map_err(|_| STORAGE)?;
        let mut f = tempfile::NamedTempFile::new_in(&self.root).map_err(|_| STORAGE)?;
        serde_json::to_writer(&mut f, bindings).map_err(|_| STORAGE)?;
        f.as_file().sync_all().map_err(|_| STORAGE)?;
        f.persist(self.path()).map_err(|_| STORAGE)?;
        self.active
            .store(bindings.values().any(|b| b.armed), Ordering::Release);
        Ok(())
    }
    fn snapshot(&self) -> std::sync::MutexGuard<'_, Snapshot> {
        self.snap.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn list_rows(&self) -> Result<Vec<Value>, String> {
        let mut rows = Vec::new();
        for page in 1..=100 {
            let result = self
                .engine
                .call(&format!("/record/list?size=500&page={page}"), None)?;
            let items = result["items"]
                .as_array()
                .ok_or("录制服务返回的列表格式不正确")?;
            rows.extend_from_slice(items);
            if items.len() < 500
                || result["total"]
                    .as_u64()
                    .is_some_and(|n| n <= rows.len() as u64)
            {
                return Ok(rows);
            }
        }
        Err("录制房间过多，无法读取完整列表".into())
    }
    fn list(&self, host: &LiveclipInstance) -> Reply {
        let all = rooms(host)?;
        let bindings = self.bindings()?;
        let snap = self.snapshot();
        let mut result = Vec::new();
        for room in &all {
            if let Some(link) = page(room) {
                let b = bindings.get(&room.room_id).filter(|b| b.url == link);
                let mut room_view = display(
                    room,
                    b.and_then(|b| matching(&snap.rows, b)),
                    b.is_some_and(|b| b.armed),
                    snap.library.get(&room.room_id),
                );
                if let (Some(_), Some(photo)) = (b, snap.avatars.get(&room.room_id)) {
                    room_view["avatar"] = json!(photo);
                }
                result.push(room_view);
            }
        }
        Ok(
            json!({"background":background::enabled(),"owner":std::process::id(),"rooms":result,"logged_in":snap.logged_in,"saved_at":snap.saved_at,"protected":snap.protected,
             "checked_at":snap.checked_at,"verdict":snap.verdict,"root":self.videos,"issue":snap.issue}),
        )
    }

    fn verify_login(&self)->Option<Value>{
        let saved=self.snapshot().saved_at;
        let result=self.engine.verify_douyin_login().ok();
        let mut snap=self.snapshot();
        if saved==snap.saved_at {
            snap.checked_at=crate::records::now();
            snap.verdict=result.as_ref().map(|v| text(v,"status")).unwrap_or("unknown").into();
        }
        result
    }
    fn start_monitor(&self, room: &MonitorRoom, bindings: &mut Bindings) -> Reply {
        let url = page(room).ok_or(INVALID)?;
        if room.armed {
            return Err("请先停止此房间原有的手动录制".into());
        }
        let rows = self.list_rows()?;
        let media = &room.settings.media_settings;
        let mut options = json!({"url":url,"anchor":room.settings.display_name,
            "interval":media["legacy"]["interval"].as_u64().unwrap_or(60).clamp(10,3600),
            "resolution":media["quality"].as_str().unwrap_or("原画"),
            "format":"mp4","recording_mode":"stream","workflow_steps":[],"start":false,"segment":0});
        let known = bindings.get(&room.room_id);
        let existing = if let Some(b) = known {
            if b.url != url {
                return Err("原监控地址发生变化，请重新添加房间".into());
            }
            Some(matching(&rows, b).ok_or("找不到原监控任务，请移除后重新添加房间")?)
        } else {
            rows.iter().find(|r| r["url"] == url)
        };
        let id = if let Some(row) = existing {
            let id = row["id"].as_u64().ok_or(INVALID)?;
            if live(text(row, "status")) {
                return Err("该房间已在监控或保存录像，请刷新状态".into());
            }
            if row["interval"] != options["interval"] || row["resolution"] != options["resolution"]
            {
                options["id"] = json!(id);
                if !text(row, "anchor").is_empty() {
                    options["anchor"] = row["anchor"].clone();
                }
                self.engine.call("/record/edit", Some(options))?;
            }
            id
        } else {
            let added = self.engine.call("/record/add", Some(options))?;
            added["items"][0]["id"]
                .as_u64()
                .ok_or("无法添加抖音房间，请检查链接或确认是否重复")?
        };
        let binding = Binding {
            id,
            url,
            armed: true,
        };
        bindings.insert(room.room_id.clone(), binding.clone());
        self.write(bindings)?;
        if let Err(e) = self.engine.call("/record/start", Some(json!({"id":id}))) {
            bindings.get_mut(&room.room_id).unwrap().armed = false;
            self.write(bindings)?;
            return Err(e);
        }
        let mut snap = self.snapshot();
        snap.rows.retain(|r| r["id"] != id);
        snap.rows
            .push(json!({"id":id,"url":binding.url,"status":"resolving"}));
        Ok(json!({"room_id":room.room_id,"message":"已启用监控，开播后自动录制"}))
    }
    fn login(&self, action: &str, request: &Value) -> Reply {
        let session = text(request, "session_id");
        if action != "login_open"
            && (session.len() != 32 || !session.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err("登录窗口已失效，请重新打开".into());
        }
        let route = match action {
            "login_open" => "/studio/login/open",
            "login_status" => "/studio/login/status",
            "login_finish" => "/studio/login/finish",
            "login_cancel" => "/studio/login/cancel",
            _ => return Err("未知登录操作".into()),
        };
        let info = self
            .engine
            .call(route, Some(json!({"session_id":session})))?;
        let logged = info["loggedIn"] == true;
        if logged {
            let mut snap=self.snapshot();
            snap.verdict.clear();
            snap.checked_at=0;
            snap.logged_in = true
        }
        let msg = if logged {
            "已保存抖音登录状态"
        } else if action == "login_cancel" || info["status"] == "cancelled" {
            "已取消登录"
        } else if action == "login_finish" {
            "暂未确认登录，请在抖音窗口完成登录后再试"
        } else {
            "请在打开的抖音窗口完成登录，然后点击确认"
        };
        Ok(
            json!({"session_id":info["session_id"],"status":info["status"],"logged_in":logged,"message":msg}),
        )
    }
    pub(crate) fn command(self: &Arc<Self>, host: Arc<LiveclipInstance>, request: Value) -> Reply {
        self.authorized_command(host,request,None)
    }
    fn authorized_command(self:&Arc<Self>,host:Arc<LiveclipInstance>,request:Value,epoch:Option<u64>)->Reply{
        if self.closing.load(Ordering::Acquire){return Err(OFFLINE.into())}
        let action = text(&request, "action");
        if action == "folder" {
            fs::create_dir_all(&self.videos).map_err(|_| "无法创建录像目录")?;
            std::process::Command::new("explorer.exe")
                .arg(&self.videos)
                .spawn()
                .map_err(|_| "无法打开录像目录")?;
            return Ok(json!({"message":"已打开录像目录"}));
        }
        self.launch(host.clone());
        if action.starts_with("wechat_") {
            return self.wechat.local(self, host, action, &request);
        }
        if action == "list" {
            return self.list(&host);
        }
        if action.starts_with("login_") {
            return self.wechat.local_login(self, action, &request);
        }
        let _control = self.control.lock().map_err(|_| OFFLINE)?;
        if self.closing.load(Ordering::Acquire){return Err(OFFLINE.into())}
        if let Some(e)=epoch {
            if !self.wechat.authorized(e){return Err("微信授权已撤销".into())}
            let snap=self.snapshot();
            if !snap.ready || snap.refreshed.is_none_or(|t|t.elapsed().as_secs()>=90) || !snap.issue.is_empty(){
                return Err("监控状态待核验，未执行远程操作".into())
            }
        }
        let all = rooms(&host)?;
        let mut bindings = self.bindings()?;
        if action == "add" {
            let created = save_room(&host, &all, None, &request)?;
            if request["start"] == true {
                return match self.start_monitor(&created, &mut bindings) {
                    Ok(result) => Ok(result),
                    Err(e) => Ok(
                        json!({"room_id":created.room_id,"message":format!("房间已保存，未能启动监控。{e}")}),
                    ),
                };
            }
            return Ok(json!({"room_id":created.room_id,"message":"已添加抖音房间"}));
        }
        let room_id = text(&request, "room_id");
        let room = all
            .iter()
            .find(|r| r.room_id == room_id)
            .ok_or("房间已移除，请刷新")?;
        let link = page(room).ok_or(INVALID)?;
        let b = bindings.get(room_id).cloned();
        if b.as_ref().is_some_and(|b| b.url != link) {
            return Err("房间地址已变化，请检查监控设置".into());
        }
        match action {
            "start" => self.start_monitor(room, &mut bindings),
            "pause" | "stop" => {
                let mut binding = b.ok_or("该房间未开启监控")?;
                let rows = self.list_rows()?;
                let Some(row) = matching(&rows, &binding) else {
                    binding.armed=false;
                    bindings.insert(room_id.to_owned(),binding);
                    self.write(&bindings)?;
                    self.snapshot().rows = rows;
                    return Ok(
                        json!({"message":"已保存停止要求，原任务暂未返回，将继续核对。"}),
                    );
                };
                let id = binding.id;
                binding.armed = false;
                bindings.insert(room_id.to_owned(), binding);
                self.write(&bindings)?;
                self.engine.call(
                    "/studio/stop",
                    Some(json!({"id":id,"pause":action=="pause","runWorkflow":false})),
                )?;
                self.snapshot().rows = self.list_rows().unwrap_or_else(|_| vec![row.clone()]);
                Ok(
                    json!({"message":if action=="pause"{"已暂停监控"}else{"已停止监控，录像保存完成后将自动入库"}}),
                )
            }
            "remove" | "edit" => {
                if room.armed || b.as_ref().is_some_and(|b| b.armed) {
                    return Err(BUSY.into());
                }
                if let Some(binding) = b {
                    let rows = self.list_rows()?;
                    if let Some(row) = matching(&rows, &binding) {
                        if live(text(row, "status")) {
                            return Err(BUSY.into());
                        }
                        if action == "remove" {
                            self.engine.call(
                                "/record/delete",
                                Some(json!({"id":binding.id,"deleteFiles":false})),
                            )?;
                        }
                    }
                }
                if action == "edit" {
                    let changed = save_room(&host, &all, Some(room), &request)?;
                    return Ok(json!({"room_id":changed.room_id,"message":"已更新录制设置"}));
                }
                bindings.remove(room_id);
                self.write(&bindings)?;
                change(
                    &host,
                    room.revision,
                    MonitorChange::Remove {
                        room_id: room_id.into(),
                    },
                )?;
                Ok(json!({"message":"已移除房间，已保存的录像和项目将保留"}))
            }
            _ => Err("未知录制操作".into()),
        }
    }

    pub(crate) fn launch(self: &Arc<Self>, host: Arc<LiveclipInstance>) {
        let monitor_host = host.clone();
        if self.started.swap(true, Ordering::AcqRel) {
            return;
        }
        self.wechat.restore(self, host.clone());
        let photos = self.clone();
        let _ = thread::Builder::new()
            .name("douyin-avatars".into())
            .spawn(move || avatars::run(photos));
        let owner = self.clone();
        thread::spawn(move || {
            while !owner.closing.load(Ordering::Acquire) {
                owner.wechat.expire_login(&owner);
                let result = owner.refresh(&monitor_host);
                owner.snapshot().issue = result.err().unwrap_or_default();
                thread::sleep(Duration::from_secs(3));
            }
        });
        let owner = self.clone();
        thread::spawn(move || {
            while !owner.closing.load(Ordering::Acquire) {
                if let (Ok(all), Ok(bindings)) = (rooms(&host), owner.bindings()) {
                    for room in &all {
                        if owner.closing.load(Ordering::Acquire) {
                            return;
                        }
                        let Some(b) = bindings.get(&room.room_id) else {
                            continue;
                        };
                        if page(room).as_deref() != Some(&b.url) {
                            continue;
                        }
                        let row = matching(&owner.snapshot().rows, b).cloned();
                        if let Some(row) = row {
                            let library = owner.collect(&host, room, b.id, &row).unwrap_or_else(
                                |message| json!({"stage":"failed","message":message}),
                            );
                            owner
                                .snapshot()
                                .library
                                .insert(room.room_id.clone(), library);
                        }
                    }
                }
                thread::sleep(Duration::from_secs(4));
            }
        });
    }
    fn refresh(&self, host: &LiveclipInstance) -> Result<(), String> {
        let _control = self.control.lock().map_err(|_| OFFLINE)?;
        if self.closing.load(Ordering::Acquire) {
            return Err(OFFLINE.into());
        }
        let mut bindings = self.bindings()?;
        let mut rows = self.list_rows()?;
        let mut changed = false;
        let mut issue = None;
        let all = rooms(host)?;
        // The isolated recorder itself may recover a live writer after a crash. Reconcile
        // with this application's durable stop intent even if the last stop RPC was lost.
        for row in &mut rows {
            let status = text(row, "status");
            if status == "stopping" || !live(status) || authorized(&all, &bindings, row) {
                continue;
            }
            let id = row["id"].as_u64().ok_or("录制任务缺少标识")?;
            self.engine.call(
                "/studio/stop",
                Some(json!({"id":id,"pause":true,"runWorkflow":false})),
            )?;
            row["status"] = json!("stopping");
        }
        for room in all {
            let Some(b) = bindings.get_mut(&room.room_id) else {
                continue;
            };
            if !b.armed {
                continue;
            }
            if room.armed || page(&room).as_deref() != Some(&b.url) {
                issue = Some("房间状态有变化，未自动恢复监控".to_owned());
                continue;
            }
            let Some(row) = rows
                .iter_mut()
                .find(|row| row["id"] == b.id && row["url"] == b.url)
            else {
                // An incomplete page is not an explicit stop. Never retarget by nickname.
                issue=Some(format!("{} 的监控任务暂未返回，已保留监控设置并持续复查",room.settings.display_name));
                continue;
            };
            let status = text(row, "status");
            if live(status) {
                continue;
            }
            // The supervisor thread starts before the service updates its database.
            // Do not mistake its previous idle / stopped value for a new stop.
            let observed = self
                .engine
                .call(&format!("/record/status/{}", b.id), None)?;
            if observed["running"] == true {
                row["status"] = json!("resolving");
                continue;
            }
            if resumable(b, row) {
                if let Err(err) = self.engine.call("/record/start", Some(json!({"id":b.id}))) {
                    issue = Some(err);
                } else {
                    row["status"] = json!("resolving")
                }
            } else {
                b.armed = false;
                changed = true;
            }
        }
        if changed {
            self.write(&bindings)?
        }
        self.active.store(
            bindings.values().any(|b| b.armed) || rows.iter().any(|r| live(text(r, "status"))),
            Ordering::Release,
        );
        let login = self.engine.call("/studio/login/state", None)?;
        let mut snap = self.snapshot();
        snap.ready = true;
        snap.refreshed = Some(std::time::Instant::now());
        let saved=login["updatedAt"].as_u64().unwrap_or_default();
        if saved!=snap.saved_at {snap.verdict.clear();snap.checked_at=0;}
        snap.saved_at=saved;
        snap.protected=login["protected"]==true;
        snap.logged_in = login["loggedIn"] == true;
        snap.rows = rows;
        if let Some(message) = issue {
            return Err(message);
        }
        Ok(())
    }
    fn collect(&self, host: &LiveclipInstance, room: &MonitorRoom, id: u64, row: &Value) -> Reply {
        // The original recorder can wait for a product code before publishing.
        // Keep its ordinary fallback filename if that would leave a sealed MP4 hidden.
        if let Some(sessions) = row["naming_sessions"].as_array() {
            for s in sessions {
                if s["status"] == "needs_input" && s["pending_files"].as_u64().unwrap_or(0) > 0 {
                    self.engine.call(
                        "/studio/naming/skip",
                        Some(json!({"id":id,"session_id":s["session_id"]})),
                    )?;
                }
            }
        }
        let files = self
            .engine
            .call(&format!("/studio/files/{id}?completed_only=true"), None)?;
        let settings = &room.settings;
        let transcribe = settings.media_settings["legacy"]["transcribe"]
            .as_bool()
            .unwrap_or_else(|| {
                settings
                    .route_settings
                    .as_array()
                    .is_some_and(|steps| steps.iter().any(|s| s["lane"] == "transcribe"))
            });
        let anchor = text(row, "anchor");
        library::sync(
            &self.root,
            &self.videos,
            host,
            &room.room_id,
            if anchor.is_empty() {
                &settings.display_name
            } else {
                anchor
            },
            transcribe,
            files.as_array().ok_or("录像文件清单无效")?,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{liveclip_entry::Runtime, liveclip_host::resources::ResourceManifest};

    #[test]
    fn stream_info_reports_the_short_side_and_clears_stale_measurements() {
        let room = MonitorRoom {
            room_id: "fixture".into(),
            settings: RoomSettings {
                provider: "direct-hls".into(),
                room_key: "test".into(),
                display_name: "测试".into(),
                source_ref: "private".into(),
                media_settings: json!({}),
                route_settings: json!([]),
            },
            armed: false,
            removed: false,
            state: "paused".into(),
            poll_at_ms: None,
            revision: 1,
        };
        let mut row = json!({
            "status":"recording",
            "quality_note": r#"AIXQ1:{"width":720,"height":1280,"fps":30.0,"bitrate_kbps":3200,"partial":true}"#
        });
        let view = display(&room, Some(&row), true, None);
        assert_eq!(
            view["stream"],
            json!({
                "width":720,"height":1280,"fps":30.0,"bitrate_kbps":3200,"partial":true,"limited":true
            })
        );
        assert!(!view.to_string().contains("AIXQ1:"));
        for status in ["waiting", "reconnecting", "paused", "error", "stopped"] {
            row["status"] = json!(status);
            assert!(display(&room, Some(&row), true, None)["stream"].is_null());
        }
        let skipped = json!({
            "status":"waiting", "error_code":"RESOLVE_FAILED",
            "error_message":"开播检查暂未成功：暂时无法确认目标直播间的画面，已跳过推荐直播，等待下次检查。内部详情"
        });
        let waiting = display(&room, Some(&skipped), true, None);
        assert_eq!(waiting["status"], "monitoring");
        assert_eq!(waiting["armed"], true);
        assert_eq!(
            waiting["message"],
            "未确认目标直播间，已跳过推荐直播，将自动重试"
        );
        assert!(waiting["stream"].is_null());
        assert!(!waiting.to_string().contains("内部详情"));
        row["status"] = json!("stopping");
        for (width, height, limited) in
            [(1280, 720, true), (1080, 1920, false), (3840, 2160, false)]
        {
            let data = json!({"width":width,"height":height,"fps":29.97,"bitrate_kbps":null,"partial":true});
            row["quality_note"] = json!(format!("AIXQ1:{data}"));
            assert_eq!(
                display(&room, Some(&row), true, None)["stream"]["limited"],
                limited
            );
        }
        row["quality_note"] = json!(
            r#"AIXQ1:{"width":null,"height":null,"fps":null,"bitrate_kbps":null,"partial":true}"#
        );
        let stream = display(&room, Some(&row), true, None)["stream"].clone();
        assert_eq!(stream["limited"], false);
        assert!(stream["width"].is_null() && stream["height"].is_null() && stream["fps"].is_null());
    }

    #[test]
    fn stream_info_rejects_untrusted_or_malformed_notes() {
        for raw in [
            "https://invalid.test/media",
            "AIXQ1:[720,1280,30,3200,true]",
            r#"AIXQ1:{"width":720,"height":1280,"fps":30,"partial":true}"#,
            r#"AIXQ1:{"width":720,"width":1080,"height":1280,"fps":30,"bitrate_kbps":3200,"partial":true}"#,
            r#"AIXQ1:{"width":720,"height":1280,"fps":1e999,"bitrate_kbps":3200,"partial":true}"#,
        ] {
            assert!(stream_info("recording", &json!(raw)).is_none());
        }
        for (key, value) in [
            ("url", json!("https://invalid.test/media")),
            ("limited", json!(false)),
            ("width", Value::Null),
            ("height", json!(0)),
            ("width", json!(999999)),
            ("fps", json!("30")),
            ("fps", json!(-1.0)),
            ("bitrate_kbps", json!(0)),
            ("partial", json!(1)),
        ] {
            let mut data =
                json!({"width":720,"height":1280,"fps":30,"bitrate_kbps":3200,"partial":true});
            data[key] = value;
            assert!(
                stream_info("recording", &json!(format!("AIXQ1:{data}"))).is_none(),
                "{key}"
            );
        }
    }

    #[test]
    fn restore_is_bound_to_explicit_start_and_unchanged_room() {
        let temp = tempfile::tempdir().unwrap();
        let recorder = Recorder::new(temp.path(), temp.path());
        let url = "https://live.douyin.com/12345";
        let binding = Binding {
            id: 4,
            url: url.into(),
            armed: true,
        };
        recorder
            .write(&Bindings::from([("myroom".to_owned(), binding)]))
            .unwrap();
        let reopened = Recorder::new(temp.path(), temp.path());
        let mut bindings = reopened.bindings().unwrap();
        let b = bindings.get_mut("myroom").unwrap();
        let paused = json!({"id":4,"url":url,"status":"paused"});
        assert!(resumable(b, &paused));
        assert!(resumable(
            b,
            &json!({"id":4,"url":url,"status":"stopped","error_code":"INTERRUPTED_STOP"})
        ));
        for other in [
            json!({"id":4,"url":url,"status":"stopped"}),
            json!({"id":4,"url":"https://live.douyin.com/54321","status":"paused"}),
            json!({"id":5,"url":url,"status":"paused"}),
        ] {
            assert!(!resumable(b, &other));
        }
        b.armed = false;
        reopened.write(&bindings).unwrap();
        assert!(!resumable(&recorder.bindings().unwrap()["myroom"], &paused));
    }
    #[test]
    fn only_public_douyin_links_are_saved() {
        for (input, expected) in [
            (
                "【测试房间】正在直播 https://v.douyin.com/A-08_U/ 复制后打开抖音",
                "https://v.douyin.com/A-08_U/",
            ),
            (
                "https://www.douyin.com/user/MS4wLjABAAAA_1-2?from=share#x",
                "https://www.douyin.com/user/MS4wLjABAAAA_1-2",
            ),
            (
                "https://live.douyin.com/123456?enter_from=tab",
                "https://live.douyin.com/123456",
            ),
            ("123456", "https://live.douyin.com/123456"),
        ] {
            assert_eq!(public_page(input).unwrap(), expected)
        }
        for input in [
            "https://localhost/test.mp4",
            "https://www.douyin.com.bad.tld/user/123",
            "https://live.douyin.com@localhost/123",
            "https://www.douyin.com:234/user/xyz",
            "https://v.douyin.com/test/ https://v.douyin.com/test2/",
            "https://live.douyin.com/1234/index.m3u8",
        ] {
            assert!(public_page(input).is_err(), "{input}")
        }
    }
    #[test]
    fn add_duplicate_edit_and_remove_are_local() {
        let data = tempfile::tempdir().unwrap();
        let runtime = Runtime::new(data.path()).unwrap();
        let host = runtime.enter(false).unwrap();
        let request = json!({"url":"【试录房间】正在直播 https://v.douyin.com/A-08_U/ ","name":"","quality":"高清","interval":30,"transcribe":true});
        let room = save_room(&host, &[], None, &request).unwrap();
        assert!(!room.armed);
        assert_eq!(room.settings.display_name, "试录房间");
        let all = rooms(&host).unwrap();
        assert!(save_room(&host, &all, None, &request).is_err());
        let mut edit = request.clone();
        edit["interval"] = json!(45);
        let edited = save_room(&host, &all, Some(&room), &edit).unwrap();
        assert_eq!(edited.settings.media_settings["legacy"]["interval"], 45);
        let link = page(&edited).unwrap();
        let row = json!({"id":8,"url":link,"status":"waiting"});
        let mut bindings = Bindings::from([(
            room.room_id.clone(),
            Binding {
                id: 8,
                url: link,
                armed: true,
            },
        )]);
        assert!(authorized(&all, &bindings, &row));
        assert!(!authorized(&[], &bindings, &row));
        bindings.get_mut(&room.room_id).unwrap().armed = false;
        assert!(!authorized(&all, &bindings, &row));
        assert_eq!(edited.settings.media_settings["legacy"]["transcribe"], true);
        let view = runtime.douyin.list(&host).unwrap();
        assert_eq!(view["rooms"][0]["status"], "paused");
        assert_eq!(view["rooms"][0]["armed"], false);
        assert!(!runtime.douyin.engine.running());
        change(
            &host,
            edited.revision,
            MonitorChange::Remove {
                room_id: edited.room_id,
            },
        )
        .unwrap();
        assert!(rooms(&host).unwrap().is_empty());
        let again = save_room(&host, &[], None, &request).unwrap();
        assert_ne!(again.room_id, room.room_id);
        runtime.begin_shutdown().unwrap();
    }
    #[test]
    #[ignore = "uses a disposable recorder database and never starts a Douyin stream"]
    fn douyin_offline_supervisor() {
        let temp = tempfile::tempdir().unwrap();
        let rc = Recorder::new(temp.path(), temp.path());
        let result = (|| -> Result<(), String> {
            assert_eq!(
                rc.engine.call("/studio/login/state", None)?["loggedIn"],
                false
            );
            for url in [
                "https://www.douyin.com/user/MS4wLjABAAAA_1-2",
                "https://live.douyin.com/12345678",
                "https://v.douyin.com/A-08_U/",
            ] {
                let added = rc.engine.call(
                    "/record/add",
                    Some(json!({
                        "url":url,"start":false,"interval":60,"resolution":"原画","format":"mp4"
                    })),
                )?;
                let id = added["items"][0]["id"].as_u64().ok_or("add failed")?;
                let b = Binding {
                    id,
                    url: url.into(),
                    armed: false,
                };
                let rows = rc.list_rows()?;
                let row = matching(&rows, &b).ok_or("missing room")?;
                assert!(!live(text(row, "status")));
                assert_eq!(
                    rc.engine.call(&format!("/record/status/{id}"), None)?["running"],
                    false
                );
                rc.engine.call(
                    "/record/edit",
                    Some(json!({"id":id,"interval":30,"resolution":"高清"})),
                )?;
                assert_eq!(matching(&rc.list_rows()?, &b).unwrap()["interval"], 30);
                rc.engine
                    .call("/record/delete", Some(json!({"id":id,"deleteFiles":false})))?;
                assert!(rc.list_rows()?.is_empty());
            }
            Ok(())
        })();
        rc.engine.stop();
        result.unwrap();
    }
    #[test]
    #[ignore = "requires a sealed loopback recording and a pinned release runtime"]
    fn douyin_sealed_import() {
        let install = PathBuf::from(std::env::var_os("AIXKOM_DY_INSTALL").unwrap());
        let dir = PathBuf::from(std::env::var_os("AIXKOM_DY_FIXTURE_ROOT").unwrap());
        let files: Vec<Value> =
            serde_json::from_slice(&fs::read(dir.join("files.json")).unwrap()).unwrap();
        let data = tempfile::tempdir().unwrap();
        let runtime = Runtime::with_manifest(data.path(), install, ResourceManifest::release());
        let host = runtime.enter(true).unwrap();
        let sync = || {
            library::sync(
                data.path(),
                &dir.join("videos"),
                &host,
                "sample",
                "测试直播",
                false,
                &files,
            )
            .unwrap()
        };
        let mut latest = sync();
        for _ in 0..100 {
            if latest["stage"] != "importing" {
                break;
            }
            thread::sleep(Duration::from_millis(300));
            latest = sync();
        }
        let repeated = sync();
        runtime.begin_shutdown().unwrap();
        assert_eq!(latest["stage"], "ready", "{latest}");
        assert_eq!(latest["count"], 1);
        assert_eq!(repeated, latest);
        assert!(latest["media_id"].is_string() && latest["project_id"].is_string());
        assert_eq!(host.service().projects().unwrap().len(), 1);
    }
}
