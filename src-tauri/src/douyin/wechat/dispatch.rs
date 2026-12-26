//! A single long poll per binding. Keep receiving while an owner command is
//! running. Execute changes serially and persist each accepted ID before acting.
use super::{
    Failure, LiveclipInstance, Recorder, STORE_ERR, State, alive, commands, expire, incoming,
    login, needs_prior_prompt, text, transport,
};
use chrono::Utc;
use serde_json::Value;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

struct Batch {
    received: Instant,
    updates: Value,
}
fn enabled(s: &State, epoch: u64) -> bool {
    s.epoch == epoch && !s.locked && s.binding.as_ref().is_some_and(|b| b.enabled && !b.expired)
}

fn normalized(raw: &str) -> &str {
    let s = raw.trim();
    match s.trim_end_matches(['?', '？', '。', '！', '!']) {
        "菜单" | "帮助" | "指令" | "功能" | "使用说明" | "/help" => "菜单",
        "查看状态" | "查看直播" | "查询录制" | "查看录像" | "录制情况" | "监控状态"
        | "直播状态" | "画质" | "录制画质" | "查看画质" | "查看录制" | "1" => {
            "查看录制"
        }
        "5" | "查登录" | "查看登录" | "登录情况" | "查登录状态" | "验证登录" | "检查登录状态"
        | "抖音登录情况" => "登录状态",
        "8" | "自动发布" | "发布菜单" | "发布进度" | "发布状态" | "发布任务" => "发布进度",
        "9" | "今日排期" | "今天排期" | "发布排期" | "查看排期" => "今日排期",
        "明天排期" | "明日排期" => "明日排期",
        "10" | "挂车额度" | "挂车名额" | "发布额度" => "挂车额度",
        "11" | "发布异常" | "发布失败" | "发布核对" => "发布异常",
        "7" | "任务进度" | "剪辑进度" => "剪辑进度",
        "6" | "提醒状态" | "告警状态" => "提醒状态",
        _ => s,
    }
}
fn publication(s:&str)->bool {
    matches!(s,"发布进度"|"发布异常"|"挂车额度"|"今日排期"|"明日排期")
}
fn command<'a>(raw: &'a str, query_only: bool) -> Option<&'a str> {
    let body = normalized(raw);
    if !query_only
        || matches!(
            body,
            "菜单" | "剪辑进度" | "查看录制" | "录制状态" | "查看监控" | "状态" | "提醒状态"
        )
        || publication(body) || login::status_query(body)
    {
        Some(body)
    } else {
        None
    }
}

// Keep only the most recent timing in memory. Never expose command text, IDs
// or conversation tokens. A late login answer must not replace a newer receipt.
pub(super) struct Receipt {
    received: Instant,
    at: String,
    id: String,
    confirmed: Option<bool>,
    elapsed_ms: u128,
}
impl Receipt {
    fn new(received: Instant, id: &str) -> Self {
        let time = chrono::Local::now() - received.elapsed();
        Self {
            received,
            at: time.format("%H:%M:%S").to_string(),
            id: id.to_owned(),
            confirmed: None,
            elapsed_ms: 0,
        }
    }
    fn finish(&mut self, id: &str, ok: bool) {
        if self.id == id {
            self.confirmed = Some(ok);
            self.elapsed_ms = self.received.elapsed().as_millis();
        }
    }
    pub(super) fn description(&self) -> String {
        let detail = match self.confirmed {
            None => "正在处理".to_owned(),
            Some(false) => "微信接口未确认回复".to_owned(),
            Some(true) => format!("收到指令至微信接口确认回复用时 {} 毫秒", self.elapsed_ms),
        };
        format!("最近指令 {} · {detail}。", self.at)
    }
}

fn mark(owner: &Recorder, epoch: u64, id: &str, context: &str, received: Instant) -> bool {
    let mut s = owner.wechat.state();
    if !enabled(&s, epoch) || owner.closing.load(Ordering::Acquire) {
        return false;
    }
    let Some(b) = s.binding.as_mut() else {
        return false;
    };
    if b.seen.iter().any(|v| v == id) {
        return false;
    }
    b.seen.push_back(id.to_owned());
    if b.seen.len() > 2048 {
        b.seen.pop_front();
    }
    b.contacted = true;
    b.alerts.contact(context);
    if b.store(&owner.wechat.file).is_err() {
        s.locked = true;
        s.phase("error", STORE_ERR);
        return false;
    }
    s.last_command = Some(Receipt::new(received, id));
    s.connection();
    true
}

