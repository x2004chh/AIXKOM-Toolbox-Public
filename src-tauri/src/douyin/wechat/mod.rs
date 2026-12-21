//! Opt-in, owner-only WeChat remote. No inbound port, shell, arbitrary IPC,
//! generic HTTP proxy or cross-account session reuse.
mod commands;
mod incoming;
mod login;
mod transport;

use super::{LiveclipInstance, Recorder, Reply, text};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, atomic::Ordering},
    thread,
    time::{Duration, Instant},
};
use transport::Failure;

const STORE_ERR: &str = "微信绑定读写失败，请在原 Windows 账户下检查磁盘或重新绑定。";
const NETWORK_ERR: &str = "暂时无法连接微信，请检查网络后重试。";
const EXPIRED: &str = "微信授权已过期，请重新扫码绑定。";

#[derive(Clone, Default, Serialize, Deserialize)]
struct Binding {
    version: u8,
    owner: String,
    bot: String,
    token: String,
    origin: String,
    cursor: String,
    enabled: bool,
    expired: bool,
    contacted: bool,
    seen: VecDeque<String>,
}

impl Binding {
    fn load(path: &Path) -> Result<Self, String> {
        let data = fs::read(path).map_err(|_| STORE_ERR)?;
        if data.len() > 1_048_576 {
            return Err(STORE_ERR.into());
        }
        let plain = crate::liveclip_ai::protect(&data, true).map_err(|_| STORE_ERR)?;
        let mut saved: Self = serde_json::from_slice(&plain).map_err(|_| STORE_ERR)?;
        saved.origin = transport::origin(&saved.origin).map_err(|_| STORE_ERR)?;
        if saved.version != 1
            || saved.owner.is_empty()
            || saved.bot.is_empty()
            || saved.token.is_empty()
        {
            return Err(STORE_ERR.into());
        }
        Ok(saved)
    }
    fn store(&self, path: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec(self).map_err(|_| STORE_ERR)?;
        let sealed = crate::liveclip_ai::protect(&bytes, false).map_err(|_| STORE_ERR)?;
        let root = path.parent().ok_or(STORE_ERR)?;
        fs::create_dir_all(root).map_err(|_| STORE_ERR)?;
        let mut tmp = tempfile::NamedTempFile::new_in(root).map_err(|_| STORE_ERR)?;
        tmp.write_all(&sealed).map_err(|_| STORE_ERR)?;
        tmp.as_file().sync_all().map_err(|_| STORE_ERR)?;
        tmp.persist(path).map_err(|_| STORE_ERR)?;
        Ok(())
    }
}

struct Pair {
    qr: String,
    handle: String,
    origin: String,
    deadline: Instant,
}

struct State {
    epoch: u64,
    since: i64,
    binding: Option<Binding>,
    qr: Option<Pair>,
    phase: &'static str,
    message: &'static str,
    locked: bool,
}
impl State {
    fn phase(&mut self, phase: &'static str, message: &'static str) {
        self.phase = phase;
        self.message = message;
    }
    fn summary(&self) -> Value {
        let mut public = json!({"phase":self.phase,"message":self.message,
            "enabled":!self.locked && self.binding.as_ref().is_some_and(|b|b.enabled && !b.expired),
            "bound":self.binding.is_some() || self.locked});
        if let Some(pair) = self.qr.as_ref()
            && matches!(self.phase, "waiting" | "scanned")
        {
            public["qr_content"] = json!(pair.qr);
        }
        public
    }
    fn invalidate(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.since = Utc::now().timestamp_millis();
        self.qr = None;
    }
    fn connection(&mut self) {
        if self.locked {
            self.phase("error", STORE_ERR)
        } else if let Some(b) = self.binding.as_ref() {
            if b.expired {
                self.phase("expired", EXPIRED)
            } else if !b.enabled {
                self.phase("disabled", "微信遥控已暂停，原有监控继续运行。")
            } else if b.contacted {
                self.phase("ready", "已绑定，只接收扫码微信本人的私聊指令。")
            } else {
                self.phase(
                    "needsMessage",
                    "绑定成功，请在微信里向 ClawBot 发送「菜单」。",
                )
            }
        } else {
            self.phase("disabled", "未绑定微信")
        }
    }
}

