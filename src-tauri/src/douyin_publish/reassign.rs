use super::*;
use std::collections::BTreeMap;

// Never let a trashed draft shadow a real file. Only read media bytes when
// two paths with the same basename and length collide in the same account.
impl Row {
    pub(super) fn conflicts(&self, a: usize, path: &Path) -> bool {
        if self.removed()
            || self.a != a
            || !self
                .name()
                .eq_ignore_ascii_case(path.file_name().and_then(|s| s.to_str()).unwrap_or(""))
        {
            return false;
        }
        if self.path == path
            || self
                .path
                .to_string_lossy()
                .eq_ignore_ascii_case(&path.to_string_lossy())
        {
            return true;
        }
        let (Ok(old), Ok(new)) = (self.path.metadata(), path.metadata()) else {
            return true;
        };
        if !self.stamp.is_empty() && stamp(&self.path).ok().as_ref() != Some(&self.stamp) {
            return true;
        }
        old.len() == new.len()
            && match (transcript::digest(&self.path), transcript::digest(path)) {
                (Ok(x), Ok(y)) => x == y,
                _ => true,
            }
    }
    fn group(&self) -> Option<(usize, String)> {
        Some((self.a, self.time.get(..10)?.to_owned()))
    }
}

impl Db {
    // Keep the set of time slots unchanged. Include both sides of a move,
    // even when another batch or the current filter hides their neighbours.
    pub(super) fn spread_days(&mut self, groups: BTreeSet<(usize, String)>) {
        let clock = now();
        for (a, date) in groups {
            let mut slots = Vec::new();
            for (i, r) in self.rows.iter().enumerate() {
                if r.a != a || r.removed() || !r.time.starts_with(&date) {
                    continue;
                }
                if let Some(t) = r.time.get(11..).and_then(minutes) {
                    slots.push((
                        t,
                        i,
                        !r.frozen()
                            && !r.pinned
                            && r.time > clock
                            && !self.grants.contains_key(&r.id),
                    ));
                }
            }
            ordering::spread(&mut self.rows, &mut slots);
        }
        self.rows
            .sort_by_key(|r| (r.time.is_empty(), r.time.clone(), r.a));
    }
    pub(super) fn spread_for(&mut self, ids: &[u64]) {
        self.spread_days(
            self.rows
                .iter()
                .filter(|r| ids.contains(&r.id))
                .filter_map(Row::group)
                .collect(),
        );
    }
    pub(super) fn settle(&mut self, old: &[Row]) -> R<()> {
        let mut groups = BTreeSet::new();
        let mut moves = BTreeMap::<String, Vec<u64>>::new();
        for prev in old {
            let row = self
                .rows
                .iter()
                .find(|r| r.id == prev.id)
                .ok_or("草稿不存在")?;
            groups.extend(prev.group());
            if row.a != prev.a && !row.pinned {
                let date = row
                    .time
                    .get(..10)
                    .filter(|d| valid_day(d))
                    .unwrap_or(&self.day);
                groups.insert((row.a, date.to_owned()));
                moves.entry(date.to_owned()).or_default().push(row.id);
            } else {
                groups.extend(row.group());
            }
        }
        // Free all moving slots first. Keep the workbench's date selector as-is.
        for r in &mut self.rows {
            if moves.values().any(|ids| ids.contains(&r.id)) {
                r.time.clear()
            }
        }
        for (date, ids) in moves {
            let selected = std::mem::replace(&mut self.day, date);
            let result = self.schedule(&ids);
            self.day = selected;
            result?;
        }
        self.spread_days(groups);
        Ok(())
    }

