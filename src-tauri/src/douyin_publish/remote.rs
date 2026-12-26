//! Owner-only preview and durable authorization through the foreground scheduler.
use super::*;
use sha2::{Digest, Sha256};
use std::time::Duration;

fn clean(s: &str, n: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(n).collect()
}

fn candidate(d: &Db, r: &Row, date: &str, account: usize, current: &str) -> bool {
    r.confirmed
        && !r.removed()
        && r.delivery.is_empty()
        && r.work_id.is_empty()
        && r.draft_space.is_empty()
        && !r.immediate
        && !d.grants.contains_key(&r.id)
        && (account == 0 || r.a.checked_add(1) == Some(account))
        && r.time.get(..10) == Some(date)
        && r.time.as_str() > current
        && !d.rows.iter().any(|other| other.blocks_delivery(r))
}
fn fingerprint(
    d: &Db,
    rows: &[Row],
    tickets: &std::collections::BTreeMap<u64, overnight::Ticket>,
) -> R<String> {
    let mut h = Sha256::new();
    for r in rows {
        let t = tickets.get(&r.id).ok_or("排期已变化")?;
        h.update(serde_json::to_vec(&(
            r,
            d.accounts.get(r.a),
            r.product(d),
            t.queued,
            t.rollover,
        ))?);
    }
    Ok(format!("{:x}", h.finalize()))
}
impl App {
    fn wx_plan(&mut self, q: &Value) -> R<Value> {
        if self.worker_stopped
            || self.busy
            || self.dispatching.is_some()
            || self.syncing.is_some()
            || !self.queue.is_empty()
            || !self.modal.is_empty()
            || !self.scanning.is_empty()
            || self.recovering
        {
            return Err("工作台正在处理任务或有弹窗，请稍后再试".into());
        }
        let date = match q["day"].as_str() {
            Some("今天" | "今日") => day(0),
            Some("明天" | "明日") => day(1),
            Some(s) if valid_day(s) => s.to_owned(),
            _ => return Err("请用「一键发布 今天」或「一键发布 明天 1」".into()),
        };
        let account = q["account"].as_u64().ok_or("请核对账号")? as usize;
        let current = now();
        let mut list: Vec<Row> = self
            .d
            .rows
            .iter()
            .filter(|r| candidate(&self.d, r, &date, account, &current))
            .cloned()
            .collect();
        let names = self
            .d
            .accounts
            .iter()
            .enumerate()
            .filter(|(i, _)| account == 0 || *i + 1 == account)
            .map(|(i, a)| format!("{} {}", i + 1, clean(&a.nickname, 26)))
            .collect::<Vec<_>>()
            .join(" · ");
        if account > self.d.accounts.len() {
            return Err("账号编号无效。发送「一键发布 今天」查看编号。".into());
        }
        if list.is_empty() {
            return Err(format!(
                "{date} 没有可提交的未来排期。已授权、待核对和旧草稿不重复提交。\n{names}"
            )
            .into());
        }
        list.sort_by_key(|r| (r.time.clone(), r.id));
        for r in &list {
            if check_before(&self.d, r).is_err() {
                return Err(format!(
                    "账号 {} {}「{}」未通过发布检查，请在工作台核对，本批未授权。",
                    r.a + 1,
                    r.time,
                    clean(&r.title, 25)
                )
                .into());
            }
        }
        let mut plan = App {
            d: self.d.clone(),
            armed: self.armed.clone(),
            ..Default::default()
        };
        plan.authorize(list.clone(), overnight::clock())
            .map_err(|_| "无法分配排期，请在工作台检查挂车额度和发布时间")?;
        let report=batch_report::selection(&list);
        let count = list.len();
        list.retain(|r| plan.armed.contains_key(&r.id) && !self.armed.contains_key(&r.id));
        if list.is_empty() {
            return Err("挂车可用额度不足，本批未提交。".into());
        }
        let snapshot =
            json!({"day":date,"account":account,"scope":report,"digest":fingerprint(&self.d,&list,&plan.armed)?});
        let mut summary = format!(
            "{date} · 待授权 {} 条，额度不足跳过 {} 条\n{names}",
            list.len(),
            count - list.len()
        );
        for r in &list {
            let ticket = &plan.armed[&r.id];
            let route = if ticket.rollover {
                "跨天"
            } else if ticket.queued {
                "平台"
            } else {
                "软件"
            };
            summary += &format!(
                "\n{} {}号 {} {} {}",
                r.time.get(11..).unwrap_or(""),
                r.a + 1,
                route,
                if r.linked() { "挂车" } else { "普通" },
                clean(&r.title, 24)
            );
        }
        if summary.len() > 1650 {
            return Err("清单过长，请指定账号分开发送或在工作台核对。".into());
        }
        if q["confirm"] != true {
            return Ok(json!({"preview":snapshot,"summary":summary}));
        }
        let mut expected = snapshot;
        expected["confirm"] = Value::Bool(true);
        if &expected != q {
            return Err("排期、内容、账号或额度已变化，未授权。请重新预览。".into());
        }
        if cfg!(any(test, feature = "test-doubles")) {
            return Err("离线环境禁止发布".into());
        }
        // Persist the exact allocation we just verified. Only the existing timer
        // worker may claim a ticket. A lost IPC response cannot replay it.
        let previous = std::mem::replace(&mut self.armed, plan.armed);
        if self.persist_batch(&report).is_err() {
            self.armed = previous;
            return Err("授权保存失败，请核对发布进度".into());
        }
        self.pause_reason.clear();
        self.progress_base = None;
        self.revision += 1;
        self.msg = format!("微信已授权 {} 条 · {}", list.len(), self.timers_summary());
        Ok(
            json!({"summary":format!("{date} 已授权 {} 条，跳过 {} 条。已进入工作台队列，实际结果以平台回执为准。发送「发布进度」查看。",list.len(),count-list.len())}),
        )
    }
}
fn open_app(guard: &mut Option<App>) -> R<&mut App> {
    if guard.is_none() {
        let held = stock::claim()?;
        let mut app = App {
            d: Db::load()?,
            _lease: Some(held),
            awaiting_view: true,
            ..Default::default()
        };
        app.restore_grants();
        *guard = Some(app);
    }
    Ok(guard.as_mut().unwrap())
}
pub(super) fn start(p: &Publisher) {
    if cfg!(any(test, feature = "test-doubles")) {
        return;
    }
    let weak = Arc::downgrade(&p.app);
    let proxy = p.proxy();
    std::thread::spawn(move || {
        let root = ROOT.get().unwrap();
        let mut tick = 0;
        loop {
            std::thread::sleep(Duration::from_secs(2));
            let Some(state) = weak.upgrade() else { break };
            crate::douyin::background::pull_publish(root, |q| {
                let Ok(mut guard) = state.try_lock() else {
                    return json!({"error":"工作台忙，请稍后重新预览"});
                };
                let Ok(app) = open_app(&mut guard) else {
                    return json!({"error":"未能读取发布计划，请检查工作台"});
                };
                app.wx_plan(&q)
                    .unwrap_or_else(|e| json!({"error":e.to_string()}))
            });
            tick = (tick + 1) % 15;
            if tick != 0 {
                continue;
            }
            let Ok(mut guard) = state.try_lock() else {
                continue;
            };
            if guard.is_none() && !has_followup(root) {
                continue;
            }
            if let Ok(app) = open_app(&mut guard) {
                app.check_followup(proxy.clone());
            }
        }
    });
}

