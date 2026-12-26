//! The report is immutable review evidence. Fit only the quick-cut copy, on
//! original subtitle edges, before deriving product folders and preview totals.
use super::products::{Continuity, switch};
use liveclip_rules::{DurationPreference, Product};
use liveclip_service::{RulesReport, TimeSpan, TranscriptSegment as Cue};
use serde_json::Value;

pub(super) const REFILTER: &str = "旧选段中有不足 25 秒或超过 65 秒的片段，请复用字幕重新筛选。";
pub(super) fn length_ok(ms: u64) -> bool {
    let (min, max) = DurationPreference::speech_limits();
    (min..=max).contains(&ms)
}
pub(super) fn allowed(t: &TimeSpan) -> bool {
    length_ok(t.end_ms.saturating_sub(t.start_ms))
}
pub(super) fn limits(rules: &Value) -> (u64, u64) {
    let (lo, hi) = DurationPreference::speech_limits();
    (
        lo.max(rules["min_duration_ms"].as_u64().unwrap_or(0)),
        hi.min(rules["max_duration_ms"].as_u64().unwrap_or(u64::MAX)),
    )
}

fn starts(s: &str, words: &[&str]) -> bool {
    words.iter().any(|w| s.starts_with(w))
}
fn ends(s: &str, words: &[&str]) -> bool {
    words.iter().any(|w| s.ends_with(w))
}

// Score a joint, not an isolated cue. ASR frequently emits unpunctuated
// fragments with identical end/start timestamps. None means do not cut here.
fn joint(left: &Cue, right: Option<&Cue>) -> Option<u8> {
    let a = left.text.trim().trim_end_matches(['”', '」', '"']);
    let b = right.map_or("", |r| r.text.trim());
    let gap = right.map_or(0, |r| r.time.start_ms.saturating_sub(left.time.end_ms));
    let plain = a.trim_end_matches(['，', ',', '。', '！', '!', '？', '?', '；', ';', '…']);
    if plain.is_empty()
        || ends(
            plain,
            &[
                "如果",
                "因为",
                "所以",
                "但是",
                "而且",
                "然后",
                "或者",
                "就是",
                "比如",
                "只要",
                "虽然",
                "不管",
                "不论",
                "这款",
                "这件",
                "它的",
                "它是",
                "可以把",
                "是一个",
                "给大家",
                "的时候",
                "的话",
                "以后",
                "之前",
                "分别是",
                "首先",
                "还有一个",
                "能不能",
                "为什么",
                "有没有",
                "多少",
            ],
        )
        || (starts(plain, &["如果", "只要", "虽然", "假如", "因为", "不管"])
            && ![
                "那就",
                "就会",
                "但是",
                "也能",
                "所以",
                "都能",
                "也可以",
                "就能",
            ]
            .iter()
            .any(|s| plain.contains(s))
            && !a.ends_with(['。', '！', '!']))
    {
        return None;
    }
    if gap < 1200
        && (starts(
            b,
            &[
                "所以",
                "但是",
                "而是",
                "那就",
                "那么就",
                "也就是说",
                "就可以",
                "就能",
                "才能",
                "才会",
                "就会",
                "从而",
                "的话",
                "对吧",
                "是不是",
                "没错",
                "是的",
            ],
        ) || a.ends_with(['？', '?']) && !b.is_empty())
    {
        return None;
    }
    if a.ends_with(['。', '！', '!', '；', ';', '？', '?']) || gap >= 650 {
        return Some(0);
    }
    if a.ends_with(['，', ',', '：', ':', '、', '…']) {
        return None;
    }
    if ends(
        plain,
        &[
            "了",
            "吗",
            "吧",
            "呀",
            "啊",
            "呢",
            "哦",
            "哈",
            "对不对",
            "是不是",
            "没问题",
            "没关系",
            "没错",
            "可以的",
            "就行",
            "就好",
            "好看",
            "舒服",
            "方便",
            "合适",
            "保暖",
            "有型",
            "显瘦",
            "显高",
            "到位",
            "感觉",
            "效果",
            "质感",
            "好搭",
            "百搭",
            "都可以",
            "进不去",
            "出不来",
            "这样子",
            "走路带风",
            "有层次",
            "不一样",
            "都能穿",
            "不勒",
            "不臃肿",
            "不透风",
            "也好看",
            "万多件",
            "万件",
        ],
    ) || gap >= 320
        || switch(b)
    {
        return Some(1);
    }
    if starts(
        b,
        &[
            "然后",
            "接下来",
            "大家看",
            "你们看",
            "你看",
            "我们这",
            "这款",
            "这一款",
            "这一件",
            "这条",
            "另外",
            "再来看",
            "现在",
            "好，",
            "好,",
            "来，",
            "来,",
        ],
    ) || (plain.chars().count() >= 6 && plain.ends_with('的'))
    {
        return Some(2);
    }
    // A recording can stop mid-sentence. EOF alone is not a speech boundary.
    None
}

