//! A publish click may reserve one additional submission day. The original
//! public time is immutable. Only explicit grants are restored.
use super::*;
use chrono::NaiveDateTime;
use std::collections::BTreeMap;

pub(super) fn clock() -> NaiveDateTime {
    chrono::Utc::now()
        .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
        .naive_local()
}

pub(super) fn reset(now: NaiveDateTime) -> NaiveDateTime {
    now.date().succ_opt().unwrap().and_hms_opt(0, 5, 0).unwrap()
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Ticket {
    #[serde(with = "datetime")]
    pub at: NaiveDateTime,
    pub rollover: bool,
    pub time: String,
    pub account: usize,
    #[serde(default)]
    pub queued: bool,
    pub(super) linked: bool,
    profile: usize,
    handle: String,
    approved: Vec<u8>,
}

mod datetime {
    use super::*;
    pub fn serialize<S: serde::Serializer>(time: &NaiveDateTime, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&time.to_string())
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<NaiveDateTime, D::Error> {
        NaiveDateTime::parse_from_str(&String::deserialize(d)?, "%Y-%m-%d %H:%M:%S%.f")
            .map_err(serde::de::Error::custom)
    }
}

fn fingerprint(d: &Db, r: &Row) -> R<Vec<u8>> {
    use sha2::{Digest, Sha256};
    let link = r.product(d).map(|p| (&p.id, &p.url, &p.name));
    Ok(Sha256::digest(serde_json::to_vec(&(r, link))?).to_vec())
}

impl Ticket {
    pub(super) fn new(d: &Db, r: &Row, rollover: Option<NaiveDateTime>) -> R<Self> {
        let a = d.accounts.get(r.a).ok_or("绑定账号缺失")?;
        let target = NaiveDateTime::parse_from_str(&r.time, "%Y-%m-%dT%H:%M")?;
        Ok(Self {
            at: rollover.unwrap_or(target),
            rollover: rollover.is_some(),
            time: r.time.clone(),
            account: r.a,
            queued: false,
            linked: r.linked(),
            profile: a.profile,
            handle: a.handle.clone(),
            approved: fingerprint(d, r)?,
        })
    }
    pub(super) fn queued(d: &Db, r: &Row, now: NaiveDateTime) -> R<Self> {
        let mut t = Self::new(d, r, None)?;
        t.queued = true;
        t.at = now;
        Ok(t)
    }
    pub(super) fn release(&self, d: &Db, r: &Row, now: NaiveDateTime) -> R<bool> {
        let a = d.accounts.get(r.a).ok_or("绑定账号缺失")?;
        if self.account != r.a
            || self.profile != a.profile
            || self.handle != a.handle
            || !r.confirmed
            || !(r.delivery.is_empty() || r.can_resume())
            || self.approved != fingerprint(d, r)?
        {
            return Err("账号、排期或作品有变化，请重新核对".into());
        }
        if d.rows.iter().any(|x| x.blocks_delivery(r)) {
            return Err("关联作品仍待核对，未重复提交".into());
        }
        if now < self.at {
            return Err("尚未到授权时间".into());
        }
        if self.rollover || self.queued {
            if timing::seconds(&r.time, now)? <= 0 {
                return Err("已错过续交窗口，未改为立即发布".into());
            }
            Ok(false)
        } else if now - self.at <= Duration::minutes(5) {
            Ok(true)
        } else {
            Err("已错过软件定时时间，请重新排期".into())
        }
    }
}

impl App {
    pub(super) fn available(&self, a: usize, date: &str) -> usize {
        let q = &self.d.accounts[a].quota;
        let reserved = self
            .armed
            .values()
            .filter(|t| t.account == a && t.linked && q.same(&t.at.date().to_string(), date))
            .count();
        self.d.remaining(a, date).saturating_sub(reserved)
    }

    // Group by quota period, not public time. A weekly account gains nothing
    // at midnight unless the new day is Monday. Reserve a slot exactly once.
    pub(super) fn allocate_delivery(&mut self, mut rows: Vec<Row>, now: NaiveDateTime) -> R<()> {
        let mut budget = BTreeMap::new();
        let mut timers = BTreeMap::new();
        let mut immediate = Vec::new();
        let mut skipped = 0;
        let mut seen = BTreeSet::new();
        let next = reset(now);
        rows.sort_by_key(|r| (r.time.clone(), r.id));
        for r in rows {
            if !seen.insert(r.id)
                || self.armed.contains_key(&r.id)
                || !r.confirmed
                || !(r.delivery.is_empty() || r.can_resume())
            {
                return Err("任务已变化，请刷新排期".into());
            }
            let target = NaiveDateTime::parse_from_str(&r.time, "%Y-%m-%dT%H:%M")?;
            if target <= now {
                return Err("排期已过，请调整时间".into());
            }
            let a = self.d.accounts.get(r.a).ok_or("绑定账号缺失")?;
            let local = timing::local(&r.time, now);
            let mut later = false;
            if r.linked() {
                if a.quota.tier == 0 {
                    return Err(format!("{} 请先设置挂车档位", a.nickname).into());
                }
                let mut take = |date: NaiveDate| {
                    let key = quota::period(&date.to_string(), a.quota.tier == 1);
                    let count = budget
                        .entry((r.a, key.clone()))
                        .or_insert_with(|| self.available(r.a, &key));
                    if *count == 0 {
                        false
                    } else {
                        *count -= 1;
                        true
                    }
                };
                if !take(if local { target.date() } else { now.date() }) {
                    if local || target.date() < next.date() || !take(next.date()) {
                        skipped += 1;
                        continue;
                    }
                    later = true;
                }
            }
            if local || later {
                // Short platform windows use the existing local timer, including
                // 00:00–00:05. Never postpone public time to fit a reset.
                let platform = later && target > next && !timing::local(&r.time, next);
                timers.insert(r.id, Ticket::new(&self.d, &r, platform.then_some(next))?);
            } else {
                immediate.push(r);
            }
        }
        if immediate.is_empty() && timers.is_empty() {
            return Err("原定时间内挂车名额不足，未提交，已保留排期".into());
        }
        self.armed.extend(timers);
        self.queue = immediate;
        self.total = self.queue.len();
        self.skipped = skipped;
        Ok(())
    }

    pub(super) fn timers_summary(&self) -> String {
        let count = self.armed.values().filter(|t| t.rollover).count();
        let mut parts = Vec::new();
        if self.total > 0 {
            parts.push(format!("已收到 {} 条平台回执", self.total))
        }
        if count > 0 {
            parts.push(format!("{count} 条待跨天续交"))
        }
        let queued = self.armed.values().filter(|t| t.queued).count();
        if queued > 0 {
            parts.push(format!("{queued} 条排队中"))
        }
        if self.armed.len() > count + queued {
            parts.push(format!("{} 条软件定时", self.armed.len() - count - queued))
        }
        if !self.armed.is_empty() {
            parts.push("请保持工作台运行，勿休眠".into())
        }
        if self.skipped > 0 {
            parts.push(format!("{} 条额度不足，未授权，已保留排期", self.skipped))
        }
        parts.join(" · ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(t: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M").unwrap()
    }
    fn item(id: u64, hour: u8) -> Row {
        Row {
            id,
            time: format!("2026-12-25T{hour:02}:00"),
            confirmed: true,
            attach: Some(true),
            ..Default::default()
        }
    }
    fn batch(n: usize) -> App {
        let mut app = App::default();
        for id in 0..n {
            let mut r = item(101 + id as u64, 1);
            r.submitted_on = "2026-12-24".into();
            r.delivery = receipts::TIMER.into();
            app.d.rows.push(r);
        }
        for id in (1..=6).rev() {
            app.d.rows.push(item(id, 3 + id as u8 * 3))
        }
        app
    }

    #[test]
    fn four_then_two_in_time_order_original_times_unchanged() {
        let mut a = batch(6);
        let now = at("2026-12-24T15:23");
        let mut rows = a.deliverable();
        rows.reverse();
        a.allocate_delivery(rows, now).unwrap();
        assert_eq!(
            a.queue.iter().map(|r| r.id).collect::<Vec<_>>(),
            [1, 2, 3, 4]
        );
        assert_eq!(a.armed.len(), 2);
        assert_eq!(a.available(0, "2026-12-25"), 8);
        assert!(a.timers_summary().contains("2 条待跨天续交"));
        // Simulate successful receipt writes, then advance the clock without dispatching.
        for sent in std::mem::take(&mut a.queue) {
            let row = a.d.rows.iter_mut().find(|r| r.id == sent.id).unwrap();
            row.delivery = receipts::TIMER.into();
            row.submitted_on = "2026-12-24".into();
        }
        assert!(a.deliverable().is_empty());
        let after = reset(now);
        assert_eq!(a.due(after - Duration::seconds(1)), None);
        for id in [5, 6] {
            assert_eq!(a.due(after), Some(id));
            let t = a.armed.remove(&id).unwrap();
            assert!(t.rollover);
            let r = a.d.rows.iter().find(|r| r.id == id).unwrap();
            assert!(!t.release(&a.d, r, after).unwrap());
            assert_eq!(r.time, item(id, 3 + id as u8 * 3).time);
            assert!(!timing::local(&r.time, after));
            assert!(
                a.d.check_quota(std::slice::from_ref(r), "2026-12-25")
                    .is_ok()
            );
        }
        assert_eq!(a.due(after), None);
    }

    #[test]
    fn reservations_cancel_restart_and_duplicate_click() {
        let now = at("2026-12-24T21:00");
        let mut a = batch(10);
        a.allocate_delivery(a.deliverable(), now).unwrap();
        assert!(a.queue.is_empty());
        assert_eq!(a.available(0, "2026-12-25"), 4);
        assert!(a.allocate_delivery(vec![item(1, 6)], now).is_err());
        a.armed.remove(&1);
        assert_eq!(a.available(0, "2026-12-25"), 5);
        assert_eq!(a.due(reset(now)), Some(2));
        let fresh = App {
            d: a.d.clone(),
            ..Default::default()
        };
        assert!(fresh.due(reset(now)).is_none());
        assert_eq!(fresh.deliverable().len(), 6);
    }

    #[test]
    fn no_eager_publish_on_short_window_or_missed_rollover() {
        let now = at("2026-12-24T15:23");
        let mut a = batch(10);
        a.allocate_delivery(vec![item(10, 0), item(12, 1), item(13, 4)], now)
            .unwrap();
        assert_eq!(a.due(at("2026-12-25T00:00")), Some(10));
        assert!(!a.armed[&10].rollover && !a.armed[&12].rollover);
        let scheduled = &a.armed[&13];
        assert!(
            scheduled
                .release(&a.d, &item(13, 4), at("2026-12-25T04:01"))
                .is_err()
        );
        assert!(scheduled.release(&a.d, &item(13, 4), now).is_err());
        let late = at("2026-12-25T03:25");
        assert!(!scheduled.release(&a.d, &item(13, 4), late).unwrap());
        assert!(timing::local(&scheduled.time, late));
    }

    #[test]
    fn no_wrong_account_content_or_unknown_result() {
        let mut a = batch(10);
        let now = at("2026-12-24T15:23");
        let mut r = item(1, 6);
        a.allocate_delivery(vec![r.clone()], now).unwrap();
        let t = &a.armed[&1];
        a.d.accounts[0].profile += 1;
        assert!(t.release(&a.d, &r, reset(now)).is_err());
        a.d.accounts[0].profile -= 1;
        r.product = "12345678".into();
        assert!(t.release(&a.d, &r, reset(now)).is_err());
        a.d.rows[0].delivery = "待核对".into();
        assert!(t.release(&a.d, &item(1, 6), reset(now)).is_err());
    }

    #[test]
    fn plain_and_other_account_ignore_exhausted_quota_and_no_weekly_reset_on_friday() {
        let mut a = batch(10);
        a.d.accounts[0].quota.tier = 1;
        let mut plain = item(2, 7);
        plain.attach = Some(false);
        let mut other = item(3, 8);
        other.a = 1;
        let now = at("2026-12-24T15:23");
        a.allocate_delivery(vec![item(1, 6), plain, other], now)
            .unwrap();
        assert_eq!(a.skipped, 1);
        assert_eq!(a.queue.len(), 2);
        assert!(a.armed.is_empty());
        let mut monday = item(4, 8);
        monday.time = "2026-12-28T08:00".into();
        a.allocate_delivery(vec![monday], at("2026-12-27T18:00"))
            .unwrap();
        assert_eq!(a.due(at("2026-12-28T00:05")), Some(4));
    }

    #[test]
    fn only_one_rollover_day_respects_prior_timers_and_same_day_deadlines() {
        let mut a = batch(10);
        a.d.accounts[0].quota.cap = Some(2);
        let now = at("2026-12-24T15:23");
        a.allocate_delivery(vec![item(1, 6)], now).unwrap();
        let mut today = item(9, 20);
        today.time = "2026-12-24T20:00".into();
        a.allocate_delivery(vec![today, item(2, 9), item(3, 12)], now)
            .unwrap();
        assert_eq!(a.skipped, 2);
        assert_eq!(a.armed.len(), 2);
        assert_eq!(a.available(0, "2026-12-25"), 0);
    }
}