pub(super) struct Remote {
    file: PathBuf,
    state: Mutex<State>,
    window: Mutex<Option<login::Window>>,
    // Serializes local disable/unbind with command dispatch. Never held during a long poll.
    control: Mutex<()>,
}
impl Remote {
    pub(super) fn new(dir: &Path) -> Self {
        let file = dir.join("wechat-remote-v1.dpapi");
        let mut s = State {
            epoch: 1,
            since: Utc::now().timestamp_millis(),
            binding: None,
            qr: None,
            phase: "disabled",
            message: "未绑定微信",
            locked: false,
        };
        if file.is_file() {
            match Binding::load(&file) {
                Ok(b) => s.binding = Some(b),
                Err(_) => s.locked = true,
            }
            s.connection();
        }
        Self {
            file,
            state: Mutex::new(s),
            window: Mutex::new(None),
            control: Mutex::new(()),
        }
    }
    pub(super) fn configured(&self) -> bool {
        self.file.is_file()
    }
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
    pub(super) fn restore(&self, owner: &Arc<Recorder>, host: Arc<LiveclipInstance>) {
        let s = self.state();
        if s.binding.as_ref().is_some_and(|b| b.enabled && !b.expired) {
            start_listener(owner.clone(), host, s.epoch);
        }
    }
    pub(super) fn local(
        &self,
        owner: &Arc<Recorder>,
        host: Arc<LiveclipInstance>,
        action: &str,
        request: &Value,
    ) -> Reply {
        if action == "wechat_status" {
            return Ok(self.state().summary());
        }
        let _guard = self.control.lock().map_err(|_| STORE_ERR)?;
        let mut s = self.state();
        if s.locked && action != "wechat_unbind" {
            return Err(STORE_ERR.into());
        }
        match action {
            "wechat_bind" => {
                if s.binding.as_ref().is_some_and(|b| !b.expired) {
                    return Err("本机已有绑定。更换微信请先解除绑定。".into());
                }
                s.invalidate();
                s.phase("loading", "正在获取微信二维码…");
                begin_pair(owner.clone(), host, s.epoch, None);
            }
            "wechat_verify" if s.phase == "verify" && s.qr.is_some() => {
                let pin = text(request, "pin");
                if pin.is_empty() || pin.len() > 12 || !pin.bytes().all(|c| c.is_ascii_digit()) {
                    return Err("请输入微信显示的数字验证码。".into());
                }
                s.phase("loading", "正在确认微信绑定…");
                begin_pair(owner.clone(), host, s.epoch, Some(pin.to_owned()));
            }
            "wechat_cancel" => {
                if s.qr.is_some() || s.phase == "loading" {
                    s.invalidate();
                    s.connection();
                }
            }
            "wechat_unbind" => {
                if let Err(e) = fs::remove_file(&self.file)
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    return Err(STORE_ERR.into());
                }
                s.invalidate();
                s.binding = None;
                s.locked = false;
                s.connection();
            }
            "wechat_enable" | "wechat_disable" => {
                let mut b = s.binding.clone().ok_or("请先用本人微信扫码。")?;
                if b.expired {
                    return Err(EXPIRED.into());
                }
                let enable = action == "wechat_enable";
                if b.enabled != enable {
                    b.enabled = enable;
                    b.store(&self.file)?;
                    s.invalidate();
                    s.binding = Some(b);
                    s.connection();
                    if enable {
                        start_listener(owner.clone(), host, s.epoch)
                    }
                }
            }
            _ => return Err("操作已失效，请重新打开微信遥控。".into()),
        }
        let result = s.summary();
        drop(s);
        if matches!(action, "wechat_unbind" | "wechat_disable") {
            self.end_remote_login(owner)
        }
        Ok(result)
    }
}

fn alive(owner: &Recorder, epoch: u64) -> bool {
    !owner.closing.load(Ordering::Acquire) && owner.wechat.state().epoch == epoch
}

fn begin_pair(owner: Arc<Recorder>, host: Arc<LiveclipInstance>, epoch: u64, pin: Option<String>) {
    thread::spawn(move || {
        if let Err(message) = pair(&owner, host, epoch, pin) {
            let mut s = owner.wechat.state();
            if s.epoch == epoch {
                s.qr = None;
                s.phase(
                    if message == EXPIRED {
                        "expired"
                    } else {
                        "error"
                    },
                    message,
                );
            }
        }
    });
}

