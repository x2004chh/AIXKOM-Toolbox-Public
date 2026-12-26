//! The only destination is the locally paired owner. The private reply context,
//! event queue and preferences live inside the existing Windows-protected binding.
use super::{
    Binding, Failure, LiveclipInstance, Recorder, Remote, STORE_ERR, State, alive, jobs, text,
    transport, watch,
};
use chrono::{Local, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, atomic::Ordering},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Alerts {
    pub(super) enabled: bool,
    context: String,
    publish_after:i64,
    publish_since:i64,
    shop_incidents: Vec<String>,
    queued: VecDeque<(i64, String)>,
    uncertain: VecDeque<(i64,String)>,
    last_sent: i64,
    last_event: String,
    failed: bool,
    retry_at: i64,
    recent: VecDeque<(i64, String)>,
}
impl Default for Alerts {
    fn default() -> Self {
        Self {
            enabled: true,
            context: String::new(),
            publish_after:0,
            publish_since:Utc::now().timestamp(),
            shop_incidents: vec![],
            queued: VecDeque::new(),
            uncertain: VecDeque::new(),
            last_sent: 0,
            last_event: String::new(),
            failed: false,
            retry_at: 0,
            recent: VecDeque::new(),
        }
    }
}
impl Alerts {
    pub(super) fn contact(&mut self, context: &str) {
        self.context = context.to_owned();
        self.uncertain.append(&mut self.queued);
        self.queued=std::mem::take(&mut self.uncertain);
        self.failed = false;
        self.retry_at = 0;
    }
    fn toggle(&mut self, enabled: bool) {
        if enabled != self.enabled {
            self.enabled = enabled;
            self.publish_since=Utc::now().timestamp();
            self.queued.clear();
            self.uncertain.clear();
            self.recent.clear();
            self.failed = false;
            self.retry_at = 0;
        }
    }
    fn add(&mut self, now: i64, line: String) {
        // Cap all persistent state even if WeChat is unavailable for days.
        if self.failed && self.retry_at==0 && self.uncertain.is_empty() {
            self.uncertain=std::mem::take(&mut self.queued);
        }
        if line.is_empty() || line.contains(['\r', '\n']) {
            return;
        }
        let line: String = line.chars().take(130).collect();
        self.recent.retain(|(t, _)| *t <= now && now - *t < 300);
        if self.recent.iter().any(|(_, s)| s == &line) && self.last_event == line {
            return;
        }
        if self.recent.len() >= 48 {
            self.recent.pop_front();
        }
        self.recent.push_back((now, line.clone()));
        self.last_event = line.clone();
        if self.queued.len() >= 32 {
            self.queued.pop_front();
        }
        self.queued.push_back((now, line));
    }
    fn publications(&mut self,items:Vec<(i64,i64,String)>)->bool{
        let before=self.publish_after;
        for (seq,at,line) in items{
            if !self.enabled||self.queued.len()+self.uncertain.len()>=32{break}
            if seq<=self.publish_after || at<self.publish_since{continue}
            if line.starts_with("【一键发布汇总】") && line.len()<=1800 {
                // The durable sequence number is the deduplication key. Keep
                // all accounts and line breaks, and deliver separately.
                self.last_event=line.lines().next().unwrap_or_default().to_owned();
                self.queued.push_back((at,line));
            }else{
                self.add(at,line);
            }
            self.publish_after=seq;
        }
        self.publish_after!=before
    }
    fn merchant_events(&mut self, now: i64, events: Vec<(String, String)>) -> bool {
        let mut current = Vec::new();
        for (id, line) in events {
            if !self.shop_incidents.contains(&id) {
                self.add(now, line);
            }
            current.push(id);
        }
        if self.shop_incidents == current {
            return false;
        }
        self.shop_incidents = current;
        true
    }
    fn batch(&self, now: i64) -> Option<(String, usize)> {
        if !self.enabled
            || self.context.is_empty()
            || self.queued.is_empty()
            || (self.failed && self.retry_at == 0 && self.uncertain.is_empty())
            || self.retry_at > now
        {
            return None;
        }
        let mut body = String::from("【工具箱 · 发布与提醒】");
        let mut count = 0;
        for (at, line) in self.queued.iter().take(8) {
            if line.starts_with("【一键发布汇总】"){
                if count==0{return Some((line.clone(),1))}
                break
            }
            let time = chrono::DateTime::from_timestamp(*at, 0)?.with_timezone(&Local);
            let detail = format!("\n{}  {line}", time.format("%m-%d %H:%M"));
            if body.len() + detail.len() > 1800 {
                break;
            }
            body.push_str(&detail);
            count += 1;
        }
        Some((body, count))
    }
    fn finish(&mut self, now: i64, n: usize, result: Result<(), Failure>) {
        if result.is_ok() {
            self.queued.drain(..n.min(self.queued.len()));
            self.last_sent = now;
            self.failed = false;
            let summary=self.queued.front().is_some_and(|(_,s)|s.starts_with("【一键发布汇总】"));
            self.retry_at = now + if summary{6}else{45};
        } else {
            // Unknown receipt: wait for owner contact before presenting a digest again.
            self.failed = true;
            self.retry_at = if result == Err(Failure::NotConnected) {
                now + 90
            } else {
                self.uncertain.extend(self.queued.drain(..n.min(self.queued.len())));
                while self.uncertain.len()>32 {self.uncertain.pop_front();}
                now + 45
            };
        }
    }
    pub(super) fn summary(&self, active: bool, sending: bool) -> Value {
        let (phase, msg) = if !self.enabled {
            ("off", "不会主动发微信，仍可使用遥控指令。")
        } else if !active {
            ("paused", "微信遥控恢复后继续提醒。")
        } else if sending {
            ("sending", "正在向绑定微信提交提醒。")
        } else if self.failed && self.retry_at != 0 && self.uncertain.is_empty() {
            ("failed", "微信连接失败，提醒已保留，稍后自动重试。")
        } else if self.failed || !self.uncertain.is_empty() {
            (
                "failed",
                "微信未确认接收。请私聊发「菜单」刷新会话，待发记录将合并补发。",
            )
        } else if self.context.is_empty() {
            (
                "waiting",
                "请在本人微信给 ClawBot 发「菜单」，激活主动提醒。",
            )
        } else {
            (
                "ready",
                "发布结果、异常和恢复只通知绑定微信。会话失效时请发「菜单」刷新。",
            )
        };
        json!({"enabled":self.enabled,"phase":phase,"message":msg,
            "pending":self.queued.len()+self.uncertain.len(),"oldest":self.queued.iter().chain(&self.uncertain).map(|(t,_)|t).min(),"last_sent_at":self.last_sent,"last_event":self.last_event})
    }
}