fn head(s: &str) -> bool {
    starts(
        s.trim(),
        &[
            "这一款",
            "这一件",
            "这件",
            "这款",
            "这条",
            "你们看",
            "大家看",
            "看一下",
            "我们这",
            "今天给",
            "给大家看",
            "先看",
            "来看看",
            "现在给",
            "下面这",
        ],
    )
}
fn start_cost(rows: &[Cue], i: usize) -> Option<u8> {
    let text = rows[i].text.trim();
    if starts(
        text,
        &[
            "所以",
            "但是",
            "那就",
            "而是",
            "就会",
            "也就是说",
            "就可以",
            "的话",
            "才能",
            "从而",
            "对吧",
            "是的",
            "没错",
            "是不是",
            "然后再",
            "还有就是",
        ],
    ) {
        return None;
    }
    if i == 0
        || rows[i]
            .time
            .start_ms
            .saturating_sub(rows[i - 1].time.end_ms)
            >= 650
    {
        return Some(0);
    }
    if head(text) || text.strip_prefix("然后").is_some_and(head) {
        return Some(1);
    }
    joint(&rows[i - 1], Some(&rows[i]))
        .map(|v| v + u8::from(starts(text, &["而且", "还有", "然后", "并且"])))
}

fn timeline(rows: &Value) -> Result<Vec<Cue>, String> {
    let mut cues: Vec<Cue> =
        serde_json::from_value(rows.clone()).map_err(|_| "无法核对字幕断句，请重新选择字幕。")?;
    cues.sort_by_key(|c| (c.time.start_ms, c.time.end_ms));
    if cues.iter().any(|c| c.time.start_ms >= c.time.end_ms) {
        return Err("字幕时间无效，请检查字幕。".into());
    }
    Ok(cues)
}

