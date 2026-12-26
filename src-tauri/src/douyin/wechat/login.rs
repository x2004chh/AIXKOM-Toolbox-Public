//! WeChat is a remote for the local official login UI. Account secrets, QR images
//! and the login window identifier never leave the PC.
use super::{Recorder, Remote, Reply, text};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub(super) fn status_query(input: &str) -> bool {
    matches!(
        input.trim().trim_end_matches(['？', '?']).trim_end(),
        "5" | "登录状态"
            | "抖音登录状态"
            | "查看登录状态"
            | "查看抖音登录状态"
            | "检查登录"
            | "检查抖音登录"
            | "登录过期了吗"
            | "抖音登录过期了吗"
            | "抖音登录是否过期"
            | "抖音是否过期"
            | "抖音过期了吗"
    )
}

// No exception text, identity or other recorder fields may reach chat.
pub(super) fn verification_reply(result: Option<&Value>) -> String {
    let status = result.and_then(|v| v["status"].as_str()).unwrap_or("");
    let summary = match status {
        "valid" => "抖音登录有效，已在线核验。无需重新登录。",
        "expired" => {
            "抖音登录已失效或过期，抖音要求重新登录。发「重新登录抖音」在电脑上打开官方窗口。"
        }
        "missing" => "工具箱尚未保存抖音登录。发「登录抖音」在电脑上打开官方窗口。",
        "verification" => {
            "抖音要求安全验证，暂时无法判断是否过期。原登录已保留，请本人在电脑上完成验证。"
        }
        "busy" => "正在核验抖音登录，请稍后再发「登录状态」。",
        _ => "暂时无法确认抖音登录是否过期。原登录已保留，请检查网络后再发「登录状态」。",
    };
    format!(
        "{summary}\n查询时间 {}",
        chrono::Local::now().format("%m-%d %H:%M:%S")
    )
}

pub(super) enum Window {
    Local(String, u32),
    Remote {
        id: String,
        pid: u32,
        expires: Instant,
    },
}

impl Window {
    fn id(&self) -> &str {
        match self {
            Self::Local(id, _) | Self::Remote { id, .. } => id,
        }
    }
    fn remote(&self) -> bool {
        matches!(self, Self::Remote { .. })
    }
    fn pid(&self) -> u32 {
        match self {
            Self::Local(_, pid) | Self::Remote { pid, .. } => *pid,
        }
    }
}

fn still_waiting(owner: &Recorder, session: &mut Option<Window>) -> Result<bool, String> {
    let Some(window) = session else {
        return Ok(false);
    };
    if owner.engine.process_id() != Some(window.pid()) {
        *session = None;
        return Ok(false);
    }
    let result = owner.login("login_status", &json!({"session_id":window.id()}))?;
    if text(&result, "status") == "waiting" {
        return Ok(true);
    }
    *session = None;
    Ok(false)
}

impl Remote {
    pub(crate) fn local_login(&self, owner: &Recorder, action: &str, request: &Value) -> Reply {
        let mut guard = self.window.lock().map_err(|_| "暂时无法使用登录窗口")?;
        if guard.as_ref().is_some_and(Window::remote) && still_waiting(owner, &mut guard)? {
            return Err("微信已打开登录窗口，请在微信发送「已完成登录」或「取消登录」。".into());
        }
        if action != "login_open"
            && !guard
                .as_ref()
                .is_some_and(|w| w.id() == text(request, "session_id"))
        {
            return Err("登录窗口已失效，请重新打开".into());
        }
        let reply = owner.login(action, request)?;
        if text(&reply, "status") == "waiting" {
            *guard = Some(Window::Local(
                text(&reply, "session_id").to_owned(),
                owner.engine.process_id().ok_or("登录服务已关闭")?,
            ));
        } else {
            *guard = None;
        }
        Ok(reply)
    }

    pub(crate) fn expire_login(&self, owner: &Recorder) {
        let Ok(mut lock) = self.window.try_lock() else {
            return;
        };
        if let Some(Window::Remote { id, expires, pid }) = lock.as_ref()
            && Instant::now() >= *expires
            && (owner.engine.process_id() != Some(*pid)
                || owner
                    .login("login_cancel", &json!({"session_id":id}))
                    .is_ok())
        {
            *lock = None;
        }
    }

    pub(super) fn end_remote_login(&self, owner: &Recorder) {
        if let Ok(mut lock) = self.window.lock()
            && let Some(Window::Remote { expires, .. }) = lock.as_mut()
        {
            *expires = Instant::now();
        }
        // Keep the expired session ID on transient failure so the monitor loop
        // can retry cleanup. Never close a window opened directly on the PC.
        self.expire_login(owner);
    }

