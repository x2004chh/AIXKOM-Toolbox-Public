//! Independent, read-only reconciliation for missed *published* works.
//! This path has no continuation or dispatch authority. Product ID evidence
//! required by the live submit path is deliberately not relaxed.
use super::*;

pub(super) const LIVE_CART_PENDING: &str = "已发布 · 商品 ID 未核实";

fn compact(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !matches!(*c, '\u{200b}' | '\u{feff}'))
        .collect()
}
pub(super) fn caption(r: &Row) -> String {
    compact(&format!("{}{}", r.title, r.tags))
}

impl Row {
    fn recoverable(&self, now: &str) -> bool {
        self.removed_at == 0
            && self.processed
            && self.len > 0
            && (self.followup.is_some() || (self.work_id.is_empty() && (self.delivery.is_empty() || self.uncertain())))
            && !self.title.trim().is_empty()
            && !self.tags.trim().is_empty()
            && self.time.len() == 16
            && self.time.as_str() <= now
            && chrono::NaiveDateTime::parse_from_str(&self.time, "%Y-%m-%dT%H:%M").is_ok()
            && (!self.linked()
                || (!self.cart.trim().is_empty()
                    && !self.product.is_empty()
                    && self.product.bytes().all(|c| c.is_ascii_digit())))
    }
    fn recovery_plan(&self) -> Value {
        json!({"expectedWork":self.work_id,"id":self.id.to_string(),"time":self.time,"title":self.title,"tags":self.tags,"len":self.len,
        "cart":self.linked().then_some(&self.cart),"product":self.linked().then_some(&self.product)})
    }
}

impl Db {
    fn apply_published(&mut self, requested: &[u64], found: &[Value], now: &str) -> Vec<u64> {
        let mut changed = vec![];
        for item in found {
            let id = text(item, "id");
            let Ok(key) = id.parse::<u64>() else { continue };
            let work = text(item, "workId");
            if !requested.contains(&key)
                || !(5..=24).contains(&work.len())
                || !work.bytes().all(|c| c.is_ascii_digit())
                || item["scheduled"] != false
                || item["conflict"] == true
                || found
                    .iter()
                    .filter(|x| x["id"] == id || x["workId"] == work)
                    .count()
                    != 1
                || self.rows.iter().any(|r| r.id != key && r.work_id == work)
            {
                continue;
            }
            let Some(idx) = self.rows.iter().position(|r| r.id == key) else {
                continue;
            };
            let r = &self.rows[idx];
            let Some(account) = self.accounts.get(r.a) else {
                continue;
            };
            if (!r.work_id.is_empty() && r.work_id!=work) || !r.recoverable(now)
                || account.handle.is_empty()
                || item["handle"] != account.handle
                || item["slot"] != r.time
                || item["seconds"] != r.len
                || item["caption"] != caption(r)
                || self.rows.iter().any(|other| {
                    other.id != key
                        && other.a == r.a
                        && other.time == r.time
                        && caption(other) == caption(r)
                })
            {
                continue;
            }
            let status = if r.linked() {
                if item["cart"] != r.cart {
                    continue;
                }
                if item["productId"].is_null() {
                    LIVE_CART_PENDING
                } else if item["productId"] == r.product {
                    receipts::LIVE
                } else {
                    continue;
                }
            } else {
                if !item["cart"].is_null() || !item["productId"].is_null() {
                    continue;
                }
                receipts::LIVE
            };
            let r = &mut self.rows[idx];
            r.followup=None;
            r.work_id = work;
            r.delivery = status.into();
            r.confirmed = true;
            r.draft_space.clear();
            // Do not substitute public_time for the unknown submission date.
            changed.push(r.id);
        }
        changed
    }
}

