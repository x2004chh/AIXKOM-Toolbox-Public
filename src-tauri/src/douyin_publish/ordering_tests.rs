use super::*;

fn sample(kinds: &[u8], skus: &[&str]) -> Db {
    let mut d = Db::default();
    d.accounts[0].count = kinds.len();
    d.accounts[0].gap = 60;
    d.rows = kinds
        .iter()
        .enumerate()
        .map(|(i, &kind)| Row {
            id: (i + 1) as u64,
            kind,
            sku: skus.get(i).unwrap_or(&"").to_string(),
            attach: Some(true),
            product: format!("product-{i}"),
            ..Default::default()
        })
        .collect();
    d
}
fn order(d: &mut Db) {
    let ids = d.rows.iter().map(|r| r.id).collect::<Vec<_>>();
    d.schedule(&ids).unwrap();
}
#[test]
fn all_linked_six_import_reapply_and_reload() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::default();
    app.d = Db::load_at(dir.path()).unwrap();
    let a = &mut app.d.accounts[0];
    a.start = "06:00".into();
    a.count = 6;
    a.gap = 180;
    a.display_cart = true;
    a.speech_cart = true;
    let files = ["A_展示", "B_展示", "C_口播", "D_口播", "E_展示", "F_口播"].map(|s| {
        let path = dir.path().join(format!("{s}.mov"));
        fs::write(&path, []).unwrap();
        path
    });
    app.import(files.to_vec()).unwrap();
    let d = &mut app.d;
    assert_eq!(
        d.rows.iter().map(|r| r.id).collect::<Vec<_>>(),
        [3, 1, 4, 2, 6, 5]
    );
    for row in &mut d.rows {
        row.sku = format!("sku{}", row.id);
        row.cart = format!("title{}", row.id);
    }
    order(d);
    d.save_at(dir.path()).unwrap();
    let saved = Db::load_at(dir.path()).unwrap();
    for (i, row) in saved.rows.iter().enumerate() {
        assert_eq!(row.id, [3, 1, 4, 2, 6, 5][i]);
        assert_eq!(row.kind, 1 + (i % 2) as u8);
        assert_eq!(row.time, format!("{}T{:02}:00", day(1), 6 + i * 3));
        assert_eq!(row.cart, format!("title{}", row.id));
        assert!(row.linked() && !row.frozen());
    }
}
#[test]
fn skewed_and_equal_counts_across_cart_policies() {
    for speech in 0..=5 {
        for display in 0..=5 {
            if display + speech == 0 {
                continue;
            }
            let mut kinds = vec![2; display];
            kinds.extend(vec![1; speech]);
            let mut d = sample(&kinds, &[]);
            for r in &mut d.rows {
                r.attach = Some(r.id % 2 == 0);
            }
            order(&mut d);
            let equal = d.rows.windows(2).filter(|w| w[0].kind == w[1].kind).count();
            assert_eq!(equal, display.abs_diff(speech).saturating_sub(1));
            if speech == display {
                assert_eq!(d.rows[0].kind, 1);
            }
            assert!(d.rows.iter().all(|r| r.linked() == (r.id % 2 == 0)));
        }
    }
}
#[test]
fn skus_spread_without_touching_links_or_other_accounts() {
    let mut d = sample(&[2, 2, 2, 1, 1, 1], &["A", "B", "C", "A", "B", "C"]);
    d.rows.push(Row {
        id: 99,
        a: 1,
        time: format!("{}T08:00", d.day),
        ..Default::default()
    });
    d.schedule(&[1, 2, 3, 4, 5, 6]).unwrap();
    let rows = d.rows.iter().filter(|r| r.a == 0).collect::<Vec<_>>();
    assert!(
        rows.windows(2)
            .all(|p| p[0].sku != p[1].sku && p[0].kind != p[1].kind)
    );
    assert!(
        rows.iter()
            .all(|r| r.product == format!("product-{}", r.id - 1))
    );
    assert_eq!(
        d.rows.iter().find(|r| r.id == 99).unwrap().time,
        format!("{}T08:00", d.day)
    );
}
#[test]
fn every_six_video_order_rebalances_around_a_locked_slot() {
    for mask in 0..64usize {
        let types: Vec<u8> = (0..6).map(|i| 1 + ((mask >> i) & 1) as u8).collect();
        let mut d = sample(&types, &[]);
        for (i, r) in d.rows.iter_mut().enumerate() {
            r.time = format!("{}T{:02}:00", d.day, i);
        }
        d.rows[2].confirmed = true;
        d.spread_for(&[1]);
        let best = (0..64usize)
            .filter(|m| m.count_ones() == mask.count_ones() && m & 4 == mask & 4)
            .map(|m| (!(m ^ (m >> 1)) & 31).count_ones())
            .min()
            .unwrap();
        assert_eq!(d.rows[2].id, 3);
        assert_eq!(
            d.rows.windows(2).filter(|w| w[0].kind == w[1].kind).count(),
            best as usize
        );
    }
}
#[test]
fn frozen_and_unselected_slots_keep_their_times() {
    let mut d = sample(&[1, 2, 1, 2, 1, 2], &[]);
    d.rows[1].confirmed = true;
    d.rows[1].time = format!("{}T01:00", d.day);
    d.rows[4].time = format!("{}T04:00", d.day);
    d.schedule(&[1, 2, 3, 4, 6]).unwrap();
    assert_eq!(d.rows[1].id, 2);
    assert_eq!(d.rows[4].id, 5);
    assert!(d.rows.windows(2).all(|p| p[0].kind != p[1].kind));
}