impl Remote {
    pub(super) fn set_alerts(&self, s: &mut State, enabled: bool) -> Result<(), String> {
        let mut b = s
            .binding
            .clone()
            .filter(|b| b.enabled && !b.expired)
            .ok_or("请先恢复微信遥控。")?;
        if b.alerts.enabled != enabled {
            b.alerts.toggle(enabled);
            b.store(&self.file)?;
            s.binding = Some(b);
            s.alert_epoch = s.alert_epoch.wrapping_add(1);
            s.sending_alert = false;
        }
        Ok(())
    }
    #[cfg(test)]
    pub(super) fn alert_command(&self,input:&str)->Option<String>{self.alert_if_current(input,None)}
    pub(super) fn alert_if_current(&self, input: &str,epoch:Option<u64>) -> Option<String> {
        let enabled = match input {
            "开启提醒" | "打开提醒" | "开启异常提醒" => Some(true),
            "关闭提醒" | "关闭异常提醒" => Some(false),
            "6" | "提醒状态" | "异常提醒" => None,
            _ => return None,
        };
        let mut s = self.state();
        if epoch.is_some_and(|e|s.epoch!=e||s.locked||s.binding.as_ref().is_none_or(|b|!b.enabled||b.expired)){return Some("授权已撤销".into());}
        if let Some(v) = enabled
            && self.set_alerts(&mut s, v).is_err()
        {
            return Some("未能保存提醒设置，请在电脑上检查微信遥控。".into());
        }
        let a = &s.binding.as_ref()?.alerts;
        let summary = a.summary(true, s.sending_alert);
        let mut answer = format!(
            "异常提醒已{}，待发 {} 条。\n{}",
            if a.enabled { "开启" } else { "关闭" },
            a.queued.len()+a.uncertain.len(),
            text(&summary, "message")
        );
        if !a.last_event.is_empty() {
            answer.push_str(&format!("\n最近动态 · {}", a.last_event))
        }
        Some(answer)
    }
}