    #[cfg(test)]
    pub(super) fn login_command(&self, owner:&Recorder,input:&str)->Option<String>{
        self.login_if_current(owner,input,None)
    }
    pub(super) fn login_if_current(&self, owner: &Recorder, input: &str, epoch:Option<u64>) -> Option<String> {
        let cmd = match input {
            s if status_query(s) => "status",
            "登录抖音" | "抖音登录" => "open",
            "重新登录抖音" | "重新登录" => "again",
            "已完成登录" | "已登录" | "我已登录" | "保存登录" => "finish",
            "取消登录" => "cancel",
            _ => return None,
        };
        Some(self.run_login(owner, cmd,epoch).unwrap_or_else(|_| {
            "暂时无法操作电脑上的抖音登录窗口。请检查工具箱是否正在运行，稍后再发「登录状态」。"
                .into()
        }))
    }

    fn run_login(&self, owner: &Recorder, cmd: &str,epoch:Option<u64>) -> Result<String, String> {
        let valid=||if epoch.is_none_or(|e|self.authorized(e)&&super::alive(owner,e)){Ok(())}else{Err("授权已撤销".to_owned())};
        let mut guard = self.window.lock().map_err(|_| "登录窗口正忙")?;
        valid()?;
        let active = still_waiting(owner, &mut guard)?;
        if active && guard.as_ref().is_some_and(|w| !w.remote()) {
            return Ok(
                "电脑上已有手动打开的登录窗口，请在电脑上完成或取消。本次微信操作未改动它。".into(),
            );
        }
        if cmd == "finish" || cmd == "cancel" {
            let Some(Window::Remote { id, expires, .. }) = guard.as_ref() else {
                return Ok(
                    "没有由微信打开的待确认窗口。发送「登录状态」可查看工具箱的保存状态。".into(),
                );
            };
            valid()?;
            let cancel = cmd == "cancel" || Instant::now() >= *expires;
            let result = owner.login(
                if cancel {
                    "login_cancel"
                } else {
                    "login_finish"
                },
                &json!({"session_id":id}),
            )?;
            if !cancel && text(&result, "status") == "waiting" {
                return Ok("尚未确认登录。请先在电脑的抖音官方窗口完成扫码或验证，再发「已完成登录」。请勿在微信发送验证码。".into());
            }
            *guard = None;
            return Ok(if !cancel && result["logged_in"] == true {
                "工具箱已保存当前抖音登录状态。下次监控将检查实际可用画质，发送「查看录制」查看。"
            } else {
                "本次登录已取消或超时，之前保存的登录信息未清除。"
            }
            .into());
        }
        if active {
            return Ok("已打开电脑上的抖音官方窗口。请在窗口完成登录后发「已完成登录」，或发「取消登录」。".into());
        }
        if cmd == "status" {
            drop(guard);
            let result = owner.verify_login();
            return Ok(verification_reply(result.as_ref()));
        }
        let saved = owner.engine.call("/studio/login/state", None)?["loggedIn"] == true;
        if cmd == "open" && saved {
            return Ok("已保存抖音登录。发「登录状态」在线检查是否过期，需要重新登录时发「重新登录抖音」。".into());
        }
        valid()?;
        let result = owner.login("login_open", &json!({}))?;
        let id = text(&result, "session_id");
        if id.len() != 32
            || !id.bytes().all(|b| b.is_ascii_hexdigit())
            || text(&result, "status") != "waiting"
        {
            return Err("未打开登录窗口".into());
        }
        *guard = Some(Window::Remote {
            id: id.to_owned(),
            pid: owner.engine.process_id().ok_or("登录服务已关闭")?,
            expires: Instant::now() + Duration::from_secs(300),
        });
        Ok("已在电脑打开抖音官方窗口。请本人扫码或验证，5 分钟内回复「已完成登录」。发「取消登录」可提前关闭。期间开播检查可能暂缓。请勿向微信发送验证码或密码。".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_cannot_trigger_login_or_other_commands() {
        for s in [
            "登录状态",
            " 抖音登录状态 ",
            "抖音登录过期了吗？",
            "查看抖音登录状态",
        ] {
            assert!(status_query(s));
        }
        for s in [
            "登录抖音",
            "重新登录抖音",
            "取消登录",
            "登录状态\n暂停全部",
            "已完成登录",
        ] {
            assert!(!status_query(s));
        }
    }

    #[test]
    fn only_whitelisted_statuses_can_report_valid_or_expired() {
        for (status, expected) in [
            ("valid", "登录有效"),
            ("expired", "要求重新登录"),
            ("missing", "尚未保存"),
            ("verification", "要求安全验证"),
            ("busy", "正在核验"),
            ("ready", "暂时无法确认"),
            ("secret", "暂时无法确认"),
        ] {
            let reply = verification_reply(Some(
                &json!({"status":status, "loggedIn":true, "message":"secret"}),
            ));
            assert!(
                reply.contains(expected) && reply.contains("查询时间") && !reply.contains("secret")
            );
            assert_eq!(reply.contains("登录有效"), status == "valid");
            assert_eq!(reply.contains("登录已失效"), status == "expired");
        }
        assert!(verification_reply(None).contains("暂时无法确认"));
    }
}
