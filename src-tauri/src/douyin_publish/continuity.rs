//! Durable, single-use authorizations. SQLite generation and the catalog lease
//! fence competing workbenches. Dispatch consumes a grant in the same commit
//! as the uncertain hand-off marker, BEFORE starting any external operation.
use super::*;
use std::time::{Duration as Wait, Instant};

pub(super) type Grants = std::collections::BTreeMap<u64, overnight::Ticket>;

pub(crate) fn pending(root: &Path) -> bool {
    let path = root.join("douyin-publish/plan.sqlite3");
    if !path.is_file() {
        return false;
    }
    let Ok(db) =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        return false;
    };
    let _ = db.busy_timeout(Wait::from_secs(3));
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM publish_grants_v1 WHERE id=1)",
        [],
        |r| r.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

// Only during a real, explicitly authorized batch. RunOnce is deleted by
// Windows at interactive sign-in. Re-register while unfinished grants exist.
fn startup(enable: bool) -> R<()> {
    if cfg!(any(test, feature = "test-doubles")) {
        return Ok(());
    }
    let root = ROOT.get().ok_or("工作区未准备好")?;
    let exe = std::env::current_exe()?;
    let cmd = format!(
        "\"{}\" --resume-publish --data-root \"{}\"",
        exe.display(),
        root.display()
    );
    if cmd.encode_utf16().count() >= 260 {
        return Err("工具箱路径过长，无法登记登录恢复".into());
    }
    use sha2::{Digest, Sha256};
    let name = format!(
        "AIXKOM-Publish-{:x}",
        Sha256::digest(root.to_string_lossy().as_bytes())
    );
    let user = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    let path = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
    if enable {
        let (key, _) = user.create_subkey(path)?;
        key.set_value(&name, &cmd)?;
    } else if let Ok(key) =
        user.open_subkey_with_flags(path, winreg::enums::KEY_READ | winreg::enums::KEY_SET_VALUE)
        && key.get_value::<String, _>(&name).ok().as_ref() == Some(&cmd)
    {
        key.delete_value(&name)?;
    }
    Ok(())
}

impl Db {
    pub(super) fn claim_delivery(
        &mut self,
        r: &Row,
        due: bool,
        now: chrono::NaiveDateTime,
    ) -> R<()> {
        let ticket = self.grants.get(&r.id).ok_or("没有发布授权")?;
        let stored = self.rows.iter().find(|x| x.id == r.id).ok_or("排期缺失")?;
        if ticket.release(self, stored, now)? != due
            || ticket.release(self, r, now)? != due
            || !stored.work_id.is_empty()
        {
            return Err("发布授权与当前作品不一致".into());
        }
        self.grants.remove(&r.id);
        let pending = self
            .rows
            .iter_mut()
            .find(|x| x.id == r.id)
            .ok_or("排期已移除")?;
        pending.immediate = due;
        pending.submitted_on = now.date().to_string();
        pending.delivery = "已开始交接 · 请先核对平台".into();
        Ok(())
    }
}

