//! An explicit batch is one authorization, never a calendar day or an import.
//! Only the original item ids are counted. These rows have no dispatch authority.
use super::*;
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior, params};
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize)]
struct Item {
    id: u64,
    account: usize,
    name: String,
    day: String,
    // Retain terminal failures even if a user edits or retries before the batch ends.
    failure: Option<String>,
}
#[derive(Default)]
struct Counts {
    total: usize,
    posted: usize,
    scheduled: usize,
    local: usize,
    rollover: usize,
    uncertain: usize,
    blocked: usize,
    cancelled: usize,
    failed: usize,
    reasons: BTreeMap<String, usize>,
}
pub(super) fn selection(rows: &[Row]) -> Vec<u64> {
    rows.iter().map(|r| r.id).collect()
}
fn safe(text: &str, n: usize) -> String {
    text.chars().filter(|c| !c.is_control()).take(n).collect()
}
pub(super) fn preflight(e: &str) -> &'static str {
    for (needle, reason) in [
        ("错过", "已错过原定时间"),
        ("过期", "排期已过期"),
        ("定时时间", "软件定时已失效"),
        ("额度", "挂车额度不足"),
        ("名额", "挂车名额不足"),
        ("下架", "商品已下架或待核实"),
        ("商品", "商品或链接未通过核对"),
        ("账号", "账号或排期信息已变化"),
        ("话题", "话题格式有误"),
        ("素材", "素材或文案已变化"),
        ("时间冲突", "排期时间冲突"),
        ("os error 2", "找不到原视频"),
        ("os error 3", "素材路径不可用"),
    ] {
        if e.contains(needle) {
            return reason;
        }
    }
    "发布预检未通过，请查工作台"
}
fn table(tx: &Transaction) -> R<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS publish_batches_v1(
        seq INTEGER PRIMARY KEY AUTOINCREMENT, body TEXT NOT NULL)",
    )?;
    Ok(())
}
fn read(tx: &Transaction) -> R<Vec<(i64, Vec<Item>)>> {
    let mut stmt = tx.prepare("SELECT seq,body FROM publish_batches_v1 ORDER BY seq")?;
    let mut result = vec![];
    for pair in stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
        let (seq, body) = pair?;
        result.push((seq, serde_json::from_str(&body)?));
    }
    Ok(result)
}
pub(super) fn pending(root: &Path) -> bool {
    let Ok(db) =
        Connection::open_with_flags(root.join("plan.sqlite3"), OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        return false;
    };
    db.query_row("SELECT EXISTS(SELECT 1 FROM publish_batches_v1)", [], |r| {
        r.get(0)
    })
    .unwrap_or(false)
}
pub(super) fn record(tx: &Transaction, d: &Db, ids: &[u64], failed: &[u64], why: &str) -> R<()> {
    if ids.is_empty() && failed.is_empty() {
        return Ok(());
    }
    table(tx)?;
    if !failed.is_empty() {
        remember(tx, failed, why)?;
    }
    if !ids.is_empty() {
        // A new authorization after a cancellation must not attach a new
        // ticket to a previous batch which has not yet been reported.
        for (seq, mut prior) in read(tx)? {
            let mut changed = false;
            for item in &mut prior {
                if ids.contains(&item.id) && item.failure.is_none() {
                    item.failure = Some("已取消".into());
                    changed = true;
                }
            }
            if changed {
                tx.execute(
                    "UPDATE publish_batches_v1 SET body=?1 WHERE seq=?2",
                    params![serde_json::to_string(&prior)?, seq],
                )?;
            }
        }
        let mut items = vec![];
        for id in ids {
            let r = d.rows.iter().find(|r| r.id == *id).ok_or("批次作品缺失")?;
            let a = d.accounts.get(r.a).ok_or("批次账号缺失")?;
            items.push(Item {
                id: *id,
                account: r.a,
                name: safe(&a.nickname, 24),
                day: safe(&r.time, 10),
                failure: (!d.grants.contains_key(id)).then(|| "挂车额度不足，未分配".into()),
            });
        }
        tx.execute(
            "INSERT INTO publish_batches_v1(body) VALUES(?1)",
            [serde_json::to_string(&items)?],
        )?;
    }
    Ok(())
}
pub(super) fn remember(tx: &Transaction, failed: &[u64], why: &str) -> R<()> {
    table(tx)?;
    for (seq, mut batch) in read(tx)? {
        let mut changed = false;
        for item in &mut batch {
            if failed.contains(&item.id) && item.failure.is_none() {
                item.failure = Some(safe(why.trim_start_matches("发布失败 · "), 38));
                changed = true;
            }
        }
        if changed {
            tx.execute(
                "UPDATE publish_batches_v1 SET body=?1 WHERE seq=?2",
                params![serde_json::to_string(&batch)?, seq],
            )?;
        }
    }
    Ok(())
}
impl Counts {
    fn fail(&mut self, s: &str) {
        self.failed += 1;
        *self.reasons.entry(s.to_owned()).or_default() += 1;
    }
    fn line(&self, number: usize, name: &str) -> String {
        let mut line = format!(
            "{}. {} · 共 {} 条\n提交成功 {}（已发布 {}，平台定时 {}） · 失败 {} · 待跨天续交 {}",
            number + 1,
            name,
            self.total,
            self.posted + self.scheduled,
            self.posted,
            self.scheduled,
            self.failed,
            self.rollover
        );
        for (label, n) in [
            ("软件定时", self.local),
            ("待核对", self.uncertain),
            ("暂停待处理", self.blocked),
            ("已取消", self.cancelled),
        ] {
            if n > 0 {
                line += &format!(" · {label} {n}")
            }
        }
        for (why, n) in &self.reasons {
            line += &format!("\n  失败 {n} 条 · {why}")
        }
        line
    }
}
fn render(seq: i64, batch: &[Item], app: &App) -> Option<Vec<String>> {
    let mut counts = BTreeMap::<(usize, &str), Counts>::new();
    let mut days = BTreeSet::new();
    let clock = overnight::clock();
    for item in batch {
        let c = counts.entry((item.account, &item.name)).or_default();
        c.total += 1;
        days.insert(item.day.as_str());
        if let Some(why) = &item.failure {
            if why == "已取消" {
                c.cancelled += 1
            } else {
                c.fail(why)
            }
            continue;
        }
        let Some(r) = app.d.rows.iter().find(|r| r.id == item.id) else {
            c.cancelled += 1;
            continue;
        };
        if let Some(t) = app.d.grants.get(&item.id) {
            if app.worker_stopped || app.blocked(item.id) {
                c.blocked += 1
            } else if t.queued || t.at <= clock {
                return None;
            } else if t.rollover {
                c.rollover += 1
            } else {
                c.local += 1
            }
            continue;
        }
        if r.needs_receipt()
            && !app.worker_stopped
            && app
                .receipt_checks
                .get(&r.id)
                .is_some_and(|(_, next)| next.is_some())
        {
            return None;
        }
        match r.delivery.as_str() {
            receipts::LIVE | recovery::LIVE_CART_PENDING => c.posted += 1,
            receipts::TIMER
            | receipts::TIMER_CART_PENDING
            | "平台提示定时成功"
            | "已人工核对定时" => c.scheduled += 1,
            "" => c.cancelled += 1,
            _ if r.before_click() => c.fail(&safe(
                r.delivery.split('，').next().unwrap_or("未点击发布"),
                38,
            )),
            _ => c.uncertain += 1,
        }
    }
    let date = if days.len() == 1 {
        days.first().unwrap().to_string()
    } else {
        format!("{} 至 {}", days.first()?, days.last()?)
    };
    let header = format!(
        "【一键发布汇总】第 {seq} 批 · {date} · 共 {} 条",
        batch.len()
    );
    let mut parts = vec![];
    let mut body = header.clone();
    for ((i, name), c) in counts {
        let line = c.line(i, name);
        if body.len() + line.len() + 2 > 1700 && body != header {
            parts.push(body);
            body = header.clone();
        }
        for s in line.lines() {
            if body.len() + s.len() + 2 > 1700 {
                parts.push(body);
                body = format!("{header}\n{} {}（续）", i + 1, name)
            }
            body.push('\n');
            body.push_str(s);
        }
    }
    parts.push(body);
    Some(parts)
}
// Remove a finished report and enqueue its stand-alone message atomically.
// No write lock while a publication or its bounded receipt retries are pending.
pub(super) fn flush(root: &Path, app: &App) -> R<bool> {
    if app.busy || app.dispatching.is_some() || !app.queue.is_empty() {
        return Ok(true);
    }
    if !pending(root) {
        return Ok(false);
    }
    let mut db =
        Connection::open_with_flags(root.join("plan.sqlite3"), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.busy_timeout(std::time::Duration::from_millis(100))?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Deferred)?;
    let mut more = false;
    for (seq, batch) in read(&tx)? {
        if let Some(parts) = render(seq, &batch, app) {
            for part in parts {
                remote::enqueue(&tx, &part)?;
            }
            tx.execute("DELETE FROM publish_batches_v1 WHERE seq=?1", [seq])?;
        } else {
            more = true
        }
    }
    tx.commit()?;
    Ok(more)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn setup() -> (tempfile::TempDir, App) {
        let tmp = tempfile::tempdir().unwrap();
        let mut a = App::default();
        a.d = Db::load_at(tmp.path()).unwrap();
        a.d.seq = 12;
        a.d.rows = (1..=9)
            .map(|id| Row {
                id,
                a: usize::from(id > 4),
                time: format!("{}T{:02}:00", day(1), id + 6),
                title: format!("样片{id}"),
                path: PathBuf::from(format!("本机素材{id}")),
                confirmed: true,
                processed: true,
                ..Default::default()
            })
            .collect();
        a.d.save_at(tmp.path()).unwrap();
        for r in &a.d.rows {
            let t = match r.id {
                4 => overnight::Ticket::new(&a.d, r, Some(overnight::reset(overnight::clock()))),
                7 => overnight::Ticket::new(&a.d, r, None),
                8 => continue,
                _ => overnight::Ticket::queued(&a.d, r, overnight::clock()),
            }
            .unwrap();
            a.d.grants.insert(r.id, t);
        }
        a.armed = a.d.grants.clone();
        (tmp, a)
    }
    fn register(root: &Path, a: &App, ids: &[u64]) {
        let mut db = Connection::open(root.join("plan.sqlite3")).unwrap();
        let tx = db.transaction().unwrap();
        record(&tx, &a.d, ids, &[], "").unwrap();
        tx.commit().unwrap();
    }
    fn out(root: &Path) -> Vec<String> {
        let db = Connection::open(root.join("plan.sqlite3")).unwrap();
        let mut stmt = db
            .prepare("SELECT line FROM publish_notices_v1 ORDER BY seq")
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    }
    fn finish(a: &mut App, id: u64, result: &str) {
        a.d.grants.remove(&id);
        a.armed.remove(&id);
        a.d.rows[(id - 1) as usize].delivery = result.into();
    }
    #[test]
    fn exact_scope_deferred_accounts_failure_and_restart() {
        let (tmp, mut a) = setup();
        let root = tmp.path();
        register(root, &a, &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(flush(root, &a).unwrap());
        finish(&mut a, 1, receipts::LIVE);
        finish(&mut a, 2, receipts::TIMER);
        finish(
            &mut a,
            3,
            "停在「填写商品标题」，工具箱未点击发布，请核对窗口",
        );
        finish(&mut a, 5, "发布结果待核对，请勿重复提交");
        finish(&mut a, 6, receipts::TIMER_CART_PENDING);
        a.d.save_at(root).unwrap();
        let mut b = App {
            d: Db::load_at(root).unwrap(),
            ..Default::default()
        };
        b.restore_grants();
        assert!(b.reports_pending);
        assert!(flush(root, &b).unwrap());
        b.receipt_checks.insert(5, (4, None));
        assert!(!flush(root, &b).unwrap());
        assert!(!pending(root));
        assert!(!flush(root, &b).unwrap());
        let lines = out(root);
        assert_eq!(lines.len(), 1);
        let msg = &lines[0];
        println!("{msg}");
        for s in [
            "共 8 条",
            "成功 2（已发布 1，平台定时 1） · 失败 1 · 待跨天续交 1",
            "填写商品标题",
            "成功 1（已发布 0，平台定时 1） · 失败 1 · 待跨天续交 0",
            "软件定时 1",
            "待核对 1",
            "挂车额度不足",
        ] {
            assert!(msg.contains(s), "{msg} missing {s}");
        }
        assert!(!msg.contains("本机素材"));
        assert!(b.armed.contains_key(&9));
    }
    #[test]
    fn no_merge_or_replay_of_two_selections() {
        let (tmp, mut a) = setup();
        let root = tmp.path();
        register(root, &a, &[1, 2]);
        register(root, &a, &[4, 7]);
        assert!(flush(root, &a).unwrap());
        assert_eq!(out(root).len(), 1);
        let mut db = Connection::open(root.join("plan.sqlite3")).unwrap();
        let tx = db.transaction().unwrap();
        remember(&tx, &[1, 2], "发布失败 · 挂车额度不足，未提交").unwrap();
        tx.commit().unwrap();
        finish(&mut a, 1, "");
        finish(&mut a, 2, "");
        a.dispatching = Some(3);
        assert!(flush(root, &a).unwrap());
        a.dispatching = None;
        assert!(!flush(root, &a).unwrap());
        let lines = out(root);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("第 2 批"));
        assert!(lines[1].contains("失败 2 条 · 挂车额度不足"));
    }
    #[test]
    fn rolled_back_batch_never_notifies() {
        let (tmp, a) = setup();
        let root = tmp.path();
        let mut db = Connection::open(root.join("plan.sqlite3")).unwrap();
        let tx = db.transaction().unwrap();
        record(&tx, &a.d, &[4, 7], &[], "").unwrap();
        tx.rollback().unwrap();
        assert!(!pending(root));
    }
    #[test]
    fn long_reports_break_at_accounts_or_lines() {
        let a = App::default();
        let items = (0..64)
            .map(|n| Item {
                id: n,
                account: n as usize,
                name: "长名称测试".repeat(4),
                day: day(0),
                failure: Some("没有商品链接".into()),
            })
            .collect::<Vec<_>>();
        let parts = render(1, &items, &a).unwrap();
        assert!(
            parts.len() > 1
                && parts
                    .iter()
                    .all(|p| p.starts_with("【一键发布汇总】") && p.len() <= 1800)
        );
        assert_eq!(parts.join("").matches("没有商品链接").count(), 64);
        assert!(!preflight("C:\\private\\123.mp4").contains("private"))
    }
}
