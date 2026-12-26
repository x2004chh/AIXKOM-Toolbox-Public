//! Commands for a single authenticated WeChat owner. IDs never come from chat.
use super::super::{Recorder, Reply, page, public_page, rooms, text};
use crate::liveclip_host::LiveclipInstance;
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) const MENU: &str = "工具箱遥控 · 直播\n1 查看录制（含编号和实测画质）\n2 添加直播 链接或抖音分享文案\n3 暂停 1 或 暂停全部\n4 启动 1 或 启动全部\n5 登录状态（在线检查抖音登录是否过期）\n6 提醒状态 · 开启提醒 · 关闭提醒\n7 剪辑进度\n登录抖音 · 重新登录抖音 · 取消登录\n本人在电脑的抖音专窗验证后发「已完成登录」。\n\n抖音自动发布\n8 发布进度\n9 今日排期 · 明日排期\n10 挂车额度\n11 发布异常\n12 一键发布 今天（默认全部账号）\n一键发布 明天 1（仅账号 1）\n核对清单后回复「确认发布 六位码」，2 分钟有效。取消发布仅撤回本次预览。请保持工作台运行。\n开启提醒可接收逐条结果和整批汇总，按账号列出成功、失败原因和跨天续交。";
const REFRESH: &str = "请先发送「查看录制」核对最新编号，再操作。";
const CONFIRM: &str = "请在 2 分钟内回复「确认」，或回复「取消」。";
const PAGE: usize = 12;

type Keys = Vec<(String, u64)>;
struct Row {
    name: String,
    state: Value,
}
struct List {
    keys: Keys,
    rows: Vec<Row>,
    logged: bool,
    stale: bool,
}
enum Plan {
    Add {
        url: String,
        name: String,
    },
    Control {
        start: bool,
        keys: Keys,
        indices: Vec<usize>,
    },
}

#[derive(Default)]
pub(super) struct Conversation {
    seen: Option<(Instant, Keys, usize)>,
    pending: Option<(Instant, Plan)>,
}

// Names may come from pasted text, old imports or the auto-generated URL suffix.
pub(super) fn label(raw: &str) -> String {
    let raw = raw.trim();
    if raw.starts_with("抖音直播 · ")
        || raw.contains(['/', '\\', ':', '@', '?', '='])
        || raw.split('-').map(str::len).eq([8, 4, 4, 4, 12])
        || raw
            .split(|c: char| !c.is_ascii_digit())
            .any(|s| s.len() >= 8)
    {
        return String::new();
    }
    raw.chars()
        .filter(|c| c.is_alphanumeric() || " _-·（）、()".contains(*c))
        .take(24)
        .collect::<String>()
        .trim()
        .to_owned()
}

impl Row {
    fn eligible(&self, start: bool) -> bool {
        self.state["armed"] == !start && text(&self.state, "status") != "stopping"
    }

    fn describe(&self) -> String {
        let status = match text(&self.state, "status") {
            "paused" => "已暂停",
            "recording" => "录制中",
            "monitoring" if text(&self.state, "message").contains("未确认目标") => {
                "未确认目标，等待重试"
            }
            "monitoring" if text(&self.state, "message").contains("暂时无法检查") => {
                "检查失败，等待重试"
            }
            "monitoring" => "等待开播",
            "checking" => "检查中",
            "stopping" => "保存中",
            "error" => "录制异常",
            _ => "状态待更新",
        };
        let mut line = format!("{} · {status}", self.name);
        let s = &self.state["stream"];
        if let (Some(w), Some(h)) = (s["width"].as_u64(), s["height"].as_u64()) {
            line.push_str(&format!(" · {w}×{h}"));
            if let Some(fps) = s["fps"].as_f64() {
                line.push_str(&format!(" {fps:.0}帧"));
            }
        }
        line
    }
}