impl App {
    pub(super) fn recovery_due(&self) -> bool {
        !cfg!(any(test, feature = "test-doubles"))
            && !self.busy
            && !self.awaiting_view
            && self.syncing.is_none()
            && self.modal.is_empty()
            && self.armed.is_empty()
            && self.queue.is_empty()
            && self.dispatching.is_none()
            && self
                .recovery_checked
                .is_none_or(|t| t.elapsed().as_secs() >= 900)
    }
    pub(super) fn recover_published(&mut self, proxy: Proxy, manual: bool) -> R<()> {
        self.read_published(proxy,manual,false)
    }
    pub(super) fn read_published(&mut self, proxy: Proxy, manual: bool, follow:bool) -> R<()> {
        if cfg!(any(test, feature = "test-doubles")) {
            return Err("离线测试不连接抖音".into());
        }
        if self.busy
            || self.syncing.is_some()
            || !self.modal.is_empty()
            || (!follow && !self.armed.is_empty())
            || !self.queue.is_empty()
            || self.dispatching.is_some()
        {
            if manual {
                return Err("请等当前任务完成后再同步".into());
            }
            return Ok(());
        }
        self.recovery_checked = Some(std::time::Instant::now());
        let now = now();
        let since = day(-7);
        let mut jobs = vec![];
        let mut ids = vec![];
        let mut offline = false;
        for (i, a) in self.d.accounts.iter().enumerate() {
            let mut rows: Vec<_> = self
                .d
                .rows
                .iter()
                .filter(|r| r.a == i && r.recoverable(&now) && if follow{r.due_check()}else{manual || (r.followup.is_none() && r.time >= since)})
                .collect();
            if rows.is_empty() {
                continue;
            }
            if !manual && !follow
                && !self
                    .status
                    .get(i)
                    .is_some_and(|s| !s.is_empty() && !s.starts_with("未连接"))
            {
                offline = true;
                continue;
            }
            rows.sort_by(|a, b| b.time.cmp(&a.time));
            rows.truncate(100);
            let plans: Vec<_> = rows.iter().map(|r| r.recovery_plan()).collect();
            ids.extend(rows.iter().map(|r| r.id));
            jobs.push((
                a.clone(),
                json!({"receiptOnly":true,"recover":plans,"handle":a.handle}),
            ));
        }
        if ids.is_empty() {
            if manual {
                self.msg = "没有需要补查的到期视频".into()
            }
            return Ok(());
        }
        self.busy = true;
        self.recovering = true;
        self.checking_receipts = ids;
        self.msg = format!(
            "正在同步已发布作品 · 只读核对 {} 条到期视频",
            self.checking_receipts.len()
        );
        std::thread::spawn(move || {
            let mut found = vec![];
            let mut errors = usize::from(offline);
            for (account, request) in jobs {
                match std::panic::catch_unwind(||services::receipt(&account, request)) {
                    Ok(Ok(v)) if v["matches"].is_array() => {
                        found.extend(v["matches"].as_array().unwrap().iter().cloned())
                    }
                    _ => errors += 1,
                }
            }
            let _ = proxy.send_event(Msg::Recovered(found, errors));
        });
        Ok(())
    }
    pub(super) fn finish_recovery(&mut self, found: Vec<Value>, errors: usize, proxy: Proxy) -> R<()> {
        if !self.recovering {
            return Ok(());
        }
        self.busy = false;
        self.recovering = false;
        let requested = std::mem::take(&mut self.checking_receipts);
        let mut d = self.d.clone();
        let changed = d.apply_published(&requested, &found, &now());
        let mut save=changed.clone();
        for r in &mut d.rows{
            if requested.contains(&r.id)&&r.due_check(){
                if let Some((at,n))=&mut r.followup{
                    *at=chrono::Utc::now().timestamp()+[300,900,1800,3600,7200][*n as usize];
                    *n+=1;
                    save.push(r.id);
                }
            }
        }
        if !save.is_empty() {
            d.save_rows(&save)?;
            self.d = d;
            self.selected.retain(|id| !changed.contains(id));
            self.quota_changed(&changed,true,proxy);
        }
        self.msg = format!(
            "已补入发布历史 {} 条，未能确认 {} 条，未重复提交",
            changed.len(),
            requested.len() - changed.len()
        );
        if errors > 0 {
            self.msg.push_str(" · 部分账号未能读取，请核对连接")
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row() -> Row {
        Row {
            id: 4,
            processed: true,
            len: 13,
            time: "2026-12-24T09:00".into(),
            title: "轻便 外套".into(),
            tags: "#穿搭 #轻薄".into(),
            cart: "轻便外套".into(),
            product: "9876543210123456789".into(),
            attach: Some(true),
            ..Default::default()
        }
    }
    fn proof() -> Value {
        json!({"id":"4","handle":account_defaults(0).handle,"slot":"2026-12-24T09:00","workId":"7000000000000000008","seconds":13,"caption":"轻便外套#穿搭#轻薄","scheduled":false,"cart":"轻便外套"})
    }
    const NOW: &str = "2026-12-24T10:00";
    #[test]
    fn scheduled_followup_requires_same_work_once(){
        let mut d=Db::default();
        let mut r=row();
        r.delivery=receipts::TIMER.into();
        r.work_id="7000000000000000008".into();
        r.track_result();
        d.rows=vec![r];
        let mut wrong=proof();
        wrong["workId"]=json!("7000000000000000009");
        assert!(d.apply_published(&[4],&[wrong],NOW).is_empty());
        assert_eq!(d.apply_published(&[4],&[proof()],NOW),vec![4]);
        assert!(d.rows[0].followup.is_none());
        assert!(d.apply_published(&[4],&[proof()],NOW).is_empty());
    }
    #[test]
    fn closed_to_ambiguous_or_unrelated_evidence() {
        let mut d = Db::default();
        d.rows = vec![row()];
        for (k, v) in [
            ("handle", json!("wrong")),
            ("slot", json!(NOW)),
            ("id", json!("3")),
            ("workId", json!("bad")),
            ("productId", json!("1")),
            ("cart", json!("other")),
            ("caption", json!("other")),
            ("seconds", json!(12)),
            ("scheduled", json!(true)),
            ("conflict", json!(true)),
        ] {
            let mut p = proof();
            p[k] = v;
            assert!(d.apply_published(&[4], &[p], NOW).is_empty(), "{k}");
        }
        assert!(d.apply_published(&[4], &[proof(), proof()], NOW).is_empty());
        assert!(
            d.apply_published(&[4], &[proof()], "2026-12-24T08:59")
                .is_empty()
        );
        assert!(d.apply_published(&[9], &[proof()], NOW).is_empty());
        d.rows[0].removed_at = 1;
        assert!(d.apply_published(&[4], &[proof()], NOW).is_empty());
        d.rows[0] = row();
        d.rows.push(Row { id: 5, ..row() });
        assert!(d.apply_published(&[4], &[proof()], NOW).is_empty());
        d.rows[1].time = NOW.into();
        d.rows[1].work_id = text(&proof(), "workId");
        assert!(d.apply_published(&[4], &[proof()], NOW).is_empty());
        assert!(!d.rows[0].frozen());
    }
    #[test]
    fn published_is_distinct_from_verified_product() {
        let mut app = App::default();
        app.d.rows = vec![row()];
        assert_eq!(app.d.apply_published(&[4], &[proof()], NOW), [4]);
        let r = &app.d.rows[0];
        assert_eq!(r.delivery, LIVE_CART_PENDING);
        assert!(!r.platform_confirmed() && !r.uncertain() && r.frozen());
        assert!(r.submitted_on.is_empty());
        assert!(app.deliverable().is_empty() && app.ids().is_empty());
        assert!(app.d.apply_published(&[4], &[proof()], NOW).is_empty());
        app.d.rows[0].time = format!("{}T09:00", quota::today());
        assert_eq!(app.d.quota_view(0)["used"], 1);
    }
    #[test]
    fn preserve_submit_day_and_exclude_success() {
        let mut d = Db::default();
        d.rows = vec![Row {
            delivery: "交接未确认".into(),
            submitted_on: "2026-12-23".into(),
            confirmed: true,
            ..row()
        }];
        let mut p = proof();
        p["productId"] = json!(row().product);
        assert_eq!(d.apply_published(&[4], &[p], NOW), [4]);
        assert_eq!(d.rows[0].delivery, receipts::LIVE);
        assert_eq!(d.rows[0].submitted_on, "2026-12-23");
        d.rows[0] = Row {
            delivery: "已人工核对定时".into(),
            ..row()
        };
        assert!(d.apply_published(&[4], &[proof()], NOW).is_empty());
        d.rows[0] = Row {
            attach: Some(false),
            ..row()
        };
        let mut p = proof();
        p["cart"] = Value::Null;
        assert_eq!(d.apply_published(&[4], &[p], NOW), [4]);
    }
}