impl App {
    pub(super) fn restore_grants(&mut self) {
        self.reports_pending=true;
        self.armed = self.d.grants.clone();
        for row in self.d.rows.iter().filter(|r| r.needs_receipt()) {
            self.receipt_checks.entry(row.id).or_insert((0, Some(Instant::now())));
        }
        if !self.armed.is_empty() && startup(true).is_err() {
            self.pause_reason = "登录恢复登记失败，再次重启后请手动打开工具箱".into();
        }
    }
    pub(super) fn persist_grants(&mut self) -> R<()> {
        self.persist_batch(&[])
    }
    pub(super) fn persist_batch(&mut self,report:&[u64])->R<()>{
        self.save_grants(&[],"",report)
    }
    pub(super) fn persist_grants_with(&mut self,failures:&[u64],reason:&str) -> R<()> {
        self.save_grants(failures,reason,&[])
    }
    fn save_grants(&mut self,failures:&[u64],reason:&str,report:&[u64]) -> R<()> {
        let mut d = self.d.clone();
        d.grants = self.armed.clone();
        if !d.grants.is_empty() && self.d.grants.is_empty() {
            startup(true).map_err(|e| format!("无法登记登录后恢复，未启动发布 · {e}"))?;
        }
        d.save_failures(failures,reason,report)?;
        self.reports_pending |= !report.is_empty();
        self.d = d;
        if self.armed.is_empty() {
            let _ = startup(false);
        }
        Ok(())
    }
    pub(super) fn cancel_grant(&mut self, id: u64) -> R<()> {
        if let Some(t) = self.armed.remove(&id) {
            if let Err(e) = self.persist_grants() {
                self.armed.insert(id, t);
                return Err(e);
            }
        }
        if self.armed.is_empty() {
            self.pause_reason.clear()
        }
        Ok(())
    }
    pub(super) fn authorize(&mut self, list: Vec<Row>, now: chrono::NaiveDateTime) -> R<()> {
        self.allocate_delivery(list, now)?;
        // A single ordered set for queued, local and next-day work. A plain
        // confirmed plan without a ticket can never be started by the worker.
        for r in std::mem::take(&mut self.queue) {
            self.armed
                .insert(r.id, overnight::Ticket::queued(&self.d, &r, now)?);
        }
        self.total = 0;
        Ok(())
    }
    pub(super) fn blocked(&self, id: u64) -> bool {
        self.d.rows.iter().find(|r| r.id == id).is_some_and(|r|
            self.d.rows.iter().any(|x| x.blocks_delivery(r)))
    }
    pub(super) fn receipt_retry(&mut self, id: u64) {
        let (attempt, at) = self.receipt_checks.entry(id).or_default();
        *at = [5, 20, 60].get(*attempt).map(|s| Instant::now() + Wait::from_secs(*s));
        *attempt += 1;
    }
    pub(super) fn pump(&mut self, proxy: Proxy) -> R<bool> {
        if self.worker_stopped || self.busy || self.syncing.is_some() || self.dispatching.is_some()
        {
            return Ok(false);
        }
        let clock=overnight::clock();
        let due=self.due(clock);
        // Only the first read gets priority between queued uploads. Never
        // spend a local timer's dispatch window waiting for a network read.
        if due.is_none() || self.may_check_between_uploads(clock) {
            let now = Instant::now();
            let next = self.d.rows.iter().filter(|r| r.needs_receipt()).filter_map(|r| {
                let (attempt, at) = self.receipt_checks.get(&r.id)?;
                if due.is_some() && *attempt!=1 {return None}
                at.filter(|t| *t <= now).map(|t| (t, r.id, r.a))
            }).min();
            if let Some((_, _, account)) = next {
                let ids=self.d.rows.iter().filter(|r|r.a==account && r.needs_receipt() &&
                    self.receipt_checks.get(&r.id).is_some_and(|(_,at)|at.is_some_and(|t|t<=now)))
                    .map(|r|r.id).collect();
                self.reconcile(ids, vec![], proxy)?;
                return Ok(true);
            }
        }
        let Some(id)=due else {return Ok(false)};
        let a=self.armed[&id].account;
        if self.d.rows.iter().any(|r|r.id==id&&r.linked()) && a<self.d.accounts.len() && !cfg!(any(test,feature="test-doubles")) {
            if self.waiting_scan(a){return Ok(false)}
            if self.cart_stale(a){
                self.scan_cart(proxy,vec![a]);
                self.msg="提交前正在核对该账号挂车名额".into();
                return Ok(true)
            }
            // If the current day's headroom has shrunk, move the last
            // queued works to tomorrow first. Never change public time or
            // move a fixed local timer. Persist before any dispatch.
            if self.rebudget(a,overnight::clock())?{return Ok(true)}
        }
        if let Err(e) = self.launch_due(id, proxy) {
            self.queue.clear();
            // Preflight failed. Never retry a changed or expired item automatically.
            self.armed.remove(&id);
            let why=batch_report::preflight(&e.to_string());
            self.persist_grants_with(&[id],&format!("发布失败 · {why}"))?;
            self.pause_reason = format!("自动提交未执行 · {e} · 已保留排期");
            self.msg = self.pause_reason.clone();
        }
        Ok(true)
    }
    pub(super) fn fail_worker(&mut self, message: String) {
        self.busy = false;
        self.dispatching = None;
        self.queue.clear();
        self.armed = self.d.grants.clone();
        self.worker_stopped = true;
        self.receipt_checks.clear();
        self.pause_reason = message.clone();
        self.msg = message;
    }
}
pub(super) fn consumed(d: &Db) {
    if d.grants.is_empty() {
        let _ = startup(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn clock() -> chrono::NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 24)
            .unwrap()
            .and_hms_milli_opt(18, 46, 0, 123)
            .unwrap()
    }
    fn batch() -> App {
        let mut a = App::default();
        a.d.seq = 14;
        a.d.rows = (1..=12)
            .map(|id| {
                let mut r = Row {
                    id,
                    confirmed: true,
                    kind: 1,
                    title: "外套 实测".into(),
                    tags: "#穿搭".into(),
                    product: "7000000000000000003".into(),
                    cart: "短款外套".into(),
                    len: 23,
                    time: format!("2026-12-25T{:02}:00", id * 3 + 3),
                    ..Default::default()
                };
                if id > 6 {
                    r.time = format!("2026-12-24T{:02}:00", id);
                    r.submitted_on = "2026-12-24".into();
                    r.delivery = receipts::TIMER.into();
                }
                r
            })
            .collect();
        a
    }
    fn read(path: &Path) -> App {
        let mut a = App {
            d: Db::load_at(path).unwrap(),
            ..Default::default()
        };
        a.restore_grants();
        a
    }
    fn proof(a: &App) -> Value {
        json!({"workId":"7777777777777777777","scheduled":true,"handle":a.d.accounts[0].handle,
            "seconds":23,"slot":"2026-12-25T06:00","cart":"短款外套","caption":"外套实测#穿搭","cartIdMissing":true})
    }
    #[test]
    fn partial_cart_proof_is_not_an_inferred_link() {
        let a = batch();
        let mut r = a.d.rows[0].clone();
        let account = &a.d.accounts[0];
        for (k, v) in [
            ("seconds", json!(24)),
            ("cart", json!("其他")),
            ("slot", json!("2026-12-25T07:00")),
            ("caption", json!("不同")),
            ("productId", json!("7000000000000000004")),
            ("scheduled", json!(false)),
        ] {
            let mut p = proof(&a);
            p[k] = v;
            assert!(!r.record_work(&p, account))
        }
        assert!(r.record_work(&proof(&a), account));
        assert!(r.platform_confirmed() && !r.uncertain());
        assert_eq!(r.delivery, receipts::TIMER_CART_PENDING);
    }
    #[test]
    fn independent_authorized_slots_survive_missing_receipt() {
        let mut a = batch();
        for r in &mut a.d.rows {
            r.title = format!("独立作品{}", r.id);
            r.stamp = format!("test-{}", r.id);
        }
        let now = clock();
        a.authorize(a.deliverable(), now).unwrap();
        a.d.grants = a.armed.clone();
        let first = a.d.rows[0].clone();
        a.d.claim_delivery(&first, false, now).unwrap();
        a.restore_grants();
        assert_eq!(a.due(now), Some(2));
        let other = a.d.rows[1].clone();
        assert!(a.armed[&2].release(&a.d, &other, now).is_ok());
        assert!(a.d.claim_delivery(&first, false, now).is_err());
        for x in [
            Row { stamp: first.stamp.clone(), ..other.clone() },
            Row { title: first.title.clone(), ..other.clone() },
            Row { time: first.time.clone(), ..other.clone() },
        ] { assert!(a.d.rows[0].blocks_delivery(&x)); }
        a.d.rows[0].delivery = "停在「等待视频上传完成」，工具箱未点击发布，请核对窗口".into();
        assert!(!a.d.rows[0].needs_receipt());
        assert_eq!(a.due(now), Some(2));
        a.d.rows[0].delivery = "停在「发布账号不符」，工具箱未点击发布，请核对窗口".into();
        assert!(a.due(now).is_none());
    }
    #[test]
    fn repeated_receipt_checks_stop_with_grants_intact() {
        let mut a = batch();
        a.authorize(a.deliverable(), clock()).unwrap();
        for _ in 0..3 {
            a.receipt_retry(1);
            assert!(a.receipt_checks[&1].1.is_some())
        }
        a.receipt_retry(1);
        assert!(a.receipt_checks[&1].1.is_none());
        assert_eq!(a.armed.len(), 6);
    }
    #[test]
    fn changed_plan_profile_or_unapproved_row_cannot_be_claimed() {
        let mut a = batch();
        a.authorize(a.deliverable(), clock()).unwrap();
        a.d.grants = a.armed.clone();
        let r = a.d.rows[0].clone();
        a.d.rows[0].title.push('改');
        assert!(a.d.claim_delivery(&r, false, clock()).is_err());
        a.d.rows[0] = r.clone();
        a.d.accounts[0].profile += 1;
        assert!(a.d.claim_delivery(&r, false, clock()).is_err());
        assert!(
            a.d.claim_delivery(&a.d.rows[8].clone(), false, clock())
                .is_err()
        );
        assert_eq!(a.d.grants.len(), 6);
    }

    #[cfg(feature = "test-doubles")]
    #[test]
    #[ignore = "dedicated SQLite process, isolated temporary data root"]
    fn crash_and_resume_offline() {
        let dir = tempfile::tempdir().unwrap();
        ROOT.set(dir.path().into()).unwrap();
        let root = home();
        fs::create_dir_all(&root).unwrap();
        let now = clock();
        let reset = overnight::reset(now);
        let mut a = batch();
        let _ = Db::load_at(&root).unwrap();
        a.d.generation
            .set(Db::load_at(&root).unwrap().generation.get());
        a.d.save().unwrap();
        assert!(!pending(dir.path()));
        assert!(read(&root).armed.is_empty());
        a.authorize(a.deliverable(), now).unwrap();
        a.persist_grants().unwrap();
        assert!(pending(dir.path()));
        // A legacy shop sync replaces the settings blob without knowing about grants.
        let db = rusqlite::Connection::open(root.join("plan.sqlite3")).unwrap();
        db.execute("UPDATE settings SET generation=generation+1, body=json_remove(body, '$.publishGrantsV1') WHERE id=1",[]).unwrap();
        drop(db);
        let mut a = read(&root);
        assert_eq!(a.armed.len(), 6);
        assert_eq!(a.armed.values().filter(|t| t.queued).count(), 4);
        assert_eq!(a.armed.values().filter(|t| t.rollover).count(), 2);
        assert_eq!(a.due(now), Some(1));
        assert!(a.deliverable().is_empty());
        let stale = a.d.clone();
        a.d.claim_delivery(&a.d.rows[0].clone(), false, now)
            .unwrap();
        a.d.save().unwrap();
        assert!(stale.save().is_err());
        let mut a = read(&root);
        assert_eq!(a.armed.len(), 5);
        assert!(a.d.rows[0].needs_receipt());
        assert_eq!(a.due(reset), None);
        assert!(a.d.claim_delivery(&stale.rows[0], false, now).is_err());
        let (tx, _rx) = mpsc::channel();
        let proxy = Proxy(Arc::new(tx));
        a.checking_receipts = vec![1];
        a.finish_receipts(vec![], vec![], vec![], proxy.clone()).unwrap();
        assert!(a.receipt_checks[&1].1.is_some());
        assert_eq!(a.due(reset), None);
        a.checking_receipts = vec![1];
        a.finish_receipts(vec![(1, proof(&a))], vec![], vec![], proxy)
            .unwrap();
        assert_eq!(a.due(now), Some(2));
        for id in 2..=4 {
            let mut a = read(&root);
            assert_eq!(a.due(now), Some(id));
            let r = a.d.rows[id as usize - 1].clone();
            a.d.claim_delivery(&r, false, now).unwrap();
            a.d.save().unwrap();
            a.d.rows[id as usize - 1].delivery = receipts::TIMER.into();
            a.d.save_rows(&[id]).unwrap();
        }
        let mut a = read(&root);
        assert_eq!(a.due(reset - Duration::seconds(1)), None);
        assert_eq!(a.due(reset), Some(5));
        assert_eq!(a.d.rows[4].time, "2026-12-25T18:00");
        assert_eq!(a.d.rows[0].delivery, receipts::TIMER_CART_PENDING);
        a.cancel_grant(5).unwrap();
        let mut a = read(&root);
        assert_eq!(a.due(reset), Some(6));
        assert_eq!(a.d.rows[5].time, "2026-12-25T21:00");
        a.cancel_grant(6).unwrap();
        assert!(!pending(dir.path()));
        assert!(read(&root).armed.is_empty());
    }
}