fn read_list(owner: &Arc<Recorder>, host: &Arc<LiveclipInstance>) -> Option<List> {
    let data = owner.command(host.clone(), json!({"action":"list"})).ok()?;
    let states = data["rooms"].as_array()?;
    let mut keys = Vec::new();
    let mut rows = Vec::new();
    for room in rooms(host).ok()?.iter().filter(|r| page(r).is_some()) {
        let state = states.get(rows.len())?;
        if state["room_id"] != room.room_id {
            return None;
        }
        let mut name = label(text(state, "anchor"));
        if name.is_empty() {
            name = label(&room.settings.display_name);
        }
        if name.is_empty() {
            name = "抖音直播".to_owned();
        }
        keys.push((room.room_id.clone(), room.revision));
        rows.push(Row {
            name,
            state: state.clone(),
        });
    }
    (states.len() == rows.len()).then_some(List {
        keys,
        rows,
        logged: data["logged_in"] == true,
        stale: {let s=owner.snapshot(); !s.ready || s.refreshed.is_none_or(|t|t.elapsed().as_secs()>=90)} || !text(&data, "issue").is_empty(),
    })
}

fn add_plan(raw: &str) -> Option<(String, String)> {
    let url = public_page(&raw.replace("https\\://", "https://")).ok()?;
    let name = raw
        .split_once('【')
        .and_then(|(_, s)| s.split_once('】'))
        .filter(|(_, after)| after.trim_start().starts_with("正在直播"))
        .map(|(title, _)| label(title))
        .unwrap_or_default();
    Some((url, name))
}

fn number(raw: &str) -> Option<usize> {
    let n = raw.trim();
    if n.is_empty() || n.len() > 6 || !n.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    n.parse::<usize>().ok()?.checked_sub(1)
}

impl Conversation {
    pub(super) fn cancel_pending(&mut self) {
        self.pending = None;
    }

    pub(super) fn reply(
        &mut self,
        owner: &Arc<Recorder>,
        host: &Arc<LiveclipInstance>,
        input: &str,
        epoch:u64,
    ) -> String {
        self.handle(
            input.trim(),
            || read_list(owner, host),
            |job| owner.authorized_command(host.clone(), job,Some(epoch)),
        )
    }