#[derive(Default)]
struct LoginHealth {
    pending: Option<&'static str>,
    active: Option<&'static str>,
}
impl LoginHealth {
    fn observe(&mut self, status: &str) -> Option<String> {
        let (kind, warning) = match status {
            "expired" => (
                "expired",
                "抖音登录已失效，请发「重新登录抖音」并在电脑上验证。",
            ),
            "missing" => (
                "missing",
                "未检测到已保存的抖音登录，请发「登录状态」核对。",
            ),
            "verification" => (
                "verification",
                "抖音要求安全验证，暂时无法确认登录，请在电脑上检查。",
            ),
            "valid" => {
                self.pending = None;
                return self
                    .active
                    .take()
                    .map(|_| "抖音登录已恢复，在线核验通过。".to_owned());
            }
            _ => {
                self.pending = None;
                return None;
            }
        };
        if self.active == Some(kind) {
            self.pending = None;
            return None;
        }
        if self.pending != Some(kind) {
            self.pending = Some(kind);
            return None;
        }
        self.pending = None;
        self.active = Some(kind);
        Some(warning.into())
    }
}

fn current(s: &State, epoch: u64) -> bool {
    s.epoch == epoch
        && !s.locked
        && s.binding
            .as_ref()
            .is_some_and(|b| b.enabled && !b.expired && b.alerts.enabled)
}

fn commit(s: &mut State, remote: &Remote, b: Binding) -> bool {
    if b.store(&remote.file).is_err() {
        s.locked = true;
        s.phase("error", STORE_ERR);
        return false;
    }
    s.binding = Some(b);
    true
}

// Sender and sampling do not take any of the recording or command execution locks.
fn push(
    owner: &Recorder,
    epoch: u64,
    generation: u64,
    events: Vec<String>,
    shops: Option<Vec<(String, String)>>,
) {
    let remote = &owner.wechat;
    let now = Utc::now().timestamp();
    let cursor=remote.state().binding.as_ref().map(|b|(b.alerts.publish_after,b.alerts.publish_since));
    let notices=cursor.and_then(|(after,since)|crate::douyin_publish::remote::events(owner.root.parent()?,after,since).ok()).unwrap_or_default();
    let (dest, body, n) = {
        let mut s = remote.state();
        if !current(&s, epoch)
            || s.alert_epoch != generation
            || owner.closing.load(Ordering::Acquire)
        {
            return;
        }
        let Some(mut b) = s.binding.clone() else {
            return;
        };
        let mut changed = shops.is_some_and(|v| b.alerts.merchant_events(now, v));
        changed |= b.alerts.publications(notices);
        if changed || !events.is_empty() {
            for line in events {
                b.alerts.add(now, line);
            }
            if !commit(&mut s, remote, b.clone()) {
                return;
            }
        }
        // Only a fresh private owner message supplies a conversation for delivery.
        if !b.contacted || s.sending_alert || (s.phase == "reconnecting" && !s.unconfirmed) {
            return;
        }
        let Some((body, n)) = b.alerts.batch(now) else {
            return;
        };
        s.sending_alert = true;
        (b, body, n)
    };
    let id = format!("aix-alert-{}", uuid::Uuid::new_v4().simple());
    let result = transport::send(
        &dest.origin,
        &dest.token,
        &dest.owner,
        &dest.alerts.context,
        &body,
        &id,
    );
    let mut s = remote.state();
    if s.epoch != epoch || s.alert_epoch != generation {
        return;
    }
    s.sending_alert = false;
    if !current(&s, epoch) {
        return;
    }
    let Some(mut b) = s.binding.clone() else {
        return;
    };
    b.alerts.finish(Utc::now().timestamp(), n, result);
    if result.is_err() && b.alerts.context != dest.alerts.context {
        let ctx=b.alerts.context.clone();b.alerts.contact(&ctx);
    }
    // A stale context or denied push must never deactivate an otherwise working listener.
    commit(&mut s, remote, b);
}

