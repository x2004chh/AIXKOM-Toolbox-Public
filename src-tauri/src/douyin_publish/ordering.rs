//! Rank only the videos. Time eligibility, frozen plans and cart limits stay in Db::schedule.
use super::Row;
use std::cmp::Reverse;
use std::collections::BTreeMap;

pub(super) fn choose(
    rows: &[Row],
    pool: &[usize],
    previous: Option<usize>,
    carts: usize,
) -> Option<usize> {
    let mut kinds = [0usize; 3];
    let mut skus = BTreeMap::new();
    let eligible = |r: &Row| carts > 0 || !r.linked();
    for r in pool.iter().map(|&i| &rows[i]).filter(|r| eligible(r)) {
        if let Some(n) = kinds.get_mut(r.kind as usize) {
            *n += 1;
        }
        if !r.sku.is_empty() {
            *skus.entry(r.sku.as_str()).or_insert(0usize) += 1;
        }
    }
    let prev = previous.map(|i| &rows[i]);
    pool.iter()
        .enumerate()
        .filter(|(_, i)| eligible(&rows[**i]))
        .min_by_key(|(_, i)| {
            let r = &rows[**i];
            (
                !matches!(r.kind, 1 | 2),
                prev.is_some_and(|p| p.kind == r.kind),
                prev.is_some_and(|p| !r.sku.is_empty() && p.sku == r.sku),
                Reverse(kinds.get(r.kind as usize).copied().unwrap_or(0)),
                r.kind != 1,
                Reverse(skus.get(r.sku.as_str()).copied().unwrap_or(1)),
                prev.is_some_and(|p| p.linked() == r.linked()),
                r.id,
            )
        })
        .map(|(pos, _)| pos)
}

#[derive(Clone, Copy)]
struct Slot {
    row: usize,
    kind: u8,
    sku: usize,
    cart: bool,
    movable: bool,
}

// Compare the entire day, including both neighbours of a fixed plan. A gap of
// one costs more than two short gaps. Squared run length spreads surplus clips.
fn score(order: &[Slot], last: &mut [usize]) -> (usize, usize, usize, bool, usize, usize) {
    last.fill(0);
    let (mut adjacent, mut same_sku, mut runs, mut spacing, mut cart) = (0, 0, 0, 0, 0);
    let mut streak = 0;
    for (i, s) in order.iter().enumerate() {
        if i > 0 {
            let p = order[i - 1];
            if p.kind == s.kind && s.kind != 0 {
                adjacent += 1;
                streak += 1;
                runs += streak;
            } else {
                streak = 0;
            }
            cart += usize::from(s.cart == p.cart);
        }
        if s.sku != 0 {
            let prior = std::mem::replace(&mut last[s.sku], i + 1);
            if prior != 0 {
                let gap = i + 1 - prior;
                same_sku += usize::from(gap == 1);
                spacing += 10000 / gap;
            }
        }
    }
    (adjacent, same_sku, runs, order[0].kind == 2, spacing, cart)
}

pub(super) fn spread(rows: &mut [Row], used: &mut [(usize, usize, bool)]) {
    if used.iter().filter(|s| s.2).count() < 2 {
        return;
    }
    used.sort_by_key(|s| s.0);
    let mut codes = BTreeMap::new();
    let mut slots: Vec<_> = used
        .iter()
        .map(|&(_, i, movable)| {
            let r = &rows[i];
            let next = codes.len() + 1;
            let sku = if r.sku.is_empty() {
                0
            } else {
                *codes.entry(&r.sku).or_insert(next)
            };
            Slot {
                row: i,
                kind: r.kind,
                sku,
                cart: r.linked(),
                movable: movable && matches!(r.kind, 1 | 2),
            }
        })
        .collect();
    let mut last = vec![0; codes.len() + 1];
    let mut best = score(&slots, &mut last);
    // A single swap can get stuck between two alternating runs. Find the
    // minimum possible adjacent repeats with fixed slots before tuning SKUs.
    if (best.0 > 0 || best.3) && slots.len() <= 100 {
        let trial = interleave(&slots);
        let cost = score(&trial, &mut last);
        if cost < best {
            slots = trial;
            best = cost;
        }
    }
    // At most 100 slots per account. Never move unselected rows or unclassified clips.
    for _ in 0..8 {
        let mut improved = false;
        for i in 0..slots.len() {
            if !slots[i].movable {
                continue;
            }
            for j in i + 1..slots.len() {
                if !slots[j].movable {
                    continue;
                }
                slots.swap(i, j);
                let trial = score(&slots, &mut last);
                if trial < best {
                    best = trial;
                    improved = true;
                } else {
                    slots.swap(i, j);
                }
            }
        }
        if !improved {
            break;
        }
    }
    let times: Vec<_> = used.iter().map(|&(_, i, _)| rows[i].time.clone()).collect();
    for (s, time) in slots.iter().zip(times) {
        if s.movable {
            rows[s.row].time = time;
        }
    }
}

fn interleave(slots: &[Slot]) -> Vec<Slot> {
    let mut speech = slots.iter().copied().filter(|s| s.movable && s.kind == 1);
    let mut display = slots.iter().copied().filter(|s| s.movable && s.kind == 2);
    let n = speech.clone().count();
    // Suffix cost for each number of remaining speech slots and previous type.
    let mut dp = vec![vec![[(usize::MAX / 2, 0u8); 3]; n + 1]; slots.len() + 1];
    dp[slots.len()][0] = [(0, 0); 3];
    for (i, s) in slots.iter().enumerate().rev() {
        for left in 0..=n {
            for prev in 0..=2 {
                for kind in 0..=2u8 {
                    if (s.movable && kind == 0) || (!s.movable && kind != s.kind.min(2)) {
                        continue;
                    }
                    let Some(rem) = left.checked_sub(usize::from(s.movable && kind == 1)) else {
                        continue;
                    };
                    let cost = dp[i + 1][rem][kind as usize].0
                        + usize::from(prev == kind as usize && prev != 0);
                    if cost < dp[i][left][prev].0 {
                        dp[i][left][prev] = (cost, kind)
                    }
                }
            }
        }
    }
    let (mut left, mut prev) = (n, 0);
    slots
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let kind = dp[i][left][prev].1;
            prev = kind as usize;
            if !s.movable {
                *s
            } else if kind == 1 {
                left -= 1;
                speech.next().unwrap()
            } else {
                display.next().unwrap()
            }
        })
        .collect()
}