    fn handle(
        &mut self,
        input: &str,
        read: impl FnOnce() -> Option<List>,
        mut run: impl FnMut(Value) -> Reply,
    ) -> String {
        let prior = self.pending.take();
        let confirm = input == "确认";
        let plan = match input {
            "取消" => return "已取消待确认的录制操作。".into(),
            "2" | "添加直播" => {
                return "请发送「添加直播」加一个抖音直播链接或完整的分享文案。".into();
            }
            "3" | "暂停" => {
                return "发送「查看录制」获取编号，再发「暂停 1」或「暂停全部」。".into();
            }
            "4" | "启动" => {
                return "发送「查看录制」获取编号，再发「启动 1」或「启动全部」。".into();
            }
            "确认" => match prior {
                Some((at, plan)) if at.elapsed() < Duration::from_secs(120) => Some(plan),
                _ => return "没有待确认的操作，或操作已过期。请重新发送指令。".into(),
            },
            _ if input.starts_with("添加直播") => {
                let Some((url, name)) = input
                    .strip_prefix("添加直播")
                    .and_then(|raw| add_plan(raw.trim()))
                else {
                    return "未识别到唯一的抖音直播链接，请核对后重新发送。".into();
                };
                let title = if name.is_empty() {
                    "这条抖音直播"
                } else {
                    name.as_str()
                };
                let preview = format!("将添加「{title}」，开播后自动录制最高可用画质。\n{CONFIRM}");
                self.pending = Some((Instant::now(), Plan::Add { url, name }));
                return preview;
            }
            "1" | "状态" | "查看录制" | "录制状态" | "查看监控" => None,
            _ if input.starts_with("查看录制 ")
                || input.starts_with("启动")
                || input.starts_with("暂停") =>
            {
                None
            }
            _ => return MENU.into(),
        };
        if let Some(Plan::Add { url, name }) = plan {
            self.seen = None;
            return match run(
                json!({"action":"add","url":url,"name":name,"quality":"原画","start":true}),
            ) {
                Ok(v) if text(&v, "message").starts_with("房间已保存") => {
                    "房间已添加，监控未启动。请发送「查看录制」核对。".into()
                }
                Ok(_) => "已添加并启用监控，开播后自动录制。发送「查看录制」可查看进度。".into(),
                Err(e) if e == "这个抖音房间已在列表中" => {
                    "这个房间已经添加过。请发送「查看录制」。".into()
                }
                Err(_) => "暂未确认添加结果，请发送「查看录制」核对后再试。".into(),
            };
        }
        let Some(list) = read() else {
            self.seen = None;
            return "暂时无法读取直播间，请稍后再发「查看录制」。".into();
        };
        let count = list.rows.len();
        let start = input.starts_with("启动");
        let target = input
            .strip_prefix("启动")
            .or_else(|| input.strip_prefix("暂停"));
        if target.is_none() && !confirm {
            let index = match input.strip_prefix("查看录制 ") {
                None => 0,
                Some(raw) => match number(raw) {
                    Some(n) if n * PAGE < count => n,
                    _ => return "页码无效，请发送「查看录制」重新查看。".into(),
                },
            };
            let login = if list.logged {
                "已保存抖音登录，发「登录状态」查是否过期"
            } else {
                "未检测到已保存的抖音登录"
            };
            let mut result = format!("{login} · {count} 个直播间");
            if list.stale {
                result.push_str("\n状态未更新，请稍后重试。");
            }
            for (i, row) in list.rows.iter().enumerate().skip(index * PAGE).take(PAGE) {
                result.push_str(&format!("\n{}  {}", i + 1, row.describe()));
            }
            if count == 0 {
                result.push_str("\n发送「添加直播」加抖音直播链接。");
            }
            if (index + 1) * PAGE < count {
                result.push_str(&format!("\n下一页请发「查看录制 {}」", index + 2));
            }
            self.seen = Some((Instant::now(), list.keys, index));
            return result;
        }
        if list.stale {
            self.seen = None;
            return "监控状态暂未更新，本次未操作。请稍后查看录制。".into();
        }
        let (start, indices) = if let Some(Plan::Control {
            start,
            keys,
            indices,
        }) = plan
        {
            if keys != list.keys || indices.iter().any(|&i| !list.rows[i].eligible(start)) {
                return format!("房间或状态有变化，本次未操作。{REFRESH}");
            }
            (start, indices)
        } else {
            let target = target.unwrap_or("").trim();
            let all = target == "全部";
            let indices: Vec<_> = if all {
                list.rows
                    .iter()
                    .enumerate()
                    .filter_map(|(i, row)| row.eligible(start).then_some(i))
                    .collect()
            } else {
                let Some(i) = number(target) else {
                    return REFRESH.into();
                };
                let Some((at, keys, index)) = &self.seen else {
                    return REFRESH.into();
                };
                if at.elapsed() >= Duration::from_secs(600)
                    || *keys != list.keys
                    || i >= count
                    || i / PAGE != *index
                {
                    return REFRESH.into();
                }
                if !list.rows[i].eligible(start) {
                    return "该房间已在目标状态或正在保存录像，本次未操作。".into();
                }
                vec![i]
            };
            if indices.is_empty() {
                return "没有符合条件的房间，本次未操作。".into();
            }
            if all || !start {
                let action = if start {
                    "启动监控"
                } else {
                    "暂停监控并保存正在录制的录像"
                };
                let names = indices
                    .iter()
                    .take(6)
                    .map(|&i| list.rows[i].name.as_str())
                    .collect::<Vec<_>>()
                    .join("、");
                let preview = format!("将为 {} 个房间{action}\n{names}\n{CONFIRM}", indices.len());
                self.pending = Some((
                    Instant::now(),
                    Plan::Control {
                        start,
                        keys: list.keys,
                        indices,
                    },
                ));
                return preview;
            }
            (start, indices)
        };
        let action = if start { "start" } else { "pause" };
        let mut failed = 0;
        for &i in &indices {
            if run(json!({"action":action,"room_id":list.keys[i].0})).is_err() {
                failed += 1;
            }
        }
        let label = if start { "启动" } else { "暂停" };
        if failed == 0 {
            return format!("已提交 {} 个房间的{label}监控请求。", indices.len());
        }
        format!(
            "已提交 {} 个，另有 {} 个未确认{label}结果。请发送「查看录制」核对。",
            indices.len() - failed,
            failed
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list() -> List {
        List {
            keys: vec![("local-secret".into(), 7)],
            rows: vec![Row {
                name: "测试直播".into(),
                state: json!({
                    "armed":true, "status":"recording", "stream":{"width":1920,"height":1080,"fps":60.0},
                    "message":"local-secret","root":"E:\\private"
                }),
            }],
            logged: true,
            stale: false,
        }
    }

    fn chat(c: &mut Conversation, msg: &str) -> String {
        c.handle(msg, || Some(list()), |_| panic!("unexpected mutation"))
    }

    #[test]
    fn redacted_view_and_changed_list() {
        let mut c = Conversation::default();
        assert_eq!(chat(&mut c, "暂停 1"), REFRESH);
        let view = chat(&mut c, "1");
        assert!(view.contains("测试直播 · 录制中 · 1920×1080 60帧"));
        assert!(!view.contains("local-secret") && !view.contains("private"));
        assert!(label("E:\\private").is_empty() && label("抖音直播 · 987654321").is_empty());
        assert!(chat(&mut c, "暂停 1").contains(CONFIRM));
        let mut changed = list();
        changed.keys[0].0 = "different".into();
        let reply = c.handle("确认", || Some(changed), |_| panic!("room changed"));
        assert!(reply.contains(REFRESH));
    }

    #[test]
    fn only_confirmed_canonical_add() {
        let mut c = Conversation::default();
        let prompt = chat(
            &mut c,
            "添加直播 7-【测试主播】正在直播 https\\://v.douyin.com/abc/?private=1",
        );
        assert!(prompt.contains("测试主播") && !prompt.contains("private"));
        let mut sent = Vec::new();
        c.handle(
            "确认",
            || None,
            |job| {
                sent.push(job);
                Ok(json!({}))
            },
        );
        assert_eq!(
            sent,
            vec![
                json!({"action":"add","url":"https://v.douyin.com/abc/","quality":"原画","name":"测试主播","start":true})
            ]
        );
        assert!(chat(&mut c, "确认").contains("没有待确认"));
    }

    #[test]
    fn reject_other_commands_and_expired_prompts() {
        let mut c = Conversation::default();
        for input in [
            "删除全部",
            r#"{"action":"remove"}"#,
            "添加直播 https://localhost/1",
            "添加直播 https://v.douyin.com/abc https://v.douyin.com/xyz",
        ] {
            chat(&mut c, input);
            assert!(c.pending.is_none());
        }
        assert!(chat(&mut c, "暂停全部").contains(CONFIRM));
        c.pending.as_mut().unwrap().0 -= Duration::from_secs(121);
        assert!(chat(&mut c, "确认").contains("过期"));
        chat(&mut c, "状态");
        c.seen.as_mut().unwrap().0 -= Duration::from_secs(601);
        assert_eq!(chat(&mut c, "暂停 1"), REFRESH);
    }

    #[test]
    fn pause_uses_local_id_and_does_not_expose_failures() {
        let mut c = Conversation::default();
        chat(&mut c, "查看录制");
        chat(&mut c, "暂停 1");
        let output = c.handle(
            "确认",
            || Some(list()),
            |job| {
                assert_eq!(job, json!({"action":"pause","room_id":"local-secret"}));
                Err("sensitive".into())
            },
        );
        assert!(!output.contains("sensitive") && output.contains("未确认"));
    }
}
