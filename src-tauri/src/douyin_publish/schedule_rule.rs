use super::*;

impl Account {
    pub(super) fn valid_slots(&self) -> bool {
        self.slots.is_empty()
            || (self.slots.len() == self.count
                && self
                    .slots
                    .iter()
                    .all(|s| s.len() == 5 && s.as_bytes()[2] == b':' && minutes(s).is_some())
                && self.slots.windows(2).all(|w| w[0] < w[1]))
    }
    pub(super) fn times(&self) -> R<Vec<usize>> {
        if !self.slots.is_empty() {
            return self
                .slots
                .iter()
                .map(|s| minutes(s).ok_or_else(|| "自选时间无效".into()))
                .collect();
        }
        let start = minutes(&self.start).ok_or("首条时间无效")?;
        Ok((0..self.count)
            .map(|i| start + i * self.gap)
            .take_while(|&m| m < 1440)
            .collect())
    }
    fn with_rule(&self, v: &Value, shops: usize) -> R<Self> {
        let mut cfg = Self {
            quota: self.quota.edited(v)?,
            speech_cart: number(v, "speechCart")? == 1,
            display_cart: number(v, "displayCart")? == 1,
            shop: number(v, "shop")?,
            ..self.clone()
        };
        if cfg.shop >= shops {
            return Err("请选择有效店铺".into());
        }
        match text(v, "slotMode").as_str() {
            "fixed" => {
                let raw = text(v, "slots");
                let mut slots = Vec::new();
                for s in raw.split(',') {
                    let m = minutes(s).ok_or("请填写每个时间点，或移除空白项")?;
                    slots.push(format!("{:02}:{:02}", m / 60, m % 60));
                }
                slots.sort();
                cfg.count = slots.len();
                cfg.slots = slots;
                if !(1..=100).contains(&cfg.count) {
                    return Err("每天可设置 1 至 100 个时间点".into());
                }
                if !cfg.valid_slots() {
                    return Err("同一账号的时间点不能重复".into());
                }
            }
            "" | "interval" => {
                cfg.count = number(v, "count").map_err(|_| "请填写每天最多发布的条数")?;
                cfg.start = text(v, "start");
                cfg.gap = (text(v, "gap")
                    .parse::<f64>()
                    .map_err(|_| "请填写发布间隔")?
                    * 60.)
                    .round() as usize;
                cfg.slots.clear();
                if !(1..=100).contains(&cfg.count)
                    || !(1..=1440).contains(&cfg.gap)
                    || minutes(&cfg.start).ok_or("首条时间无效")? + (cfg.count - 1) * cfg.gap
                        >= 1440
                {
                    return Err("请检查条数和间隔，末条须在当天 24 点前".into());
                }
            }
            _ => return Err("请选择排期方式".into()),
        }
        Ok(cfg)
    }
}
impl Db {
    pub(super) fn apply_account_rule(&mut self, a: usize, v: &Value) -> R<()> {
        let old = self.accounts.get(a).ok_or("账号不存在")?;
        let cfg = old.with_rule(v, self.shops.len())?;
        let update = old.speech_cart != cfg.speech_cart || old.display_cart != cfg.display_cart;
        self.accounts[a] = cfg;
        if update {
            self.refresh_cart_rules(a);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn form(slots: &str) -> Value {
        json!({"shop":"0","speechCart":"0","displayCart":"1","slotMode":"fixed","slots":slots})
    }
    #[test]
    fn custom_times_and_pending_authorization_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let mut d = Db::load_at(tmp.path()).unwrap();
        d.day = day(1);
        d.seq = 5;
        d.rows = (1..=5)
            .map(|id| Row {
                id,
                kind: 1,
                attach: Some(true),
                ..Default::default()
            })
            .collect();
        d.rows[0].confirmed = true;
        d.rows[0].time = format!("{}T11:40", d.day);
        d.grants.insert(
            1,
            overnight::Ticket::new(&d, &d.rows[0], Some(overnight::reset(overnight::clock())))
                .unwrap(),
        );
        let original = serde_json::to_value((&d.grants, &d.rows[0], &d.accounts[1])).unwrap();
        d.apply_account_rule(0, &form("21:15,11:40,11:55,00:00"))
            .unwrap();
        d.schedule(&[1, 2, 3, 4, 5]).unwrap();
        d.save_at(tmp.path()).unwrap();
        let loaded = Db::load_at(tmp.path()).unwrap();
        assert_eq!(loaded.accounts[0].times().unwrap(), [0, 700, 715, 1275]);
        assert_eq!(
            original,
            serde_json::to_value((&loaded.grants, &loaded.rows[1], &loaded.accounts[1])).unwrap()
        );
        assert_eq!(loaded.rows[0].time, format!("{}T00:00", d.day));
        assert_eq!(loaded.rows[2].time, format!("{}T11:55", d.day));
        assert_eq!(loaded.rows[3].time, format!("{}T21:15", d.day));
        assert!(loaded.rows[4].time.is_empty());
    }
    #[test]
    fn invalid_times_do_not_overwrite_rule_and_interval_still_works() {
        let mut d = Db::default();
        let interval = json!({"shop":"0","speechCart":"1","displayCart":"1","count":"6","start":"06:00","gap":"3"});
        d.apply_account_rule(0, &form("09:00,17:30")).unwrap();
        for raw in ["09:00,09:00", "", "24:00", "09:00,", "12:60", "99:00"] {
            assert!(d.apply_account_rule(0, &form(raw)).is_err());
            assert_eq!(d.accounts[0].times().unwrap(), [540, 1050]);
        }
        d.apply_account_rule(0, &interval).unwrap();
        assert_eq!(
            d.accounts[0].times().unwrap(),
            [360, 540, 720, 900, 1080, 1260]
        );
    }
}