    fn move_rows(&mut self, ids: &[u64], account: Option<usize>, shop: Option<usize>) -> R<String> {
        if ids.is_empty()
            || (account.is_none() && shop.is_none())
            || account.is_some_and(|a| a >= self.accounts.len())
            || shop.is_some_and(|s| s >= self.shops.len())
        {
            return Err("请选择可修改的草稿和目标账号或店铺".into());
        }
        let mut before = vec![];
        let mut skipped = 0;
        let mut changed = vec![];
        for &id in ids {
            let idx = self
                .rows
                .iter()
                .position(|r| {
                    r.id == id && !r.removed() && !r.frozen() && !self.grants.contains_key(&id)
                })
                .ok_or("草稿状态已变化，请重新选择")?;
            let r = &self.rows[idx];
            let a = account.unwrap_or(r.a);
            let s = shop.unwrap_or_else(|| {
                if r.a != a {
                    self.accounts[a].shop
                } else {
                    r.shop
                }
            });
            if r.a == a && r.shop == s {
                continue;
            }
            if r.a != a && self.rows.iter().any(|x| x.conflicts(a, &r.path)) {
                skipped += 1;
                continue;
            }
            before.push(r.clone());
            changed.push(id);
            let r = &mut self.rows[idx];
            if r.a != a {
                r.a = a;
                r.pinned = false;
                if !r.custom_attach {
                    r.attach = Some(self.accounts[a].attach(r.kind))
                }
            }
            if r.shop != s || !r.linked() {
                r.clear_product()
            }
            r.shop = s;
            if r.sku.is_empty() {
                r.sku = recognize(r.name(), s, &self.catalog)
            }
        }
        if changed.is_empty() {
            return Err(if skipped > 0 {
                "目标账号已有相同视频或无法核实同名原片，原草稿已保留"
            } else {
                "所选草稿已使用该账号和店铺"
            }
            .into());
        }
        self.allocate(&changed);
        self.settle(&before)?;
        let mut msg = format!("已更换 {} 条，已按账号和日期智能打散", changed.len());
        if skipped > 0 {
            msg += &format!(" · {} 条同名冲突保留在原账号", skipped)
        }
        let rows: Vec<_> = self
            .rows
            .iter()
            .filter(|r| changed.contains(&r.id))
            .collect();
        let waiting = rows.iter().filter(|r| r.time.is_empty()).count();
        let missing = rows
            .iter()
            .filter(|r| r.linked() && r.product.is_empty())
            .count();
        if waiting > 0 {
            msg += &format!(" · {waiting} 条待排期")
        }
        if missing > 0 {
            msg += &format!(" · {missing} 条需选商品")
        }
        Ok(msg)
    }
}

