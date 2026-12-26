//! A conservative estimate, not a platform quota API. Never grant or submit here.
use super::*;
use chrono::{DateTime, NaiveDateTime, Utc};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub(super) type Ledger = BTreeMap<String, Observation>;
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Observation {
    checked: String,
    pub(super) complete: bool,
    items: BTreeMap<String, Seen>,
}
impl Observation {
    pub(super) fn summary(&self)->&str {
        if self.complete && self.checked.starts_with(&super::day(0)) {&self.checked} else {"未完整核对今日数据"}
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Seen {
    day: String,
    slot: String,
    hash: String,
    estimated: bool,
}
#[derive(Deserialize)]
pub(super) struct Report {
    complete: bool,
    items: Vec<Item>,
}
#[derive(Deserialize)]
struct Item {
    id: String,
    t: i64,
    scheduled: bool,
    caption: String,
}
pub(super) struct Update {
    pub(super) key: String,
    status: Option<String>,
    result: Option<Report>,
}
pub(super) fn login_request(a:&Account)->R<Value>{
    let start=since(overnight::clock(),a.quota.tier==1);
    let t=NaiveDate::parse_from_str(&start,"%Y-%m-%d")?.and_hms_opt(0,0,0)
        .ok_or("额度日期无效")?.and_utc().timestamp()-28800;
    Ok(json!({"receiptOnly":true,"cartScan":true,"withPortrait":true,"handle":a.handle,"since":t}))
}
pub(super) fn login_report(a:&Account,report:Value)->Update{
    Update{key:key(a),status:Some(a.nickname.clone()),result:serde_json::from_value(report).ok()}
}
pub(super) fn key(a: &Account) -> String {
    format!("{}:{}", a.profile, a.handle)
}
fn compact(text: &str) -> String {
    let s: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(*c, '\u{200b}' | '\u{feff}'))
        .collect();
    format!("{:x}", Sha256::digest(s.as_bytes()))
}
fn local(sec: i64) -> Option<NaiveDateTime> {
    DateTime::<Utc>::from_timestamp(sec, 0)?
        .naive_utc()
        .checked_add_signed(Duration::hours(8))
}
fn since(now: NaiveDateTime, weekly: bool) -> String {
    quota::period(&now.date().to_string(), weekly)
}
impl Observation {
    fn merge(&mut self, report: Report, now: NaiveDateTime) {
        let keep = since(now, true);
        self.items.retain(|_, v| v.day >= keep);
        self.complete = report.complete;
        self.checked = now.format("%Y-%m-%d %H:%M:%S").to_string();
        for r in report.items {
            let Some(public) = local(r.t) else {
                self.complete = false;
                continue;
            };
            if r.id.len() < 5 || r.id.len() > 22 || !r.id.bytes().all(|x| x.is_ascii_digit()) {
                self.complete = false;
                continue;
            }
            // A scheduled work exposes public_time as create_time. The high bits
            // approximate object creation, never proof of a platform deduction.
            let created =
                r.id.parse::<u64>()
                    .ok()
                    .and_then(|id| local((id >> 32) as i64))
                    .filter(|t| {
                        *t <= now + Duration::minutes(5)
                            && *t <= public + Duration::minutes(5)
                            && *t >= public - Duration::days(16)
                    });
            let stamp = if r.scheduled {
                if created.is_none() {
                    self.complete = false
                }
                created.unwrap_or_else(|| now.min(public))
            } else {
                public
            };
            let day = stamp.date().to_string();
            if day < keep || day > now.date().to_string() {
                continue;
            }
            self.items.insert(
                r.id,
                Seen {
                    day,
                    slot: public.format("%Y-%m-%dT%H:%M").to_string(),
                    hash: compact(&r.caption),
                    estimated: r.scheduled,
                },
            );
        }
    }
}
impl Db {
    pub(super) fn cart_totals(&self, a: usize, date: &str) -> (usize, usize, usize) {
        let account = &self.accounts[a];
        let q = &account.quota;
        let mut counts = BTreeMap::<String, usize>::new();
        let mut estimates = 0;
        if let Some(scan) = self.scans.get(&key(account)) {
            let local: Vec<_> = self
                .rows
                .iter()
                .filter(|x| x.a == a && x.linked() && !x.delivery.is_empty() && !x.before_click())
                .collect();
            let mut matched = BTreeSet::new();
            for (id, item) in &scan.items {
                if !q.same(&item.day, date) {
                    continue;
                }
                if local.iter().any(|x| x.work_id == *id) {
                    continue;
                }
                let mut candidates = local.iter().filter(|r| {
                    r.work_id.is_empty()
                        && !matched.contains(&r.id)
                        && !r.title.is_empty()
                        && r.time == item.slot
                        && compact(&recovery::caption(r)) == item.hash
                });
                if let Some(row) = candidates.next()
                    && candidates.next().is_none()
                {
                    matched.insert(row.id);
                    continue;
                }
                *counts.entry(item.day.clone()).or_default() += 1;
                estimates += usize::from(item.estimated);
            }
        }
        let automatic = counts.values().sum::<usize>();
        // Manual input is a total for other channels, not an extra delta.
        let mut total = automatic;
        for (d, n) in &q.external {
            if q.same(d, date) {
                total += n.saturating_sub(*counts.get(d).unwrap_or(&0));
            }
        }
        (total, automatic, estimates)
    }
}
impl App {
    pub(super) fn scan_info(&self, i: usize) -> Value {
        let k = key(&self.d.accounts[i]);
        let o = self.d.scans.get(&k);
        json!({"loading":self.scanning.contains(&k),"failed":self.scan_errors.contains(&k),
          "updated":self.quota_updates.get(&k),
          "verifying":self.d.rows.iter().any(|r|r.a==i && self.checking_receipts.contains(&r.id)),
          "sending":self.dispatching.is_some_and(|id|self.d.rows.iter().any(|r|r.a==i && r.id==id && r.linked())),
      "checked":o.map(|x|&x.checked),"complete":o.is_some_and(|x|x.complete)})
    }
    pub(super) fn may_check_between_uploads(&self, clock: NaiveDateTime) -> bool {
        self.scanning.is_empty() && self.armed.values().all(|t| {
            if t.queued || t.rollover {
                // Leave room for a platform timer close to the two-hour boundary.
                timing::seconds(&t.time, clock).is_ok_and(|secs| secs > timing::LOCAL_WINDOW + 120)
            } else {
                t.at > clock + Duration::minutes(2)
            }
        })
    }