fn deliver(
    owner: &Recorder,
    epoch: u64,
    context: &str,
    answer: &str,
    final_for: Option<&str>,
) -> bool {
    let b = {
        let s = owner.wechat.state();
        if !enabled(&s, epoch) || owner.closing.load(Ordering::Acquire) {
            return false;
        }
        s.binding.as_ref().unwrap().clone()
    };
    let client_id = format!("aix-{}", uuid::Uuid::new_v4().simple());
    let result = transport::send(&b.origin, &b.token, &b.owner, context, answer, &client_id);
    // Only the listener's own authenticated long poll can expire a binding.
    // Sending on an older conversation may fail even when updates still work.
    let mut s = owner.wechat.state();
    if enabled(&s, epoch)
        && let Some(id) = final_for
    {
        if let Some(receipt) = &mut s.last_command {
            if receipt.id == id {
                receipt.finish(id, result.is_ok());
                s.unconfirmed = result.is_err();
            }
        }
        s.connection();
    }
    result.is_ok()
}

// Long-running operations get a progress response only after a short wait.
// Most commands have a single reply. There is no network retry of a mutation.
// A slow progress submission must finish before the final reply is sent.
// Dropping the cancel handle wakes the timer immediately for fast commands.
struct PendingNotice(Option<mpsc::Sender<()>>, Option<thread::JoinHandle<()>>);
impl Drop for PendingNotice {
    fn drop(&mut self) {
        drop(self.0.take());
        if let Some(t) = self.1.take() {
            let _ = t.join();
        }
    }
}
fn delayed(delay: Duration, send: impl FnOnce() + Send + 'static) -> PendingNotice {
    let (tx, rx) = mpsc::channel();
    let worker = thread::spawn(move || {
        if rx.recv_timeout(delay) == Err(mpsc::RecvTimeoutError::Timeout) {
            send()
        }
    });
    PendingNotice(Some(tx), Some(worker))
}
fn progress(
    owner: Arc<Recorder>,
    epoch: u64,
    context: String,
    notice: &'static str,
) -> PendingNotice {
    delayed(Duration::from_millis(550), move || {
        deliver(&owner, epoch, &context, notice, None);
    })
}
fn login_status(
    owner: Arc<Recorder>,
    epoch: u64,
    context: String,
    id: String,
    busy: Arc<AtomicBool>,
) {
    if busy.swap(true, Ordering::AcqRel) {
        deliver(
            &owner,
            epoch,
            &context,
            "正在核验抖音登录，核验结束会自动回复。",
            Some(&id),
        );
        return;
    }
    thread::spawn(move || {
        let ticking = progress(
            owner.clone(),
            epoch,
            context.clone(),
            "收到，正在在线核验抖音登录。你可以继续发「查看录制」。",
        );
        if alive(&owner, epoch) {
            let result = owner
                .wechat
                .login_if_current(&owner, "登录状态",Some(epoch))
                .unwrap_or_else(|| "暂时无法核验，请稍后再试。".into());
            drop(ticking);
            deliver(&owner, epoch, &context, &result, Some(&id));
        }
        busy.store(false, Ordering::Release);
    });
}

