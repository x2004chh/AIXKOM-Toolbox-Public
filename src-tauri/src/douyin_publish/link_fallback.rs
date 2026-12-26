use super::*;

// Use the planned link first, even for weighted or manually selected links.
// Only verified, distinct listings for the exact same shop and SKU are eligible.
pub(super) fn options<'a>(d: &'a Db, row: &Row) -> Vec<&'a Product> {
    let Some(first) = row.product(d) else {
        return vec![];
    };
    if row.sku.trim().is_empty() || (!d.usable(first) && first.stock.state != "已下架") {
        return vec![];
    }
    let mut products: Vec<_> = d
        .catalog
        .iter()
        .filter(|p| {
            p.shop == row.shop
                && p.sku == row.sku
                && p.stock.state == "在售"
                && d.usable(p)
                && p.id != first.id
                && (8..=24).contains(&p.id.len())
                && p.id.bytes().all(|b| b.is_ascii_digit())
                && !p.name.trim().is_empty()
                && !p.url.trim().is_empty()
                && p.url.trim() != first.url.trim()
        })
        .collect();
    products.sort_by_key(|p| (std::cmp::Reverse(p.sales), &p.id));
    let mut ids = BTreeSet::new();
    let mut urls = BTreeSet::new();
    products.retain(|p| ids.insert(&p.id) && urls.insert(p.url.trim()));
    products
}

pub(super) fn replaceable(d: &Db, r: &Row, p: &Product) -> bool {
    p.stock.state == "已下架" && !r.can_resume() && !options(d, r).is_empty()
}

impl App {
    // Persist the effective ID before the editor may submit. The existing
    // one-shot grant is already consumed, including after a process crash.
    pub(super) fn commit_link(&mut self, id: u64, choice: &Value) -> R<()> {
        if self.dispatching != Some(id) {
            return Err("交接已结束".into());
        }
        let original = self
            .d
            .rows
            .iter()
            .find(|r| r.id == id)
            .ok_or("未找到交接记录")?;
        if !original.confirmed
            || !original.delivery.starts_with("已开始交接")
            || !original.work_id.is_empty()
            || self.d.grants.contains_key(&id)
        {
            return Err("交接状态已改变".into());
        }
        let next = options(&self.d, original)
            .into_iter()
            .find(|p| {
                choice["product"] == p.id
                    && choice["productName"] == p.name
                    && choice["url"] == p.url
            })
            .ok_or("同货号商品状态已改变")?;
        let mut d = self.d.clone();
        let row = d
            .rows
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or("交接记录缺失")?;
        row.original_product = row.product.clone();
        row.product = next.id.clone();
        row.manual = false;
        d.save_rows(&[id])?;
        self.d = d;
        Ok(())
    }

    pub(super) fn merge_link(&self, r: &mut Row) {
        if self.dispatching == Some(r.id)
            && let Some(stored) = self.d.rows.iter().find(|s| s.id == r.id)
            && !stored.original_product.is_empty()
        {
            r.product = stored.product.clone();
            r.original_product = stored.original_product.clone();
            r.manual = stored.manual;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (Row, Vec<Product>) {
        let r = Row {
            id: 1,
            confirmed: true,
            kind: 1,
            sku: "86035".into(),
            product: "11111111".into(),
            manual: true,
            delivery: "已开始交接 · 请先核对平台".into(),
            ..Default::default()
        };
        let catalog = (1..=7)
            .map(|i| {
                let mut p = Product {
                    id: format!("{}", 11111111 * i),
                    sku: r.sku.clone(),
                    sales: i,
                    name: format!("同款{i}"),
                    url: format!("https://example.test/{i}"),
                    ..Default::default()
                };
                p.stock.state = "在售".into();
                match i {
                    4 => p.shop = 1,
                    5 => p.sku.push('0'),
                    6 => p.stock.state = "已下架".into(),
                    7 => p.stock.state = "待核实".into(),
                    _ => (),
                }
                p
            })
            .collect();
        (r, catalog)
    }
    #[test]
    fn same_sku_only() {
        let (mut r, catalog) = fixture();
        let mut d = Db {
            catalog,
            ..Default::default()
        };
        d.catalog.push(d.catalog[1].clone());
        assert_eq!(
            options(&d, &r).iter().map(|p| p.sales).collect::<Vec<_>>(),
            [3, 2]
        );
        assert!(
            serde_json::to_value(&r)
                .unwrap()
                .get("original_product")
                .is_none()
        );
        d.catalog[0].stock.state = "待核实".into();
        assert!(options(&d, &r).is_empty());
        d.catalog[0].stock.state = "已下架".into();
        assert!(replaceable(&d, &r, &d.catalog[0]));
        r.attach = Some(false);
        assert!(options(&d, &r).is_empty());
    }
    #[test]
    #[ignore = "requires a dedicated temporary data root"]
    fn offline_link_swap() {
        let dir = tempfile::tempdir().unwrap();
        ROOT.set(dir.path().into()).unwrap();
        let base = home();
        fs::create_dir_all(&base).unwrap();
        let (mut r, catalog) = fixture();
        let mut app = App::default();
        app.d = Db::load_at(&base).unwrap();
        app.d.seq = 1;
        app.d.rows = vec![r.clone()];
        app.d.catalog = catalog;
        app.d.save_at(&base).unwrap();
        let choice = |i| json!({"product":format!("{}",11111111*i),"productName":format!("同款{i}"),"url":format!("https://example.test/{i}")});
        assert!(app.commit_link(1, &choice(2)).is_err());
        app.dispatching = Some(1);
        for i in [1, 4, 5, 6, 7] {
            assert!(app.commit_link(1, &choice(i)).is_err())
        }
        app.commit_link(1, &choice(3)).unwrap();
        let db = Db::load_at(&base).unwrap();
        assert!(db.grants.is_empty());
        assert_eq!(db.rows[0].product, "33333333");
        app.merge_link(&mut r);
        assert_eq!(
            (r.original_product.as_str(), r.product.as_str(), r.manual),
            ("11111111", "33333333", false)
        );
    }
}