    // A result changes the local ledger immediately, even when the platform
    // has not indexed the work. Only fetch the account that actually changed.
    pub(super) fn quota_changed(&mut self, ids:&[u64], refresh:bool, p:Proxy) {
        let accounts=self.d.rows.iter().filter(|r|ids.contains(&r.id))
            .map(|r|r.a).collect::<BTreeSet<_>>();
        let mut jobs=Vec::new();
        for i in accounts {
            let k=key(&self.d.accounts[i]);
            self.quota_updates.insert(k.clone(),overnight::clock().format("%Y-%m-%d %H:%M:%S").to_string());
            if !refresh {continue}
            if self.waiting_scan(i) {
                self.scan_again.insert(k);
            } else {
                jobs.push(i);
            }
        }
        if !jobs.is_empty() {self.scan_cart(p,jobs)}
    }

    // Periodic reads only on the visible workbench. Stagger profiles so idle
    // refreshes don't monopolize the read lane or queue behind an active batch.
    fn idle_scan(&self, now:NaiveDateTime)->Option<usize>{
        if !matches!(self.page,0|3) || self.busy || self.worker_stopped || self.dispatching.is_some()
            || self.syncing.is_some() || !self.modal.is_empty() || !self.scanning.is_empty()
            || !self.queue.is_empty() || self.armed.values().any(|t|t.at<=now+Duration::minutes(3))
            || self.d.rows.iter().any(|r| r.needs_receipt() && self.receipt_checks.get(&r.id).is_some_and(|x|x.1.is_some()))
        {return None}
        self.d.accounts.iter().enumerate().filter(|(_,a)|a.profile>0 && valid_handle(&a.handle))
            .find_map(|(i,a)|{
                let k=key(a);
                let minutes=if self.scan_errors.contains(&k) && !matches!(self.health(i,now).1,"需要登录"|"需要验证"|"账号不符"){3}else{10};
                self.scan_attempted.get(&k).is_none_or(|t|t.date()!=now.date() || now<*t || now-*t>=Duration::minutes(minutes)).then_some(i)
            })
    }
    pub(super) fn refresh_visible_quota(&mut self,p:Proxy)->bool{
        if cfg!(any(test,feature="test-doubles")){return false}
        if let Some(i)=self.idle_scan(overnight::clock()){
            self.scan_cart(p,vec![i]);
            return self.waiting_scan(i)
        }
        false
    }
    pub(super) fn accept_scan(&mut self,u:Update,p:Proxy){
        let next=self.scan_again.remove(&u.key).then(|| self.d.accounts.iter().position(|a|key(a)==u.key)).flatten();
        self.finish_cart(u);
        if let Some(i)=next{self.scan_cart(p,vec![i])}
    }