fn run(owner: Arc<Recorder>, host: Arc<LiveclipInstance>, epoch: u64, rx: mpsc::Receiver<Batch>) {
    let mut conversation = commands::Conversation::default();
    let verifying = Arc::new(AtomicBool::new(false));
    // Only stateless replies may leave the ordered command path. Numbered room
    // prompts and confirmations always stay together.
    let (tx, outbox) = mpsc::sync_channel::<(String, String, String)>(16);
    let sender = owner.clone();
    thread::spawn(move || {
        for (context, answer, id) in outbox {
            if !alive(&sender, epoch) {
                break;
            }
            deliver(&sender, epoch, &context, &answer, Some(&id));
        }
    });
    let mut draft=None;
    let mut last_prompt = None;
    for batch in rx {
        let (binding, since) = {
            let s = owner.wechat.state();
            if !enabled(&s, epoch) || owner.closing.load(Ordering::Acquire) {
                return;
            }
            (s.binding.as_ref().unwrap().clone(), s.since)
        };
        let messages = batch.updates["msgs"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut answered = false;
        for raw in messages {
            let Some(msg) = incoming::accept(&binding, raw, since, Utc::now().timestamp_millis())
            else {
                continue;
            };
            if !mark(&owner, epoch, &msg.id, msg.context, batch.received) {
                continue;
            }
            let cmd = command(msg.body, msg.query_only);
            let prior=draft.take();
            if let Some(request)=cmd.and_then(|c| publication_action(c,prior,answered || last_prompt.is_some_and(|t|batch.received<=t))){
                conversation.cancel_pending();
                let reply=match request {
                    Err(message)=>message.to_owned(),
                    Ok(body)=>{
                        let result=super::super::background::wx_request(epoch,body);
                        if let Some(snapshot)=result.get("preview"){
                            let code=format!("{:06}",uuid::Uuid::new_v4().as_u128()%1_000_000);
                            draft=Some((Instant::now(),code.clone(),snapshot.clone()));
                            format!("{}\n2 分钟内回复「确认发布 {code}」授权整批，或发「取消发布」。请保持电脑联网、工作台运行。",result["summary"].as_str().unwrap_or_default())
                        }else{result["error"].as_str().or_else(||result["summary"].as_str()).unwrap_or("请查发布进度，勿重复操作").to_owned()}
                    }
                };
                if !deliver(&owner,epoch,msg.context,&reply,Some(&msg.id)){draft=None}
                last_prompt=Some(Instant::now());
                answered=true;
                continue;
            }
            if cmd.is_some_and(login::status_query) {
                conversation.cancel_pending();
                login_status(
                    owner.clone(),
                    epoch,
                    msg.context.into(),
                    msg.id,
                    verifying.clone(),
                );
                answered = true;
                continue;
            }
            let ahead = answered || last_prompt.is_some_and(|t| batch.received <= t);
            let input = cmd.unwrap_or("");
            if publication(input) || matches!(input, "菜单" | "剪辑进度" | "提醒状态") {
                conversation.cancel_pending();
                let answer = match input {
                    query if publication(query) => crate::douyin_publish::publish_summary(
                        owner.root.parent().unwrap_or(&owner.root),query),
                    "剪辑进度" => {
                        super::jobs::progress_summary(owner.root.parent().unwrap_or(&owner.root))
                    }
                    "提醒状态" => owner
                        .wechat
                        .alert_if_current(input,Some(epoch))
                        .unwrap_or_else(|| commands::MENU.into()),
                    _ => commands::MENU.into(),
                };
                if let Err(e) = tx.try_send((msg.context.to_owned(), answer, msg.id)) {
                    let (ctx, reply, id) = match e {
                        mpsc::TrySendError::Full(t) | mpsc::TrySendError::Disconnected(t) => t,
                    };
                    deliver(&owner, epoch, &ctx, &reply, Some(&id));
                }
                answered = true;
                continue;
            }
            let notice = if matches!(
                input,
                "确认"
                    | "已完成登录"
                    | "登录抖音"
                    | "重新登录抖音"
                    | "取消登录"
                    | "已登录"
                    | "重新登录"
                    | "抖音登录"
                    | "我已登录"
                    | "保存登录"
            ) || input.starts_with("启动")
            {
                Some(progress(
                    owner.clone(),
                    epoch,
                    msg.context.to_owned(),
                    "收到，正在处理，请等结果，不用重复发送。",
                ))
            } else {
                None
            };
            let reply = {
                // Do not hold the configuration lock across a blocking recorder request.
                if !owner.wechat.authorized(epoch) || !alive(&owner, epoch) {
                    return;
                }
                if cmd.is_none() {
                    conversation.cancel_pending();
                    "请单独发送文字指令。引用、语音或混合消息仅支持查询，未执行更改。发「菜单」查看用法。".to_owned()
                } else if ahead && needs_prior_prompt(input) {
                    "请先核对刚收到的回复，再单独发送这条指令。本次未操作。".into()
                } else if let Some(answer) = owner.wechat.alert_if_current(input,Some(epoch)) {
                    conversation.cancel_pending();
                    answer
                } else if let Some(answer) = owner.wechat.login_if_current(&owner, input,Some(epoch)) {
                    conversation.cancel_pending();
                    answer
                } else {
                    conversation.reply(&owner, &host, input,epoch)
                }
            };
            drop(notice);
            if !deliver(&owner, epoch, msg.context, &reply, Some(&msg.id)) {
                conversation = commands::Conversation::default();
            }
            last_prompt = Some(Instant::now());
            answered = true;
        }
        let mut s = owner.wechat.state();
        if !enabled(&s, epoch) || owner.closing.load(Ordering::Acquire) {
            return;
        }
        let cursor = text(&batch.updates, "get_updates_buf");
        let b = s.binding.as_mut().unwrap();
        if !cursor.is_empty() && cursor.len() <= 256 * 1024 && b.cursor != cursor {
            b.cursor = cursor.into();
            if b.store(&owner.wechat.file).is_err() {
                s.locked = true;
                s.phase("error", STORE_ERR);
                return;
            }
        }
        if s.phase == "reconnecting" {
            s.connection()
        }
    }
}
pub(super) fn listen(owner: Arc<Recorder>, host: Arc<LiveclipInstance>, epoch: u64) {
    let (tx, rx) = mpsc::sync_channel(8);
    let worker = owner.clone();
    thread::spawn(move || run(worker, host, epoch, rx));
    let mut cursor = None;
    let mut delay = 1;
    while alive(&owner, epoch) {
        let (origin, token) = {
            let s = owner.wechat.state();
            if !enabled(&s, epoch) {
                return;
            }
            let b = s.binding.as_ref().unwrap();
            cursor.get_or_insert_with(|| b.cursor.clone());
            (b.origin.clone(), b.token.clone())
        };
        let start = Instant::now();
        let updates =
            match transport::updates(&origin, &token, cursor.as_deref().unwrap_or_default()) {
                Ok(u) => u,
                Err(Failure::Expired) => {
                    expire(&owner, epoch);
                    return;
                }
                Err(Failure::Timeout) if start.elapsed().as_secs() >= 10 => continue,
                Err(_) => {
                    {
                        let mut s = owner.wechat.state();
                        if !enabled(&s, epoch) {
                            return;
                        }
                        s.phase(
                            "reconnecting",
                            "微信连接中断，正在重试。电脑上的直播监控不受影响。",
                        );
                    }
                    thread::sleep(Duration::from_secs(delay));
                    delay = (delay * 2).min(8);
                    continue;
                }
            };
        delay = 1;
        let empty = updates["msgs"].as_array().is_none_or(|m| m.is_empty());
        let next = text(&updates, "get_updates_buf");
        if !next.is_empty() && next.len() <= 256 * 1024 {
            cursor = Some(next.to_owned())
        }
        // Advance the in-memory cursor now. Persist it only after command processing.
        if tx
            .send(Batch {
                updates,
                received: Instant::now(),
            })
            .is_err()
        {
            return;
        }
        if empty && start.elapsed() < Duration::from_millis(300) {
            thread::sleep(Duration::from_millis(250))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Binding;
    use super::*;
    #[test]
    fn only_latest_command_timing_is_visible() {
        let mut trace = Receipt::new(Instant::now() - Duration::from_millis(17), "hash123");
        trace.finish("previous", false);
        assert!(trace.description().contains("正在处理"));
        trace.finish("hash123", true);
        assert!(trace.elapsed_ms >= 17 && trace.description().contains("毫秒"));
        assert!(!trace.description().contains("hash123"));
        trace.finish("hash123", false);
        assert!(trace.description().contains("未确认"));
    }

    #[test]
    fn progress_cancels_or_finishes_before_final() {
        let (tx, rx) = mpsc::channel();
        let fast = tx.clone();
        drop(delayed(Duration::from_secs(10), move || {
            fast.send(0).unwrap()
        }));
        let (started, wait) = mpsc::channel();
        let slow = tx.clone();
        let notice = delayed(Duration::ZERO, move || {
            started.send(()).unwrap();
            thread::sleep(Duration::from_millis(15));
            slow.send(1).unwrap();
        });
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(notice);
        tx.send(2).unwrap();
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), vec![1, 2]);
    }
    #[test]
    fn publication_commands_are_queries_only(){
        for (input,query) in [("8","发布进度"),("发布状态？","发布进度"),("9","今日排期"),("明天排期","明日排期"),("10","挂车额度"),("11","发布异常")]{
            assert_eq!(command(input,true),Some(query));
            assert!(commands::MENU.contains(query));
        }
        for s in ["提交发布","一键发布当日","重发","取消排期","确认发布"]{
            assert!(command(s,true).is_none() && !publication(normalized(s)));
        }
    }

    #[test]
    fn quoted_and_voice_commands_are_read_only() {
        for input in [
            "确认",
            "启动 1",
            "暂停全部",
            "重新登录抖音",
            "关闭提醒",
            "添加直播 链接",
            "",
        ] {
            assert!(command(input, true).is_none());
        }
        for input in [
            "菜单",
            "查看状态",
            "录制情况",
            "查看画质",
            "登录状态？",
            "提醒状态",
            "5",
            "6",
        ] {
            assert!(command(input, true).is_some());
        }
        assert_eq!(command("7", true), Some("剪辑进度"));
        assert_eq!(command("任务进度？", false), Some("剪辑进度"));
        assert_eq!(command("剪辑进度\n确认", true), None);
        assert_eq!(command(" 5 ", false), Some("登录状态"));
        assert_eq!(command("查看画质", false), Some("查看录制"));
        assert_eq!(command("暂停全部？", false), Some("暂停全部？"));
    }
    #[test]
    fn only_owner_context_persists_and_duplicate_message_cannot_replace_it() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Recorder::new(dir.path(), dir.path());
        let remote = &owner.wechat;
        let mut s = remote.state();
        s.binding = Some(Binding {
            version: 1,
            token: "test-private".into(),
            bot: "bot".into(),
            owner: "me".into(),
            enabled: true,
            origin: "https://ilinkai.weixin.qq.com".into(),
            ..Default::default()
        });
        drop(s);
        assert!(mark(&owner, 1, "msgid", "private-context", Instant::now()));
        assert!(!mark(&owner, 1, "msgid", "other", Instant::now()));
        assert!(!mark(&owner, 2, "id2", "private", Instant::now()));
        let b = Binding::load(&remote.file).unwrap();
        assert_eq!(b.alerts.summary(true, false)["phase"], "ready");
        assert!(
            !remote
                .state()
                .summary()
                .to_string()
                .contains("private-context")
        );
        assert!(
            !String::from_utf8_lossy(&std::fs::read(&remote.file).unwrap())
                .contains("private-context")
        );
        assert!(remote.alert_command("关闭提醒").unwrap().contains("已关闭"));
        assert!(remote.alert_command("开启提醒").unwrap().contains("已开启"));
        assert!(remote.alert_command("关闭提醒\n暂停全部").is_none());
        remote.state().invalidate();
        assert!(!mark(&owner, 1, "old", "ctx", Instant::now()));
    }
}

