//! Ordinary Douyin e-commerce posts, not Qianchuan ad materials.
//! https://school.jinritemai.com/doudian/web/article/aHU6BwbWRnVh
use super::*;
use chrono::Datelike;
use std::collections::BTreeMap;

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Policy {
    pub tier: usize,
    pub cap: Option<usize>,
    pub(super) external: BTreeMap<String, usize>,
}

pub(super) fn today() -> String {
    chrono::Utc::now()
        .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
        .date_naive()
        .to_string()
}
pub(super) fn period(date: &str, weekly: bool) -> String {
    if weekly && let Ok(d) = NaiveDate::parse_from_str(date, "%Y-%m-%d") {
        return (d - Duration::days(d.weekday().num_days_from_monday() as i64)).to_string();
    }
    date.to_owned()
}
const TIER_LIMITS: [usize; 5] = [0, 1, 2, 5, 10];
impl Policy {
    pub(super) fn initial() -> Self {
        let mut q = Self::default();
        if cfg!(test) || cfg!(feature = "test-doubles") {
            q.tier = 4;
        }
        q
    }
    pub fn limit(&self) -> usize {
        let max = TIER_LIMITS.get(self.tier).copied().unwrap_or(0);
        self.cap.unwrap_or(max).min(max)
    }
    pub(super) fn same(&self, a: &str, b: &str) -> bool {
        if self.tier == 1 {
            period(a, true) == period(b, true)
        } else {
            a == b
        }
    }
    pub fn edited(&self, v: &Value) -> R<Self> {
        let mut q = self.clone();
        if v.get("tier").is_none() {
            return Ok(q);
        }
        q.tier = number(v, "tier").map_err(|_| "请选择有效的粉丝档位")?;
        let max = *TIER_LIMITS.get(q.tier).ok_or("请选择有效的粉丝档位")?;
        q.cap = if text(v, "cap").is_empty() {
            None
        } else {
            let cap = number(v, "cap").map_err(|_| "挂车上限请选择整数或跟随档位")?;
            if cap > max {
                if q.tier == 0 {
                    return Err("请先选择粉丝档位，或清空自定上限后只保存其他规则".into());
                }
                let period = if q.tier == 1 { "每周" } else { "每天" };
                return Err(format!("此档{period}最多挂车 {max} 条，请降低上限或选择跟随档位").into());
            }
            Some(cap)
        };
        let outside = number(v, "external").map_err(|_| "其他渠道已用次数请填写 0 至 100 的整数")?;
        if outside > 100 {
            return Err("其他渠道已用次数请填写 0 至 100 的整数".into());
        }
        let date = today();
        if text(v, "quotaDate") != date {
            return Err("已跨日，请重开设置核对额度".into());
        }
        q.external.retain(|d, _| d >= &period(&date, true));
        q.external.insert(date, outside);
        Ok(q)
    }
}
impl Row {
    // Explicit stops before the submit action are distinct from missing receipts.
    // A user may finish manually, so keep these rows locked until reconciled.
    pub(super) fn before_click(&self) -> bool {
        self.delivery.starts_with("停在「")
            && self.delivery.ends_with("」，工具箱未点击发布，请核对窗口")
    }
    pub(super) fn uncertain(&self) -> bool {
        !self.delivery.is_empty()
            && !matches!(
                self.delivery.as_str(),
                "平台提示定时成功" | "平台提示发布成功" | "已人工核对定时" | receipts::TIMER | receipts::TIMER_CART_PENDING | receipts::LIVE | recovery::LIVE_CART_PENDING
            )
    }
}
impl Db {
    pub(super) fn import_quota(&mut self, root: &Path) -> R<()> {
        // Filled locally after checking the account pages. Never infer a tier from a nickname.
        let f = root.join("verified-cart-tiers.json");
        if !f.is_file() || f.metadata()?.len() > 8192 {
            return Ok(());
        }
        let Ok(list) = serde_json::from_slice::<Vec<(String, usize, usize)>>(&fs::read(&f)?) else {
            return Ok(());
        };
        for (handle, profile, tier) in list {
            if let Some(a) = self
                .accounts
                .iter_mut()
                .find(|a| a.handle == handle && a.profile == profile && a.quota.tier == 0)
                && (1..=4).contains(&tier)
            {
                a.quota.tier = tier;
            }
        }
        self.save_at(root)?;
        let _ = fs::rename(f, root.join("verified-cart-tiers.applied.json"));
        Ok(())
    }
    fn occupied(&self, a: usize, date: &str) -> (usize, usize) {
        let q = &self.accounts[a].quota;
        let mut sent = 0;
        let mut held = 0;
        for r in self
            .rows
            .iter()
            .filter(|r| r.a == a && r.linked() && !r.delivery.is_empty() && !r.before_click())
        {
            // Unknown legacy hand-offs have no trustworthy submission timestamp.
            let submitted = if r.submitted_on.is_empty() && !r.uncertain() {
                r.time.get(..10).unwrap_or("")
            } else {
                &r.submitted_on
            };
            if !submitted.is_empty() && !q.same(submitted, date) {
                continue;
            }
            if r.uncertain() { held += 1 } else { sent += 1 }
        }
        (sent, held)
    }
    pub(super) fn quota_view(&self, a: usize) -> Value {
        let q = &self.accounts[a].quota;
        let date = today();
        let (sent, held) = self.occupied(a, &date);
        let (external, detected, estimated) = self.cart_totals(a,&date);
        json!({"tierLimits":TIER_LIMITS,"date":date,"detected":detected,"estimated":estimated,"used":sent,"held":held,"external":external,"outsideToday":q.external.get(&date).copied().unwrap_or(0),
        "limit":q.limit(),"remaining":q.limit().saturating_sub(sent+held+external),
        "stopped":self.rows.iter().filter(|r|r.a==a&&r.linked()&&r.before_click()).count(),
        "pending":self.rows.iter().filter(|r|r.a==a&&r.linked()&&r.delivery.is_empty()&&r.confirmed).count()})
    }
    pub(super) fn remaining(&self,a:usize,date:&str)->usize {
        let q=&self.accounts[a].quota;
        let (used,held)=self.occupied(a,date);
        q.limit().saturating_sub(used+held+self.cart_totals(a,date).0)
    }
    pub(super) fn check_quota(&self, list: &[Row], date: &str) -> R<()> {
        for (a, cfg) in self.accounts.iter().enumerate() {
            let n = list.iter().filter(|r| r.a == a && r.linked()).count();
            if n == 0 {
                continue;
            }
            let q = &cfg.quota;
            if q.tier == 0 {
                return Err(format!("{} 请先在账号管理设置挂车额度档位", cfg.nickname).into());
            }
            let left = self.remaining(a,date);
            if n > left {
                return Err(format!(
                    "{} 挂车额度剩余 {left} 条，本次需要 {n} 条，未提交。请减少数量或等额度重置",
                    cfg.nickname
                )
                .into());
            }
        }
        Ok(())
    }
    // Local planning limit by intended posting date. Actual deductions use submission date.
    pub(super) fn plan_left(&self, a: usize, date: &str, exclude: &[u64]) -> usize {
        let q = &self.accounts[a].quota;
        if q.tier == 0 {
            return 0;
        }
        let (used, held) = self.occupied(a, date);
        let planned = self
            .rows
            .iter()
            .filter(|r| {
                r.a == a
                    && r.linked()
                    && (r.delivery.is_empty() || r.before_click())
                    && (r.frozen() || !exclude.contains(&r.id))
                    && self.grants.get(&r.id).map_or_else(
                        ||r.time.get(..10).is_some_and(|d| q.same(d,date)),
                        |t|q.same(&t.at.date().to_string(),date))
            })
            .count();
        q.limit()
            .saturating_sub(used + held + self.cart_totals(a,date).0 + planned)
    }
    pub(super) fn cart_block(&self, r: &Row) -> Option<&'static str> {
        if r.frozen() || !r.linked() {
            return None;
        }
        if self.accounts[r.a].quota.tier == 0 {
            return Some("请在账号管理设置挂车额度");
        }
        let date = r.time.get(..10).unwrap_or(&self.day);
        // A late external scan can shrink a day's allowance. Keep the earliest
        // available drafts eligible instead of marking every row over quota.
        let prior=self.rows.iter().filter(|x|x.id!=r.id&&x.a==r.a&&x.linked()&&!x.removed()
            &&(x.delivery.is_empty()||x.before_click())
            &&(x.frozen()||r.time.is_empty()||(&x.time,x.id)<(&r.time,r.id))
            &&self.grants.get(&x.id).map_or_else(
                ||x.time.get(..10).is_some_and(|d|self.accounts[r.a].quota.same(d,date)),
                |t|self.accounts[r.a].quota.same(&t.at.date().to_string(),date))).count();
        if self.remaining(r.a,date)<=prior {
            Some("挂车额度已满，请调整日期或重新排期")
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn post(id: u64, a: usize, linked: bool) -> Row {
        Row {
            id,
            a,
            attach: Some(linked),
            ..Default::default()
        }
    }
    #[test]
    fn tier_and_cap_errors_are_specific_and_unknown_cannot_grant_capacity() {
        let q = Policy::default();
        let mut form = json!({"tier":"0","cap":"10","external":"0","quotaDate":today()});
        assert!(q.edited(&form).unwrap_err().to_string().contains("先选择粉丝档位"));
        form["cap"]=json!("");
        assert_eq!(q.edited(&form).unwrap().limit(), 0);
        for (i, limit) in TIER_LIMITS.into_iter().enumerate().skip(1) {
            form["tier"]=json!(i.to_string());
            for cap in 0..=limit {
                form["cap"]=json!(cap.to_string());
                assert_eq!(q.edited(&form).unwrap().limit(),cap);
            }
            form["cap"]=json!((limit+1).to_string());
            let error=q.edited(&form).unwrap_err().to_string();
            assert!(error.contains(if i==1 {"每周"} else {"每天"}));
            form["cap"]=json!("");
            assert_eq!(q.edited(&form).unwrap().limit(),limit);
        }
        form["external"]=json!("101");
        assert!(q.edited(&form).unwrap_err().to_string().contains("其他渠道"));
        form["external"]=json!("0");
        form["quotaDate"]=json!("1999-01-01");
        assert!(q.edited(&form).unwrap_err().to_string().contains("跨日"));
    }
    #[test]
    fn quotas_by_account_and_submission_date() {
        let mut d = Db::default();
        let date = "2026-12-24";
        d.accounts[0].quota.tier = 2;
        d.accounts[0].quota.external.insert(date.into(), 1);
        let mut held = post(1, 0, true);
        held.time = "2026-12-26T09:00".into();
        held.delivery = "交接未确认".into();
        held.submitted_on = date.into();
        d.rows.push(held);
        assert!(d.check_quota(&[post(2, 0, true)], date).is_err());
        assert!(
            d.check_quota(&[post(2, 0, false), post(3, 1, true)], date)
                .is_ok()
        );
        assert!(
            d.check_quota(&[post(2, 0, true), post(3, 0, true)], "2026-12-25")
                .is_ok()
        );
        d.rows[0].delivery = "平台提示定时成功".into();
        assert!(d.check_quota(&[post(2, 0, true)], date).is_err());
        d.rows[0].delivery.clear();
        assert!(d.check_quota(&[post(2, 0, true)], date).is_ok());
        assert!(
            d.check_quota(&[post(2, 0, true), post(3, 0, true)], date)
                .is_err()
        );
    }
    #[test]
    fn pre_click_stops_are_locked_but_do_not_count_as_submissions() {
        let mut d = Db::default();
        d.accounts[0].quota.tier = 2;
        let day = today();
        let mut r = post(7, 0, true);
        r.confirmed = true;
        r.time = format!("{day}T09:00");
        r.submitted_on = day.clone();
        r.delivery = "停在「填写文案」，工具箱未点击发布，请核对窗口".into();
        assert!(r.frozen() && r.before_click() && r.uncertain());
        d.rows.push(r);
        assert_eq!(d.quota_view(0)["stopped"],1);
        assert_eq!(d.occupied(0, &day), (0,0));
        assert_eq!(d.plan_left(0, &day, &[]), 1);
        d.rows[0].delivery = "发布结果待核对，请勿重复提交".into();
        assert_eq!(d.occupied(0, &day), (0,1));
        d.rows[0].delivery = "已人工核对定时".into();
        assert_eq!(d.occupied(0, &day), (1,0));
    }
    #[test]
    fn monday_resets_and_tier_limits() {
        let mut d = Db::default();
        let q = &mut d.accounts[0].quota;
        for (tier, max) in [0, 1, 2, 5, 10].into_iter().enumerate() {
            q.tier = tier;
            assert_eq!(q.limit(), max)
        }
        q.tier = 1;
        q.external.insert("2026-12-22".into(), 1);
        assert!(d.check_quota(&[post(1, 0, true)], "2026-12-27").is_err());
        assert!(d.check_quota(&[post(1, 0, true)], "2026-12-28").is_ok());
    }
    #[test]
    fn spare_slots_are_for_plain_posts_never_strip_links() {
        let mut d = Db::default();
        d.accounts[0].quota.cap = Some(1);
        d.rows = vec![post(1, 0, true), post(2, 0, true), post(3, 0, false)];
        d.schedule(&[1, 2, 3]).unwrap();
        assert_eq!(d.rows.iter().filter(|r| r.linked()).count(), 2);
        assert_eq!(d.rows.iter().filter(|r| r.time.is_empty()).count(), 1);
        assert!(d.rows.iter().any(|r| !r.linked() && !r.time.is_empty()));
        d.schedule(&[1, 2, 3]).unwrap();
        assert_eq!(d.rows.iter().filter(|r| r.time.is_empty()).count(), 1);
    }
}