impl Row {
    pub(super) fn track_result(&mut self) {
        self.followup = if matches!(
            self.delivery.as_str(),
            receipts::TIMER
                | receipts::TIMER_CART_PENDING
                | "平台提示定时成功"
                | "平台提示发布成功"
        ) {
            chrono::NaiveDateTime::parse_from_str(&self.time, "%Y-%m-%dT%H:%M")
                .ok()
                .map(|t| (t.and_utc().timestamp() - 8 * 3600 + 90, 0))
        } else {
            None
        };
    }
    pub(super) fn due_check(&self) -> bool {
        !self.removed()
            && self
                .followup
                .is_some_and(|(t, n)| n < 5 && t <= chrono::Utc::now().timestamp())
    }
}
fn has_followup(root: &Path) -> bool {
    let Ok(db) = read_db(root) else { return false };
    db.query_row("SELECT EXISTS(SELECT 1 FROM videos WHERE json_extract(body,'$.followup[0]')<=?1 AND json_extract(body,'$.followup[1]')<5)",[chrono::Utc::now().timestamp()],|r|r.get(0)).unwrap_or(false)
}
impl App {
    fn check_followup(&mut self, proxy: Proxy) {
        if self.worker_stopped
            || self.recovering
            || self.busy
            || !self.scanning.is_empty()
            || !self.d.rows.iter().any(Row::due_check)
            || self.armed.iter().any(|(id, t)| {
                !self.blocked(*id) && t.at <= overnight::clock() + chrono::Duration::minutes(4)
            })
        {
            return;
        }
        if self.read_published(proxy, false, true).is_ok() && self.recovering {
            self.progress_base = None;
            self.revision += 1;
        }
    }
}
fn read_db(root: &Path) -> R<rusqlite::Connection> {
    let db = rusqlite::Connection::open_with_flags(
        root.join("douyin-publish/plan.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    db.busy_timeout(Duration::from_millis(80))?;
    Ok(db)
}
// Notifications are inserted in the same SQLite transaction as the state
// transition. The recorder advances a cursor together with its protected queue.
pub(crate) fn events(root: &Path, after: i64, since: i64) -> R<Vec<(i64, i64, String)>> {
    let db = read_db(root)?;
    let mut stmt = db.prepare(
        "SELECT seq,at,line FROM publish_notices_v1 WHERE seq>?1 AND at>=?2 ORDER BY seq LIMIT 8",
    )?;
    let items = stmt
        .query_map([after, since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(items)
}
pub(super) fn queue(tx: &rusqlite::Transaction, d: &Db, id: u64, status: &str) -> R<()> {
    let Some(r) = d.rows.iter().find(|r| r.id == id) else {
        return Ok(());
    };
    let Some(a) = d.accounts.get(r.a) else {
        return Ok(());
    };
    let line = format!(
        "{} · {} {}「{}」",
        clean(status, 51),
        clean(&a.nickname, 24),
        clean(&r.time, 16).replace('T', " "),
        clean(&r.title, 30)
    );
    enqueue(tx,&line)
}
pub(super) fn enqueue(tx:&rusqlite::Transaction,line:&str)->R<()>{
    tx.execute_batch("CREATE TABLE IF NOT EXISTS publish_notices_v1(seq INTEGER PRIMARY KEY AUTOINCREMENT,at INTEGER NOT NULL,line TEXT NOT NULL);")?;
    let now = chrono::Utc::now().timestamp();
    tx.execute(
        "INSERT INTO publish_notices_v1(at,line) VALUES(?1,?2)",
        rusqlite::params![now, line],
    )?;
    tx.execute(
        "DELETE FROM publish_notices_v1 WHERE at<?1",
        [now - 14 * 86400],
    )?;
    Ok(())
}
fn result(old: &Row, r: &Row) -> Option<String> {
    if r.followup.is_some_and(|(_, n)| n == 1) && old.followup.is_some_and(|(_, n)| n == 0) {
        return Some("到点暂未核实公开结果，稍后再查，勿重发".into());
    }
    if r.followup.is_some_and(|(_, n)| n == 5) && old.followup.is_some_and(|(_, n)| n == 4) {
        return Some("发布结果仍未确认，请查看作品管理，勿重发".into());
    }
    if old.delivery == r.delivery || old.delivery.is_empty() {
        return None;
    }
    let status = match r.delivery.as_str() {
        receipts::TIMER => "已核实平台定时，尚未发布",
        receipts::TIMER_CART_PENDING => "平台已定时，商品 ID 待核对",
        receipts::LIVE => "发布成功 · 已核实公开作品",
        recovery::LIVE_CART_PENDING => "发布成功 · 商品 ID 待核对",
        "平台提示定时成功" => "平台提示定时成功，到点后核对发布结果",
        "平台提示发布成功" => "平台提示已提交，待核实公开结果",
        "" if old.delivery.starts_with("已开始交接") => "发布失败 · 素材准备未完成，未提交",
        _ if r.before_click() => {
            return Some(format!(
                "发布失败 · {}，未点击发布",
                r.delivery.split('，').next().unwrap_or("请查看工作台")
            ));
        }
        _ if r.needs_receipt() => "发布结果待核对，请勿重复提交",
        _ if old.delivery.starts_with("已开始交接") => "发布未确认，请查看工作台，勿重复提交",
        _ => return None,
    };
    Some(status.into())
}
pub(super) fn transition(tx: &rusqlite::Transaction, d: &Db, r: &Row) -> R<()> {
    let body: String = tx.query_row(
        "SELECT body FROM videos WHERE id=?1",
        [r.id.to_string()],
        |row| row.get(0),
    )?;
    let old: Row = serde_json::from_str(&body)?;
    if let Some(status) = result(&old, r) {
        if status.starts_with("发布失败"){
            batch_report::remember(tx,&[r.id],&status)?;
        }
        queue(tx, d, r.id, &status)?
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_batch_and_no_live_dispatch() {
        let mut a = App::default();
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("fake.mp4");
        fs::write(&path, b"offline").unwrap();
        let r = Row {
            id: 1,
            a: 0,
            confirmed: true,
            processed: true,
            kind: 2,
            len: 14,
            time: format!("{}T12:30", day(1)),
            title: "外套".into(),
            tags: "#穿搭".into(),
            attach: Some(false),
            stamp: stamp(&path).unwrap(),
            path,
            ..Default::default()
        };
        a.d.rows = vec![r.clone()];
        let mut req = a.wx_plan(&json!({"day":"明天","account":1})).unwrap();
        assert!(req["summary"].as_str().unwrap().contains("外套"));
        req = req["preview"].clone();
        req["confirm"] = json!(true);
        assert!(a.wx_plan(&req).unwrap_err().to_string().contains("离线"));
        assert!(a.armed.is_empty() && a.d.grants.is_empty());
        a.d.rows[0].title = "新文案".into();
        assert!(a.wx_plan(&req).unwrap_err().to_string().contains("已变化"));
        a.d.rows[0] = r.clone();
        a.d.accounts[0].profile += 1;
        assert!(a.wx_plan(&req).unwrap_err().to_string().contains("已变化"));
        let test = |r: &Row| candidate(&a.d, r, &day(1), 1, &now());
        assert!(test(&r));
        assert!(!test(&Row {
            work_id: "77199999".into(),
            ..r.clone()
        }));
        assert!(!test(&Row {
            draft_space: "draft".into(),
            ..r.clone()
        }));
        assert!(!test(&Row {
            confirmed: false,
            ..r.clone()
        }));
        assert!(!test(&Row {
            delivery: "结果待核对".into(),
            ..r.clone()
        }));
        assert!(!candidate(&a.d, &r, &day(1), 2, &now()));
        assert!(!candidate(&a.d, &r, &day(1), 1, &r.time));
    }
    #[test]
    fn committed_results_only_with_distinct_outcomes() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("douyin-publish");
        fs::create_dir(&dir).unwrap();
        let mut db = rusqlite::Connection::open(dir.join("plan.sqlite3")).unwrap();
        let old = Row {
            id: 1,
            confirmed: true,
            delivery: "已开始交接 · 请先核对平台".into(),
            time: "2026-12-25T12:30".into(),
            title: "外套".into(),
            ..Default::default()
        };
        let mut d = Db::default();
        d.rows = vec![old.clone()];
        let mut r = old.clone();
        assert!(result(&old, &r).is_none());
        for (line, word) in [
            (receipts::TIMER, "定时"),
            (receipts::LIVE, "发布成功"),
            ("停在「上传」，工具箱未点击发布，请核对窗口", "失败"),
            ("交接未确认", "待核对"),
            ("", "失败"),
        ] {
            r.delivery = line.into();
            let outcome = result(&old, &r).unwrap();
            assert!(outcome.contains(word));
            let tx = db.transaction().unwrap();
            queue(&tx, &d, 1, &outcome).unwrap();
            tx.commit().unwrap();
        }
        let tx = db.transaction().unwrap();
        queue(&tx, &d, 1, "回滚").unwrap();
        tx.rollback().unwrap();
        let got = events(tmp.path(), 0, 0).unwrap();
        assert_eq!(got.len(), 5);
        assert!(
            events(tmp.path(), got.last().unwrap().0, 0)
                .unwrap()
                .is_empty()
        );
    }
}