pub(super) fn fit(
    report: &mut RulesReport,
    segments: &Value,
    rules: &Value,
    gaps: &[(u64, u64)],
) -> Result<(), String> {
    let (min, max) = limits(rules);
    if min > max {
        return Err("规则包时长和 25～65 秒限制没有交集，请更换规则包。".into());
    }
    let target = DurationPreference::speech();
    let preferred = target.target_min_ms..=target.target_max_ms;
    let ideal = target.optimal_ms.clamp(min, max);
    let rows = timeline(segments)?;
    let refs = rows.iter().collect::<Vec<_>>();
    let blocked = crate::liveclip_ai::selection::exclusions(&refs, report);
    let products: Vec<Product> =
        serde_json::from_value(rules["products"].clone()).unwrap_or_default();
    let catalog = Continuity::new(&products);
    let gap = rules["merge_gap_ms"].as_u64().unwrap_or(3000).min(3000);
    let words = |k: &str| {
        rules[k]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
    };
    let avoid = words("downrank");
    let exclude = words("exclude");
    let keep = words("keep");
    let safe = |a: u64, b: u64| {
        let i = blocked.partition_point(|t| t.end_ms <= a);
        !blocked.get(i).is_some_and(|t| t.start_ms < b)
            && !gaps.iter().any(|&(l, r)| a < r && b > l)
    };
    let mut edge = 0;
    let mut clean = vec![true; rows.len() + 1];
    for (i, c) in rows.iter().enumerate() {
        clean[i] = edge <= c.time.start_ms;
        edge = edge.max(c.time.end_ms);
    }
    let mut seeds = std::mem::take(&mut report.candidates);
    seeds.sort_by_key(|c| (c.time.start_ms, std::cmp::Reverse(c.time.end_ms)));
    // Rejoin two short consecutive model picks only with independent,
    // consistent product evidence. Never bridge unselected subtitles.
    let identity = |c: &liveclip_service::RuleCandidate| -> Option<String> {
        if !c.conflicts.is_empty() || !safe(c.time.start_ms, c.time.end_ms) {
            return None;
        }
        let mut id = products
            .iter()
            .find(|p| p.id == c.product_key)
            .map(|p| p.id.as_str());
        let first = rows.partition_point(|s| s.time.start_ms < c.time.start_ms);
        let last = rows.partition_point(|s| s.time.start_ms < c.time.end_ms);
        if first >= last
            || rows[first].time.start_ms != c.time.start_ms
            || rows[last - 1].time.end_ms != c.time.end_ms
        {
            return None;
        }
        let speech = rows[first..last]
            .iter()
            .map(|s| s.text.trim())
            .collect::<String>();
        if avoid.iter().any(|w| speech.contains(w)) {
            return None;
        }
        for part in std::iter::once(speech.as_str()).chain(
            c.reasons
                .iter()
                .filter_map(|s| s.strip_prefix("AI 补选 · ")),
        ) {
            if let Some(found) = catalog.identity(part).ok()? {
                if id.is_some_and(|old| old != found) {
                    return None;
                }
                id = Some(found);
            }
        }
        id.map(str::to_owned)
    };
    let mut joined = Vec::<liveclip_service::RuleCandidate>::new();
    for c in seeds {
        if let Some(last) = joined.last_mut()
            && last.time.end_ms == c.time.start_ms
            && last.time.end_ms.saturating_sub(last.time.start_ms) < min
            && c.time.end_ms.saturating_sub(c.time.start_ms) < min
            && (min..=max).contains(&c.time.end_ms.saturating_sub(last.time.start_ms))
            && let Some(key) = identity(last)
            && identity(&c).as_ref() == Some(&key)
        {
            last.time.end_ms = c.time.end_ms;
            last.reasons.extend(c.reasons);
            last.evidence_segment_ids.extend(c.evidence_segment_ids);
        } else {
            joined.push(c);
        }
    }
    let seeds = joined;
    let mut used = 0;
    for (idx, seed) in seeds.iter().enumerate() {
        let (a, b) = (seed.time.start_ms, seed.time.end_ms);
        if b <= a || a < used || !seed.conflicts.is_empty() || !safe(a, b) {
            continue;
        }
        let l = rows.partition_point(|c| c.time.start_ms < a);
        let r = rows.partition_point(|c| c.time.start_ms < b);
        if l >= r
            || rows[l].time.start_ms != a
            || rows[r - 1].time.end_ms != b
            || !clean[l]
            || !clean[r]
        {
            continue;
        }
        let text =
            |i: usize, j: usize| rows[i..j].iter().map(|c| c.text.trim()).collect::<String>();
        let source = text(l, r);
        let spoken = catalog.identity(&source);
        let id = products
            .iter()
            .find(|p| p.id == seed.product_key)
            .map(|p| p.id.as_str())
            .or(spoken.ok().flatten());
        let can_add =
            spoken.is_ok() && id.is_none_or(|k| spoken.ok().flatten().is_none_or(|v| v == k));
        let left_limit = idx
            .checked_sub(1)
            .map_or(used, |p| seeds[p].time.end_ms.max(used));
        let right_limit = seeds.get(idx + 1).map_or(u64::MAX, |c| c.time.start_ms);
        // Extend only a neighbouring continuation. Never pad with unselected chat.
        let related = |c: &Cue| {
            let s = c.text.trim();
            can_add
                && !s.is_empty()
                && !avoid.iter().any(|w| s.contains(w))
                && catalog.identity(s).is_ok_and(|m| match m {
                    Some(k) => Some(k) == id,
                    None => {
                        keep.iter().any(|w| s.contains(w))
                            || starts(
                                s,
                                &[
                                    "它的",
                                    "它是",
                                    "穿起来",
                                    "版型",
                                    "上身",
                                    "所以它",
                                    "那就",
                                    "就能",
                                    "也可以",
                                    "对吧",
                                    "是吧",
                                    "对不对",
                                    "如果你",
                                    "因为它",
                                    "而且它",
                                    "搭配",
                                    "袖口",
                                    "面料",
                                    "保暖",
                                    "然后颜色",
                                    "黑色",
                                    "咖色",
                                    "灰色",
                                    "白色",
                                    "其中我们还有",
                                    "就是我们的",
                                    "卖了",
                                    "你也可以选择",
                                    "扣起来",
                                    "全部扣",
                                    "你立起来",
                                    "它又",
                                    "就是有层次",
                                    "而且走路",
                                ],
                            )
                    }
                })
        };
        let mut lo = l;
        let mut hi = r;
        while lo > 0 && l - lo < 12 {
            let c = &rows[lo - 1];
            if c.time.start_ms < left_limit
                || a.saturating_sub(c.time.start_ms) > 10_000
                || rows[lo].time.start_ms.saturating_sub(c.time.end_ms) > gap.min(800)
                || joint(c, Some(&rows[lo])) == Some(0)
                || !related(c)
            {
                break;
            }
            lo -= 1;
        }
        while hi < rows.len() && hi - r < 12 {
            let c = &rows[hi];
            if c.time.end_ms > right_limit
                || c.time.end_ms.saturating_sub(b) > 10_000
                || c.time.start_ms.saturating_sub(rows[hi - 1].time.end_ms) > gap.min(800)
                || joint(&rows[hi - 1], Some(c)) == Some(0)
                || !related(c)
            {
                break;
            }
            hi += 1;
        }

        // Rank complete boundaries before distance to 40 s. A normal pick
        // must keep most of its evidence. Long picks may yield two sentences.
        let mut cursor = lo;
        let long = b - a > max;
        while cursor < hi {
            let mut best = None;
            for i in cursor..hi {
                let start = rows[i].time.start_ms;
                if start >= b || b - start < min.saturating_sub(10_000) {
                    break;
                }
                if !long && start > a.saturating_add(6000) {
                    break;
                }
                if !clean[i] || start < used {
                    continue;
                }
                let Some(open) = start_cost(&rows, i) else {
                    continue;
                };
                for j in i..hi {
                    let c = &rows[j];
                    let end = c.time.end_ms;
                    let len = end.saturating_sub(start);
                    if len > max
                        || c.text.trim().is_empty()
                        || j > i
                            && (c.time.start_ms.saturating_sub(rows[j - 1].time.end_ms) > gap
                                || switch(&c.text))
                    {
                        break;
                    }
                    if len < min || !clean[j + 1] || !safe(start, end) {
                        continue;
                    }
                    let kept = end.min(b).saturating_sub(start.max(a));
                    if kept < len / 2 || (!long && kept < (b - a) * 3 / 4) {
                        continue;
                    }
                    let Some(close) = joint(c, rows.get(j + 1)) else {
                        continue;
                    };
                    let changed = i < l || j >= r;
                    let grace = !preferred.contains(&len);
                    let split = long
                        && b.saturating_sub(end) >= min
                        && start_cost(&rows, (j + 1).min(rows.len() - 1)).is_some();
                    let rank = (
                        close.max(open) >= 3,
                        !split,
                        grace,
                        close >= 2,
                        open >= 2,
                        len.abs_diff(ideal)
                            + (start.abs_diff(a) + end.abs_diff(b)) / 4
                            + u64::from(open + close) * 1800,
                        i,
                        j + 1,
                    );
                    if best.is_some_and(|prev| rank >= prev) {
                        continue;
                    }
                    let content = text(i, j + 1);
                    // Grace is for a selected, self-contained selling point, not
                    // for a sales prompt, a product switch or an arbitrary tail.
                    if grace {
                        let picked = seed.reasons.iter().any(|s| s.starts_with("AI "));
                        if (!picked && id.is_none() && !keep.iter().any(|w| content.contains(w)))
                            || avoid.iter().any(|w| content.contains(w))
                            || catalog.identity(&content).is_err()
                        {
                            continue;
                        }
                    }
                    if exclude.iter().any(|w| content.contains(w))
                        || (changed
                            && (catalog.identity(&content) != spoken
                                || avoid.iter().any(|w| content.contains(w))))
                    {
                        continue;
                    }
                    if let Some(k) = id
                        && catalog
                            .identity(&content)
                            .ok()
                            .flatten()
                            .is_some_and(|v| v != k)
                    {
                        continue;
                    }
                    best = Some(rank);
                }
            }
            let Some((_, _, _, _, _, _, i, j)) = best else {
                break;
            };
            let mut selected = seed.clone();
            used = rows[j - 1].time.end_ms;
            selected.time = TimeSpan {
                start_ms: rows[i].time.start_ms,
                end_ms: used,
            };
            selected.evidence_segment_ids =
                rows[i..j].iter().map(|c| c.segment_id.clone()).collect();
            report.candidates.push(selected);
            if !long || b.saturating_sub(used) < min {
                break;
            }
            cursor = j;
        }
    }
    Ok(())
}

/// A picture repair must still start on a clean speech boundary.
pub(super) fn recovered_start(
    segments: &Value,
    span: &TimeSpan,
    after: u64,
    min: u64,
) -> Option<u64> {
    let rows = timeline(segments).ok()?;
    let first = rows.partition_point(|c| c.time.start_ms < span.start_ms);
    let end = rows.partition_point(|c| c.time.start_ms < span.end_ms);
    if first >= end
        || rows[first].time.start_ms != span.start_ms
        || rows[end - 1].time.end_ms != span.end_ms
        || rows[first..end]
            .windows(2)
            .any(|p| p[0].time.end_ms > p[1].time.start_ms)
    {
        return None;
    }
    let mut edge = 0;
    for (i, c) in rows.iter().enumerate() {
        let a = c.time.start_ms;
        if a > span.start_ms.saturating_add(3000) {
            break;
        }
        if a >= after
            && a > span.start_ms
            && edge <= a
            && span.end_ms.saturating_sub(a) >= min
            && start_cost(&rows, i).is_some()
        {
            return Some(a);
        }
        edge = edge.max(c.time.end_ms);
    }
    None
}

#[cfg(test)]
#[path = "bounds_tests.rs"]
mod tests;