type Draft=(Instant,String,Value);
fn publication_action(input:&str,prior:Option<Draft>,ahead:bool)->Option<Result<Value,&'static str>>{
    let mut parts=input.split_whitespace();
    match parts.next()?{
        "一键发布"|"12"=>{
            let day=parts.next().unwrap_or("今天");
            let account=match parts.next(){
                None|Some("全部")=>0,
                Some(s)=>match s.parse::<usize>(){Ok(n) if n>0=>n,_=>return Some(Err("请用「一键发布 明天 1」，账号编号从 1 开始。"))}
            };
            if parts.next().is_some(){return Some(Err("请用「一键发布 今天」或「一键发布 明天 1」"))}
            Some(Ok(serde_json::json!({"day":day,"account":account})))
        }
        "确认发布"=>Some(match prior{
            Some((t,code,mut req)) if !ahead && t.elapsed().as_secs()<120 && parts.next()==Some(&code) && parts.next().is_none()=>{
                req["confirm"]=Value::Bool(true);
                Ok(req)
            },
            _=>Err("确认码不匹配或已失效。请重新发送「一键发布 今天」核对清单。")
        }),
        "取消发布"=>Some(Err("已清除微信预览，已授权的任务不变。")),
        _=>None
    }
}
#[cfg(test)]
#[test]
fn owner_must_confirm_exact_fresh_preview(){
    let prior=||Some((Instant::now(),"009911".into(),serde_json::json!({"digest":"a"})));
    assert!(command("一键发布 明天",true).is_none());
    assert!(command("确认发布 009911",true).is_none());
    assert!(publication_action("确认发布 009911",None,false).unwrap().is_err());
    for s in ["确认发布","确认发布 9911","确认发布 009911 xx","取消发布","一键发布 今天 0"]{
        assert!(publication_action(s,prior(),false).unwrap().is_err())
    }
    assert!(publication_action("确认发布 009911",prior(),true).unwrap().is_err());
    let mut expired=prior().unwrap();
    expired.0-=std::time::Duration::from_secs(121);
    assert!(publication_action("确认发布 009911",Some(expired),false).unwrap().is_err());
    assert_eq!(publication_action("确认发布 009911",prior(),false).unwrap().unwrap()["digest"],"a");
    assert_eq!(publication_action("一键发布 明天 2",None,false).unwrap().unwrap()["account"],2);
}
