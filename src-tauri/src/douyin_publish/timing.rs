//! Dispatch only after an explicit publish action. A saved plan never arms the timer.
//! Rehydrate explicit grants only. Never infer consent from a saved schedule.
use super::*;
use chrono::NaiveDateTime;

pub(super) const LOCAL_WINDOW: i64 = 7500;

pub(super) fn seconds(time: &str, now: NaiveDateTime) -> R<i64> {
    Ok((NaiveDateTime::parse_from_str(time, "%Y-%m-%dT%H:%M")? - now).num_seconds())
}
pub(super) fn local(time: &str, now: NaiveDateTime) -> bool {
    // Leave a short margin for upload, cover processing and form verification.
    seconds(time, now).is_ok_and(|s| (1..LOCAL_WINDOW).contains(&s))
}

// Only the view refreshes at a boundary. This never arms, submits or edits a plan.
pub(super) fn next_change(rows: &[Row], now: NaiveDateTime) -> Option<NaiveDateTime> {
    rows.iter()
        .filter(|r| !r.removed() && (r.delivery.is_empty() || r.can_resume()))
        .filter_map(|r| NaiveDateTime::parse_from_str(&r.time, "%Y-%m-%dT%H:%M").ok())
        .filter(|&at| at > now)
        .map(|at| {
            let switch = at - Duration::seconds(LOCAL_WINDOW - 1);
            if now < switch { switch } else { at }
        })
        .min()
}

impl App {
    pub(super) fn arm_local(&mut self, list: &[Row], clock: NaiveDateTime) -> R<()> {
        let mut pending = Vec::new();
        for r in list {
            let left = seconds(&r.time, clock)?;
            if left <= 0 {
                return Err("排期已过，请调整时间".into());
            }
            if local(&r.time, clock) {
                pending.push((r.id, overnight::Ticket::new(&self.d, r, None)?));
            }
        }
        self.armed.extend(pending);
        Ok(())
    }

    pub(super) fn due(&self, clock: NaiveDateTime) -> Option<u64> {
        self.armed
            .iter()
            .filter(|(id, t)| t.at <= clock && !self.blocked(**id))
            .min_by_key(|(id, t)| (&t.time, *id))
            .map(|(id, _)| *id)
    }

    pub(super) fn launch_due(&mut self, id: u64, proxy: Proxy) -> R<()> {
        let ticket = self.armed.remove(&id).ok_or("已取消自动提交")?;
        let r = self
            .d
            .rows
            .iter()
            .find(|r| r.id == id)
            .ok_or("任务已移除")?
            .clone();
        let due = ticket.release(&self.d, &r, overnight::clock())?;
        self.skipped = 0;
        self.queue = vec![r];
        self.total = 1;
        self.dispatch_next(proxy, due)
    }
}

pub(super) fn start(publisher: &Publisher) {
    if cfg!(any(test, feature = "test-doubles")) {
        return;
    }
    let weak = Arc::downgrade(&publisher.app);
    let proxy = publisher.proxy();
    std::thread::spawn(move || {
        let mut no_grants = false;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let Some(state) = weak.upgrade() else { break };
            let Ok(mut guard) = state.try_lock() else {
                continue;
            };
            if guard.is_none() {
                if no_grants {
                    continue;
                }
                if !super::resume_pending(ROOT.get().unwrap()) && !batch_report::pending(&home()) {
                    no_grants = true;
                    continue;
                }
                let Ok(held) = stock::claim() else { continue };
                let Ok(d) = Db::load() else { continue };
                let mut app = App {
                    d,
                    _lease: Some(held),
                    awaiting_view: true,
                    ..Default::default()
                };
                app.restore_grants();
                *guard = Some(app);
            }
            let Some(app) = guard.as_mut() else { continue };
            let changed = match app.pump(proxy.clone()) {
                Ok(v) => v,
                Err(e) => {
                    app.fail_worker(format!("自动提交暂停，请重新打开工具箱核对 · {e}"));
                    true
                }
            };
            // Summary failures must never stop the publication worker.
            if app.reports_pending && !app.busy && app.dispatching.is_none() {
                if let Ok(more)=batch_report::flush(&home(),app){app.reports_pending=more;}
            }
            if changed {
                app.progress_base = None;
                app.revision += 1;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refresh_tracks_the_same_boundary_as_dispatch() {
        let target = NaiveDate::from_ymd_opt(2026, 12, 25)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap();
        let rows = vec![Row {
            time: "2026-12-25T00:00".into(),
            ..Default::default()
        }];
        let boundary = target - Duration::seconds(7500);
        let switch = boundary + Duration::seconds(1);
        assert!(!local(&rows[0].time, boundary));
        assert_eq!(next_change(&rows, boundary), Some(switch));
        assert!(local(&rows[0].time, switch));
        assert_eq!(next_change(&rows, switch), Some(target));
        assert_eq!(next_change(&rows, target), None);
        assert!(!local(&rows[0].time, target));
        let mut sent = rows;
        sent[0].delivery = receipts::TIMER.into();
        assert_eq!(next_change(&sent, boundary), None);
    }

    #[test]
    fn local_authorization_scope_midnight_and_no_replay() {
        let clock = NaiveDate::from_ymd_opt(2026, 12, 23)
            .unwrap()
            .and_hms_opt(23, 0, 0)
            .unwrap();
        let mut a = App::default();
        for (id, t) in [(1, "00:00"), (2, "01:05"), (3, "00:30")] {
            a.d.rows.push(Row {
                id,
                confirmed: true,
                time: format!("2026-12-24T{t}"),
                ..Default::default()
            });
        }
        assert!(a.due(clock + Duration::hours(2)).is_none());
        a.arm_local(&a.d.rows.clone(), clock).unwrap();
        assert_eq!(a.armed.len(), 2);
        assert_eq!(a.deliverable()[0].id, 2);
        assert_eq!(a.due(clock + Duration::minutes(59)), None);
        assert_eq!(a.due(clock + Duration::hours(1)), Some(1));
        a.armed.remove(&1);
        assert_eq!(a.due(clock + Duration::minutes(90)), Some(3));
        let restored = App {
            d: a.d.clone(),
            ..Default::default()
        };
        assert_eq!(restored.due(clock + Duration::hours(3)), None);
    }
}