    pub(super) fn scan_cart(&mut self, p: Proxy, accounts: Vec<usize>) {
        if cfg!(any(test, feature = "test-doubles")) {
            return;
        }
        let jobs: Vec<_> = accounts
            .into_iter()
            .filter_map(|i| self.d.accounts.get(i))
            .filter(|a| valid_handle(&a.handle) && a.profile > 0 && self.scanning.insert(key(a)))
            .cloned()
            .collect();
        if jobs.is_empty() {
            return;
        }
        std::thread::spawn(move || {
            for a in jobs {
                let k = key(&a);
                let checked = std::panic::catch_unwind(|| -> R<_> {
                    let mut request=login_request(&a)?;
                    request.as_object_mut().unwrap().remove("withPortrait");
                    request["withIdentity"]=json!(true);
                    let mut v=services::receipt(&a,request)?;
                    if v["handle"]!=a.handle {return Err("登录账号不符".into())}
                    let name=v["nickname"].as_str().filter(|s|!s.is_empty()).unwrap_or(&a.nickname).to_owned();
                    Ok((name,serde_json::from_value::<Report>(v["report"].take()).ok()))
                });
                let (name,result)=match checked {
                    Ok(Ok(pair))=>pair,
                    Ok(Err(e))=>(health::failure(&e.to_string()),None),
                    Err(_)=>(health::failure(""),None)
                };
                if p.send_event(Msg::Cart(Update { key: k, result, status:Some(name) })).is_err() {
                    break;
                }
            }
        });
    }
    pub(super) fn finish_cart(&mut self, u: Update) {
        self.scanning.remove(&u.key);
        if !self.d.accounts.iter().any(|a| key(a) == u.key) {
            return;
        }
        if let Some(status)=u.status {self.record_health(&u.key,status,overnight::clock());}
        if let Some(r) = u.result {
            self.scan_errors.remove(&u.key);
            self.d
                .scans
                .entry(u.key.clone())
                .or_default()
                .merge(r, overnight::clock());
            if self.d.save_scans().is_err() {
                self.scan_errors.insert(u.key.clone());
            }
        } else {
            self.scan_errors.insert(u.key.clone());
        }
        self.scan_attempted.insert(u.key, overnight::clock());
    }
    pub(super) fn cart_stale(&self, a: usize) -> bool {
        let now = overnight::clock();
        self.scan_attempted
            .get(&key(&self.d.accounts[a]))
            .is_none_or(|at| {
                at.date() != now.date() || now < *at || now - *at > Duration::minutes(3)
            })
    }
    pub(super) fn waiting_scan(&self, a: usize) -> bool {
        self.scanning.contains(&key(&self.d.accounts[a]))
    }
}

impl App {
    pub(super) fn rebudget(&mut self, a: usize, now: NaiveDateTime) -> R<bool> {
        let day = now.date().to_string();
        let q = &self.d.accounts[a].quota;
        let mut queued = Vec::new();
        let mut fixed = Vec::new();
        for (id, t) in &self.armed {
            if t.account != a
                || !t.linked
                || (t.at > now && !q.same(&t.at.date().to_string(), &day))
            {
                continue;
            }
            if t.queued || t.rollover {
                queued.push((t.time.clone(), *id))
            } else {
                fixed.push((t.time.clone(), *id))
            }
        }
        let slots = self.d.remaining(a, &day);
        let free = slots.saturating_sub(fixed.len());
        if fixed.len() <= slots && queued.len() <= free {
            return Ok(false);
        }
        queued.sort();
        let next = overnight::reset(now);
        let mut later = self.available(a, &next.date().to_string());
        let mut deferred = 0;
        let mut failures=vec![];
        let mut left = 0;
        fixed.sort();
        for (_, id) in fixed.into_iter().skip(slots) {
            self.armed.remove(&id);
            failures.push(id); left += 1;
        }
        for (_, id) in queued.into_iter().skip(free) {
            let t = &self.armed[&id];
            let when = NaiveDateTime::parse_from_str(&t.time, "%Y-%m-%dT%H:%M")?;
            if !t.rollover && later > 0 && when.date() >= next.date() && t.at.date() == now.date() {
                let r = self.d.rows.iter().find(|r| r.id == id).ok_or("排期缺失")?;
                t.release(&self.d, r, now)?;
                let platform = when > next && !timing::local(&t.time, next);
                self.armed.insert(
                    id,
                    overnight::Ticket::new(&self.d, r, platform.then_some(next))?,
                );
                later -= 1;
                deferred += 1;
            } else {
                self.armed.remove(&id);
                failures.push(id); left += 1;
            }
        }
        self.persist_grants_with(&failures,"发布失败 · 挂车额度不足，未提交")?;
        self.msg = format!(
            "挂车可用名额减少，{} 条改为跨天处理，{} 条保留原排期未提交",
            deferred, left
        );
        if left > 0 {
            self.pause_reason = self.msg.clone();
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn clock() -> NaiveDateTime {
        NaiveDateTime::parse_from_str("2026-12-24T08:00", "%Y-%m-%dT%H:%M").unwrap()
    }
    fn cart(id: u64, when: NaiveDateTime) -> Item {
        let t = when.and_utc().timestamp() - 28800;
        Item {
            id: (((clock().and_utc().timestamp() - 28800) as u64) << 32 | id).to_string(),
            t,
            scheduled: true,
            caption: format!("视频 {id} #穿搭"),
        }
    }
    fn fill(d: &mut Db, n: u64, when: NaiveDateTime) {
        let set = d.scans.entry(key(&d.accounts[0])).or_default();
        set.merge(
            Report {
                complete: true,
                items: (1..=n).map(|id| cart(id, when)).collect(),
            },
            clock(),
        );
    }
    fn row(id: u64) -> Row {
        Row {
            id,
            kind: 1,
            attach: Some(true),
            time: format!("2026-12-24T{:02}:00", 8 + id),
            title: format!("视频 {id}"),
            tags: "#穿搭".into(),
            ..Default::default()
        }
    }
    #[test]
    fn scans_only_idle_visible_workbench_and_coalesces_updates() {
        let mut a=App::default();
        let t=clock();
        a.d.rows.push(row(1));
        let k=key(&a.d.accounts[0]);
        a.scan_attempted.insert(k.clone(),t);
        a.scan_attempted.insert(key(&a.d.accounts[1]),t);
        assert_eq!(a.idle_scan(t+Duration::minutes(9)),None);
        assert_eq!(a.idle_scan(t+Duration::minutes(10)),Some(0));
        a.page=3;
        assert_eq!(a.idle_scan(t+Duration::minutes(10)),Some(0));
        a.page=1;
        assert_eq!(a.idle_scan(t+Duration::minutes(11)),None);
        a.page=0;a.busy=true;
        assert_eq!(a.idle_scan(t+Duration::minutes(11)),None);
        a.busy=false;
        a.scanning.insert(k.clone());
        let proxy=Proxy(Arc::new(mpsc::channel().0));
        for _ in 0..2{a.quota_changed(&[1],true,proxy.clone())}
        assert_eq!(a.scan_again.len(),1);
        assert_eq!(a.scan_info(0)["loading"],true);
        assert!(a.scan_info(0)["updated"].is_string());
        assert!(a.scan_info(1)["updated"].is_null());
        a.accept_scan(Update{key:k,status:None,result:None},proxy);
        assert!(a.scan_again.is_empty());
        assert!(a.scanning.is_empty());
        assert!(a.armed.is_empty());
    }
    #[test]
    fn queued_read_never_delays_a_close_timer(){
        let mut a=App::default();
        let mut r=row(1);
        let t=clock();
        r.time="2026-12-24T15:00".into();
        a.armed.insert(1,overnight::Ticket::queued(&a.d,&r,t).unwrap());
        assert!(a.may_check_between_uploads(t));
        let mut local=row(2);local.time="2026-12-24T08:01".into();
        a.armed.insert(2,overnight::Ticket::new(&a.d,&local,None).unwrap());
        assert!(!a.may_check_between_uploads(t));
        assert_eq!(a.idle_scan(t),None);
    }
    #[test]
    fn manual_five_duplicates_and_other_accounts() {
        let mut d = Db::default();
        let date = "2026-12-24";
        fill(&mut d, 5, clock());
        fill(&mut d, 5, clock());
        assert_eq!(d.remaining(0, date), 5);
        assert_eq!(d.remaining(1, date), 10);
        d.accounts[0].quota.external.insert(date.into(), 5);
        assert_eq!(d.remaining(0, date), 5);
        d.accounts[0].quota.external.insert(date.into(), 6);
        assert_eq!(d.remaining(0, date), 4);
        d.accounts[0].quota.external.clear();
        let mut r = row(1);
        r.work_id = cart(1, clock()).id;
        r.delivery = receipts::TIMER.into();
        r.submitted_on = date.into();
        d.rows.push(r);
        assert_eq!(d.cart_totals(0, date).1, 4);
        assert_eq!(d.remaining(0, date), 5);
        d.accounts[0].profile = 8;
        assert_eq!(d.cart_totals(0, date).1, 0);
    }
    #[test]
    fn scheduled_uses_submission_period_without_recounting_manual_confirmations() {
        let mut d = Db::default();
        let when = clock() + Duration::hours(25);
        fill(&mut d, 5, when);
        assert_eq!(d.remaining(0, "2026-12-24"), 5);
        assert_eq!(d.remaining(0, "2026-12-25"), 10);
        let mut r = row(1);
        r.time = "2026-12-25T09:00".into();
        r.delivery = "已人工核对定时".into();
        r.submitted_on = "2026-12-24".into();
        d.rows.push(r);
        assert_eq!(d.remaining(0, "2026-12-24"), 5);
        d.accounts[0].quota.tier = 1;
        assert_eq!(d.remaining(0, "2026-12-25"), 0);
        assert_eq!(d.remaining(0, "2026-12-28"), 1);
    }
    #[test]
    fn newly_detected_manual_cart_keeps_first_five_and_excludes_unlinked() {
        let mut a = App::default();
        let d = &mut a.d;
        d.rows = (1..=7).map(row).collect();
        d.rows[6].attach = Some(false);
        fill(d, 5, clock());
        for r in &d.rows {
            assert_eq!(d.cart_block(r).is_some(), r.id == 6);
        }
        for r in &mut d.rows {
            r.confirmed = true
        }
        a.authorize(a.d.rows.clone(), clock()).unwrap();
        assert_eq!(a.armed.len(), 6);
        assert!(!a.armed.contains_key(&6));
        assert!(!a.armed[&1].queued);
        assert!(a.armed[&5].queued);
        assert!(a.armed[&7].queued);
        assert_eq!(a.available(0, "2026-12-24"), 0);
    }
    #[test]
    fn yesterday_items_and_unknown_results_never_clear_cache() {
        let mut a = App::default();
        fill(&mut a.d, 5, clock());
        let k = key(&a.d.accounts[0]);
        let mut old = cart(8, clock() - Duration::days(1));
        old.scheduled = false;
        a.d.scans.get_mut(&k).unwrap().merge(
            Report {
                complete: false,
                items: vec![old],
            },
            clock(),
        );
        a.finish_cart(Update {
            key: k,
            status: None,
            result: None,
        });
        assert_eq!(a.d.remaining(0, "2026-12-24"), 5);
        assert_eq!(a.scan_info(0)["failed"], true);
    }

    #[cfg(feature = "test-doubles")]
    #[test]
    #[ignore = "uses a dedicated temporary SQLite process"]
    fn external_after_authorization() {
        let dir = tempfile::tempdir().unwrap();
        ROOT.set(dir.path().into()).unwrap();
        let root = home();
        fs::create_dir_all(&root).unwrap();
        let mut a = App {
            d: Db::load_at(&root).unwrap(),
            ..Default::default()
        };
        a.d.seq = 6;
        a.d.rows = (1..=6)
            .map(|id| {
                let mut r = row(id);
                r.time = format!("2026-12-25T{:02}:00", 3 * id);
                r.confirmed = true;
                r
            })
            .collect();
        a.authorize(a.d.rows.clone(), clock()).unwrap();
        a.persist_grants().unwrap();
        assert_eq!(a.armed.len(), 6);
        fill(&mut a.d, 5, clock());
        a.d.save_scans().unwrap();
        assert!(a.rebudget(0, clock()).unwrap());
        let d = Db::load_at(&root).unwrap();
        assert_eq!(d.remaining(0, "2026-12-24"), 5);
        assert_eq!(d.grants.values().filter(|t| t.queued).count(), 5);
        assert_eq!(d.grants[&6].at, overnight::reset(clock()));
        assert_eq!(d.grants[&6].time, "2026-12-25T18:00");
        assert!(d.rows.iter().all(|r| r.delivery.is_empty()));
    }
}