pub(super) fn start(owner: Arc<Recorder>, host: Arc<LiveclipInstance>, epoch: u64) {
    thread::spawn(move || {
        let mut generation = None;
        let mut rooms = watch::Watch::default();
        let mut jobs = jobs::JobWatch::default();
        let mut health = LoginHealth::default();
        let mut since = Utc::now().timestamp_millis();
        let mut next_jobs = Instant::now();
        let mut verify = Instant::now() + Duration::from_secs(90);
        while alive(&owner, epoch) {
            let settings = {
                let s = owner.wechat.state();
                current(&s, epoch).then_some(s.alert_epoch)
            };
            if let Some(g) = settings {
                if generation != Some(g) {
                    generation = Some(g);
                    rooms = watch::Watch::default();
                    jobs = jobs::JobWatch::default();
                    health = LoginHealth::default();
                    since = Utc::now().timestamp_millis();
                    next_jobs = Instant::now();
                    verify = Instant::now() + Duration::from_secs(90);
                }
                let mut events = rooms.poll(&owner);
                let mut shops = None;
                if next_jobs <= Instant::now() {
                    shops = owner
                        .root
                        .parent()
                        .and_then(|root| crate::douyin_publish::stock::expired_shops(root).ok());
                    next_jobs = Instant::now() + Duration::from_secs(30);
                    events.extend(jobs.poll(&host, since));
                }
                push(&owner, epoch, g, events, shops);
                if verify <= Instant::now()
                    && owner.active()
                    && owner.wechat.window.try_lock().is_ok_and(|w| w.is_none())
                    && {
                        let snap = owner.snapshot();
                        snap.ready
                            && snap.issue.is_empty()
                            && !snap.rows.iter().any(|r| {
                                matches!(
                                    text(r, "status"),
                                    "resolving" | "connecting" | "reconnecting"
                                )
                            })
                    }
                    && alive(&owner, epoch)
                {
                    let check = owner.verify_login();
                    let status = check.as_ref().map(|v| text(v, "status")).unwrap_or("");
                    let event = health.observe(status);
                    let interval = if health.pending.is_some() {
                        90
                    } else if health.active.is_some() {
                        300
                    } else if status == "valid" {
                        1800
                    } else {
                        600
                    };
                    verify = Instant::now() + Duration::from_secs(interval);
                    if let Some(line) = event {
                        push(&owner, epoch, g, vec![line], None);
                    }
                }
            }
            thread::sleep(Duration::from_secs(6));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn upgrade_from_previous_binding_waits_for_owner_and_keeps_private_fields_private() {
        let b:Binding=serde_json::from_value(json!({"version":1,"owner":"owner","bot":"test","token":"old","origin":"","cursor":"","enabled":true,"expired":false,"contacted":true,"seen":[]})).unwrap();
        let mut a = b.alerts;
        assert_eq!(a.summary(true, false)["phase"], "waiting");
        a.add(3000, "失效".into());
        assert!(a.batch(3010).is_none());
        a.contact("secret-context");
        assert!(
            !a.summary(true, false)
                .to_string()
                .contains("secret-context")
        );
        assert_eq!(a.summary(false, false)["phase"], "paused");
        assert_eq!(a.batch(3010).unwrap().1, 1);
        a.toggle(false);
        assert!(a.queued.is_empty());
    }

    #[test]
    fn failures_remain_pending_until_ack_without_duplicate_flood() {
        let mut a = Alerts::default();
        a.contact("a");
        for _ in 0..30 {
            a.add(3000, "同一告警".into());
        }
        a.add(3010, "已恢复".into());
        assert_eq!(a.batch(3012).unwrap().1, 2);
        a.finish(3012, 2, Err(Failure::NotConnected));
        assert!(a.batch(3101).is_none());
        assert!(a.batch(3102).is_some());
        a.finish(3102, 2, Err(Failure::Timeout));
        assert!(a.batch(8000).is_none());
        a.add(8000,"另一个事件".into());
        let (body,n)=a.batch(8000).unwrap();
        assert!(body.contains("另一个事件") && !body.contains("同一告警"));
        a.finish(8000,n,Ok(()));
        assert_eq!(a.summary(true,false)["pending"],2);
        let mut a: Alerts = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
        a.contact("b");
        assert_eq!(a.batch(8001).unwrap().1, 2);
        a.finish(8001, 2, Ok(()));
        assert!(a.queued.is_empty());
        assert_eq!(a.last_sent, 8001);
    }
    #[test]
    fn login_check_needs_two_positive_failures_and_never_assumes_recovery() {
        let mut h = LoginHealth::default();
        for status in ["expired", "busy", "expired", "unknown", "valid", "expired"] {
            assert_eq!(h.observe(status), None)
        }
        assert!(h.observe("expired").unwrap().contains("失效"));
        for status in ["expired", "unknown", "busy"] {
            assert!(h.observe(status).is_none())
        }
        assert!(h.observe("valid").unwrap().contains("恢复"));
        assert!(h.observe("valid").is_none());
    }
    #[test]
    fn merchant_alert_only_once_across_retries_and_restart() {
        let mut a = Alerts::default();
        a.contact("owner-session");
        let item = vec![("event1".to_string(), "抖店登录已过期".to_string())];
        assert!(a.merchant_events(10, item.clone()));
        assert!(a.batch(10).unwrap().0.contains("抖店登录已过期"));
        a.finish(10, 1, Ok(()));
        let mut b: Alerts = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
        assert!(!b.merchant_events(4000, item));
        assert!(b.batch(4000).is_none());
        assert!(b.merchant_events(5000, vec![]));
        assert!(b.merchant_events(6000, vec![("event2".into(), "抖店登录已过期".into())]));
        assert_eq!(b.batch(6000).unwrap().1, 1);
    }
    #[test]
    fn backlog_is_bounded_and_delivered_in_small_batches() {
        let mut a = Alerts::default();
        a.contact("current");
        for i in 0..90 {
            a.add(3000, format!("房间{i}{}", "甲".repeat(120)))
        }
        assert_eq!(a.queued.len(), 32);
        let (body, count) = a.batch(3000).unwrap();
        assert!(body.len() <= 1800 && count > 0 && count <= 8);
        a.finish(3000, count, Ok(()));
        assert!(a.batch(3010).is_none());
        assert_eq!(a.queued.len(), 32 - count);
    }
}

#[test]
fn publication_cursor_and_failed_queue_survive_restart(){
    let now=Utc::now().timestamp();
    let mut a=Alerts{publish_since:now,..Default::default()};
    a.contact("context");
    let batch=||vec![(1,now-1,"之前的绑定".into()),(2,now,"定时成功".into()),(3,now,"发布失败".into())];
    assert!(a.publications(batch()));
    assert_eq!(a.queued.len(),2);
    let mut restored:Alerts=serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
    assert!(!restored.publications(batch()));
    let (text,n)=restored.batch(now).unwrap();
    assert_eq!(n,2);
    assert!(!text.contains("之前的绑定"));
    restored.finish(now,n,Ok(()));
    assert!(!restored.publications(batch()));
    assert!(restored.queued.is_empty());
    restored.toggle(false);
    assert!(!restored.publications(vec![(4,now,"禁用".into())]));
}

#[test]
fn report_is_a_separate_message_after_row_results(){
    let now=Utc::now().timestamp();
    let mut a=Alerts{publish_since:now,..Default::default()};
    a.contact("fake");
    let report=format!("【一键发布汇总】第 9 批\n{}","甲账号 · 失败 1\n乙账号 · 跨天续交 2\n".repeat(8));
    assert!(a.publications(vec![(1,now,"定时成功".into()),(2,now,report.clone()),(3,now,"下个批次".into())]));
    let (first,n)=a.batch(now).unwrap();
    assert_eq!(n,1);
    assert!(!first.contains("一键发布汇总"));
    a.finish(now,n,Ok(()));
    let mut restarted:Alerts=serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
    assert_eq!(restarted.batch(now+6),Some((report,1)));
    restarted.finish(now+6,1,Ok(()));
    assert_eq!(restarted.queued.len(),1);
    assert!(restarted.batch(now+60).unwrap().0.contains("下个批次"));
}