impl App {
    pub(super) fn reassign(&mut self, ids: &[u64], v: &Value) -> R<()> {
        if text(v, "scope") != ids.iter().map(u64::to_string).collect::<Vec<_>>().join(",") {
            return Err("草稿列表已变化，请重新选择".into());
        }
        let mut next = self.d.clone();
        let msg = next.move_rows(
            ids,
            number(v, "toAccount")?.checked_sub(1),
            number(v, "toShop")?.checked_sub(1),
        )?;
        next.save()?;
        self.d = next;
        self.msg = msg;
        self.modal.clear();
        self.selected.clear();
        self.account = 0;
        self.filter = 0;
        self.query.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn app(kinds: &[u8]) -> App {
        let mut a = App::default();
        for cfg in &mut a.d.accounts {
            cfg.count = 10;
            cfg.start = "00:00".into();
            cfg.gap = 120
        }
        a.d.catalog = parse_catalog(
            "货号,商品名称,商品ID,商品链接,销量\nK801,牛仔裤,109,https://example.org/109,4",
            0,
        )
        .unwrap();
        a.d.catalog.push(Product {
            shop: 1,
            id: "111".into(),
            ..a.d.catalog[0].clone()
        });
        for &kind in kinds {
            a.d.seq += 1;
            let id = a.d.seq;
            a.d.rows.push(Row {
                id,
                kind,
                path: format!("K801_{id}.mov").into(),
                title: "原文案".into(),
                voice: "原转录".into(),
                processed: true,
                attach: Some(true),
                ..Default::default()
            });
        }
        a.d.allocate(&a.ids());
        a.d.schedule(&a.ids()).unwrap();
        a
    }
    #[test]
    fn move_batch_preserves_copy_matches_new_shop_and_reloads() {
        let mut a = app(&[1, 2, 1, 2, 1, 2]);
        a.d.rows[0].manual = true;
        a.d.rows[0].cart = "旧标题".into();
        let mut old = a.d.rows[0].clone();
        old.a = 1;
        old.id = 7;
        old.removed_at = 1;
        old.time.clear();
        a.d.seq = 7;
        a.d.rows.push(old);
        a.d.move_rows(&a.ids(), Some(1), None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let fresh = Db::load_at(dir.path()).unwrap();
        a.d.generation.set(fresh.generation.get());
        a.d.save_at(dir.path()).unwrap();
        let d = Db::load_at(dir.path()).unwrap();
        for (i, r) in d.rows.iter().take(6).enumerate() {
            assert_eq!((r.a, r.shop, r.kind), (1, 1, 1 + (i % 2) as u8));
            assert_eq!(r.product, if i % 2 == 0 { "111" } else { "" });
            assert!(r.cart.is_empty() && r.processed && !r.manual && !r.frozen());
            assert_eq!(r.time, format!("{}T{:02}:00", d.day, i * 2));
            assert_eq!((&*r.voice, &*r.title), ("原转录", "原文案"));
        }
        assert!(d.rows[6].removed());
        assert_eq!(d.targets, [true, false]);
    }
    #[test]
    fn shop_only_locks_and_target_duplicate() {
        let mut a = app(&[1, 2, 1, 2]);
        a.d.rows[1].confirmed = true;
        a.d.rows[2].delivery = "待核对".into();
        assert!(a.d.move_rows(&[2], None, Some(1)).is_err());
        assert!(a.d.move_rows(&[3], Some(1), None).is_err());
        a.d.move_rows(&[1], None, Some(1)).unwrap();
        assert_eq!(
            (a.d.rows[0].a, a.d.rows[0].shop, &*a.d.rows[0].product),
            (0, 1, "111")
        );
        assert_eq!(a.d.accounts[0].shop, 0);
        let mut copy = a.d.rows[0].clone();
        copy.id = 5;
        copy.a = 1;
        a.d.rows.push(copy);
        let msg = a.d.move_rows(&[1, 4], Some(1), Some(0)).unwrap();
        assert!(msg.contains("1 条同名冲突"));
        let row = |id| a.d.rows.iter().find(|r| r.id == id).unwrap();
        assert_eq!(row(1).a, 0);
        assert_eq!((row(4).a, row(4).shop), (1, 0));
    }
    #[test]
    fn append_and_single_move_reorder_both_days_without_moving_pins() {
        let tmp = tempfile::tempdir().unwrap();
        let mut a = app(&[2, 2, 2]);
        let files = [0, 1, 2].map(|i| {
            let f = tmp.path().join(format!("口播{i}.mov"));
            fs::write(&f, [i]).unwrap();
            f
        });
        a.import(files.to_vec()).unwrap();
        assert_eq!(
            a.d.rows.iter().map(|r| r.kind).collect::<Vec<_>>(),
            [1, 2, 1, 2, 1, 2]
        );
        a.d.rows[0].pinned = true;
        let first = a.d.rows[0].clone();
        a.d.day = day(2);
        let id = a.d.rows[3].id;
        a.d.move_rows(&[id], Some(1), None).unwrap();
        let r = a.d.rows.iter().find(|x| x.id == id).unwrap();
        assert!(r.time.starts_with(&day(1)));
        let src: Vec<_> = a.d.rows.iter().filter(|x| x.a == 0).collect();
        assert_eq!((src[0].id, &src[0].time), (first.id, &first.time));
        assert!(src.windows(2).all(|p| p[0].kind != p[1].kind));
        assert_eq!(a.d.day, day(2));
    }
    #[test]
    fn capacity_and_custom_cart_are_preserved() {
        let mut a = app(&[1, 2, 1, 2, 1, 2]);
        a.d.accounts[1].count = 5;
        a.d.rows[1].custom_attach = true;
        a.d.rows[1].attach = Some(true);
        let msg = a.d.move_rows(&a.ids(), Some(1), Some(0)).unwrap();
        assert!(msg.contains("1 条待排期"));
        assert_eq!(a.d.rows.iter().filter(|r| r.time.is_empty()).count(), 1);
        assert!(
            a.d.rows
                .iter()
                .all(|r| r.a == 1 && r.shop == 0 && !r.frozen())
        );
        assert!(a.d.rows.iter().find(|r| r.id == 2).unwrap().linked());
        assert!(a.d.grants.is_empty());
    }
    #[test]
    fn import_other_account_and_true_name_collision() {
        let t = tempfile::tempdir().unwrap();
        let mut a = App::default();
        let f = t.path().join("同名.mov");
        fs::write(&f, [1]).unwrap();
        a.import(vec![f.clone()]).unwrap();
        a.d.targets = vec![true, true];
        assert_eq!(a.import(vec![f.clone()]).unwrap().len(), 1);
        let other = t.path().join("sub");
        fs::create_dir(&other).unwrap();
        let g = other.join("同名.mov");
        fs::copy(&f, &g).unwrap();
        assert!(a.import(vec![g.clone()]).is_err());
        fs::write(&g, [2]).unwrap();
        assert_eq!(a.import(vec![g]).unwrap().len(), 2);
    }
}