fn pair(
    owner: &Arc<Recorder>,
    host: Arc<LiveclipInstance>,
    epoch: u64,
    mut pin: Option<String>,
) -> Result<(), &'static str> {
    if pin.is_none() {
        let json = transport::qr().map_err(|_| NETWORK_ERR)?;
        let (qr, handle) = (text(&json, "qrcode_img_content"), text(&json, "qrcode"));
        if qr.is_empty() || qr.len() > 2000 || handle.is_empty() || handle.len() > 4096 {
            return Err("微信未返回有效二维码，请刷新后再试。");
        }
        let mut s = owner.wechat.state();
        if s.epoch != epoch {
            return Ok(());
        }
        s.qr = Some(Pair {
            qr: qr.into(),
            handle: handle.into(),
            origin: transport::origin("").map_err(|_| NETWORK_ERR)?,
            deadline: Instant::now() + Duration::from_secs(300),
        });
        s.phase("waiting", "请用本人微信扫码并确认。")
    }
    let mut failures = 0;
    while alive(owner, epoch) {
        let (handle, origin) = {
            let s = owner.wechat.state();
            if s.epoch != epoch || owner.closing.load(Ordering::Acquire) {
                return Ok(());
            }
            let q = s.qr.as_ref().ok_or(EXPIRED)?;
            if Instant::now() >= q.deadline {
                return Err(EXPIRED);
            }
            (q.handle.clone(), q.origin.clone())
        };
        let result = match transport::poll_qr(&handle, &origin, pin.as_deref().unwrap_or("")) {
            Ok(v) => v,
            Err(Failure::Timeout) => continue,
            Err(Failure::Expired) => return Err(EXPIRED),
            Err(_) if failures < 2 && pin.is_none() => {
                failures += 1;
                thread::sleep(Duration::from_millis(1200));
                continue;
            }
            Err(_) => return Err(NETWORK_ERR),
        };
        failures = 0;
        {
            let mut s = owner.wechat.state();
            if s.epoch != epoch || owner.closing.load(Ordering::Acquire) {
                return Ok(());
            }
            if s.qr.as_ref().is_none_or(|q| Instant::now() >= q.deadline) {
                return Err(EXPIRED);
            }
            match text(&result, "status") {
                "confirmed" => {
                    let binding = Binding {
                        version: 1,
                        token: text(&result, "bot_token").to_owned(),
                        owner: text(&result, "ilink_user_id").to_owned(),
                        bot: text(&result, "ilink_bot_id").to_owned(),
                        origin: transport::origin(text(&result, "baseurl"))
                            .map_err(|_| NETWORK_ERR)?,
                        enabled: true,
                        ..Default::default()
                    };
                    if binding.token.is_empty()
                        || binding.owner.is_empty()
                        || binding.bot.is_empty()
                    {
                        return Err("未能确认扫码者，未开启微信遥控。");
                    }
                    if s.binding
                        .as_ref()
                        .is_some_and(|old| old.owner != binding.owner)
                    {
                        return Err("扫码微信与原绑定不同。请先在电脑解除原绑定。");
                    }
                    binding.store(&owner.wechat.file).map_err(|_| STORE_ERR)?;
                    s.binding = Some(binding);
                    s.since = Utc::now().timestamp_millis();
                    s.qr = None;
                    s.connection();
                    start_listener(owner.clone(), host, epoch);
                    return Ok(());
                }
                "wait" => {}
                "scaned_but_redirect" | "scaned" | "scanned" => {
                    pin = None;
                    if text(&result, "status") == "scaned_but_redirect"
                        && !text(&result, "redirect_host").is_empty()
                    {
                        s.qr.as_mut().ok_or(EXPIRED)?.origin =
                            transport::origin(text(&result, "redirect_host"))
                                .map_err(|_| NETWORK_ERR)?;
                    }
                    s.phase("scanned", "已扫码，请在微信确认连接。")
                }
                "binded_redirect" => return Err("该微信已关联其他连接，请在微信中确认原绑定。"),
                "expired" | "verify_code_blocked" => return Err(EXPIRED),
                status if status.contains("need_verifycode") => {
                    s.phase(
                        "verify",
                        if pin.is_some() {
                            "验证码未通过，请核对后重试。"
                        } else {
                            "请输入手机微信显示的绑定验证码。"
                        },
                    );
                    return Ok(());
                }
                _ => return Err("无法确认微信扫码结果，请刷新后重试。"),
            }
        }
        thread::sleep(Duration::from_millis(650));
    }
    Ok(())
}

fn start_listener(owner: Arc<Recorder>, host: Arc<LiveclipInstance>, epoch: u64) {
    thread::spawn(move || {
        let mut conversation = commands::Conversation::default();
        let mut delay = 1;
        while alive(&owner, epoch) {
            let (binding, since) = {
                let s = owner.wechat.state();
                if epoch != s.epoch {
                    return;
                }
                let Some(b) = s.binding.as_ref().filter(|b| b.enabled && !b.expired) else {
                    return;
                };
                (b.clone(), s.since)
            };
            let updates = match transport::updates(&binding.origin, &binding.token, &binding.cursor)
            {
                Ok(reply) => reply,
                Err(Failure::Timeout) => json!({}),
                Err(Failure::Expired) => {
                    expire(&owner, epoch);
                    return;
                }
                Err(_) => {
                    {
                        let mut s = owner.wechat.state();
                        if epoch != s.epoch {
                            return;
                        }
                        s.phase(
                            "reconnecting",
                            "微信连接中断，正在重试。电脑上的直播监控不受影响。",
                        );
                    }
                    thread::sleep(Duration::from_secs(delay));
                    delay = (delay * 2).min(30);
                    continue;
                }
            };
            delay = 1;
            if !alive(&owner, epoch) {
                return;
            }
            let messages = updates["msgs"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            let mut delivery_failed = false;
            let mut answered = false;
            for raw in messages {
                let Some(msg) =
                    incoming::accept(&binding, raw, since, Utc::now().timestamp_millis())
                else {
                    continue;
                };
                let reply = {
                    let Ok(_guard) = owner.wechat.control.lock() else {
                        return;
                    };
                    if !alive(&owner, epoch) {
                        return;
                    }
                    // Commit the message ID *before* a mutation; in particular, an
                    // interrupted long poll must not start or pause a second time.
                    let mut s = owner.wechat.state();
                    let Some(b) = s.binding.as_mut() else { return };
                    if b.seen.contains(&msg.id) {
                        continue;
                    }
                    b.seen.push_back(msg.id);
                    if b.seen.len() > 2048 {
                        b.seen.pop_front();
                    }
                    b.contacted = true;
                    if b.store(&owner.wechat.file).is_err() {
                        s.locked = true;
                        s.phase("error", STORE_ERR);
                        return;
                    }
                    s.connection();
                    drop(s);
                    // A queued message in this same batch cannot have seen a
                    // newly issued room list, confirmation or login prompt.
                    if answered && needs_prior_prompt(msg.body) {
                        "请先核对刚收到的回复，再单独发送这条指令。本次未操作。".into()
                    } else if let Some(answer) = owner.wechat.login_command(&owner, msg.body) {
                        conversation.cancel_pending();
                        answer
                    } else {
                        conversation.reply(&owner, &host, msg.body)
                    }
                };
                if !alive(&owner, epoch) {
                    return;
                }
                if reply.is_empty() {
                    continue;
                }
                let id = format!("aix-{}", uuid::Uuid::new_v4().simple());
                let result = transport::send(
                    &binding.origin,
                    &binding.token,
                    &binding.owner,
                    msg.context,
                    &reply,
                    &id,
                );
                if result == Err(Failure::Expired) {
                    expire(&owner, epoch);
                    return;
                }
                if result.is_err() {
                    conversation = commands::Conversation::default();
                    delivery_failed = true;
                }
                answered = true;
            }
            {
                let mut s = owner.wechat.state();
                if s.epoch != epoch || owner.closing.load(Ordering::Acquire) {
                    return;
                }
                let Some(b) = s.binding.as_mut() else { return };
                let cursor = text(&updates, "get_updates_buf");
                if !cursor.is_empty() && cursor.len() <= 256 * 1024 && b.cursor != cursor {
                    b.cursor = cursor.into();
                    if b.store(&owner.wechat.file).is_err() {
                        s.locked = true;
                        s.phase("error", STORE_ERR);
                        return;
                    }
                }
                if delivery_failed {
                    s.phase(
                        "reconnecting",
                        "微信未确认收到上条回复。请发「查看录制」核对实际状态。",
                    );
                } else if s.phase == "reconnecting" || !messages.is_empty() {
                    s.connection()
                }
            }
            if messages.is_empty() {
                thread::sleep(Duration::from_millis(350))
            }
        }
    });
}

fn needs_prior_prompt(body: &str) -> bool {
    matches!(
        body,
        "确认" | "已完成登录" | "已登录" | "我已登录" | "保存登录"
    ) || body.starts_with("启动")
        || body.starts_with("暂停")
}

fn expire(owner: &Recorder, epoch: u64) {
    let Ok(_guard) = owner.wechat.control.lock() else {
        return;
    };
    let mut s = owner.wechat.state();
    if s.epoch != epoch || owner.closing.load(Ordering::Acquire) {
        return;
    }
    if let Some(b) = s.binding.as_mut() {
        b.expired = true;
        b.enabled = false;
        if b.store(&owner.wechat.file).is_err() {
            s.locked = true
        }
    }
    s.invalidate();
    s.connection();
    drop(s);
    owner.wechat.end_remote_login(owner);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_poll_cannot_confirm_or_act_on_new_numbering() {
        for command in ["确认", "暂停 1", "启动全部", "启动2", "已完成登录"] {
            assert!(needs_prior_prompt(command))
        }
        assert!(!needs_prior_prompt("查看录制"));
        assert!(!needs_prior_prompt("取消登录"));
    }

    #[test]
    fn secrets_stay_in_the_windows_vault_and_resume_for_the_same_owner() {
        let dir = tempfile::tempdir().unwrap();
        let remote = Remote::new(dir.path());
        let saved = Binding {
            version: 1,
            token: "synthetic-secret-137".into(),
            owner: "synthetic-owner".into(),
            bot: "synthetic-bot".into(),
            cursor: "synthetic-cursor".into(),
            origin: "https://ilinkai.weixin.qq.com".into(),
            enabled: true,
            ..Default::default()
        };
        saved.store(&remote.file).unwrap();
        let bytes = std::fs::read(&remote.file).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("synthetic-"));
        let other = Remote::new(dir.path());
        let s = other.state();
        assert_eq!(s.phase, "needsMessage");
        assert!(!s.summary().to_string().contains("synthetic-"));
        assert_eq!(s.binding.as_ref().unwrap().cursor, saved.cursor);
        drop(s);
        std::fs::write(&remote.file, b"invalid").unwrap();
        let broken = Remote::new(dir.path());
        assert!(broken.state().locked);
        assert!(broken.state().binding.is_none());
    }

    #[test]
    fn only_a_pending_qr_is_visible_and_stale_epochs_are_invalidated() {
        let dir = tempfile::tempdir().unwrap();
        let remote = Remote::new(dir.path());
        let mut s = remote.state();
        assert_eq!(s.summary()["enabled"], false);
        s.phase("waiting", "wait");
        s.qr = Some(Pair {
            qr: "image".into(),
            handle: "never-send-handle".into(),
            origin: String::new(),
            deadline: Instant::now() + Duration::from_secs(300),
        });
        assert_eq!(s.summary()["qr_content"], "image");
        assert!(!s.summary().to_string().contains("never-send-handle"));
        let before = s.epoch;
        s.invalidate();
        s.connection();
        assert!(s.summary()["qr_content"].is_null());
        assert_ne!(s.epoch, before);
    }

    #[test]
    fn no_remote_window_means_no_login_changes() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Recorder::new(dir.path(), dir.path());
        let remote = &owner.wechat;
        assert!(remote.login_command(&owner, "login_finish").is_none());
        for command in ["已完成登录", "取消登录"] {
            assert!(
                remote
                    .login_command(&owner, command)
                    .unwrap()
                    .contains("没有由微信打开")
            );
        }
        assert!(!owner.engine.running());
    }
}
