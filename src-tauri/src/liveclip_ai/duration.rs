//! Resolve short supplement picks against adjacent, intact subtitle cues.
//! Review mode never reaches this stage: its exact original ranges are immutable.
use super::{RuleCandidate, TimeSpan, TranscriptSegment, Value, span, valid_window};
use crate::quick_cut::products::Continuity;
use liveclip_rules::{DurationPreference, Product};

fn ends(text: &str) -> bool {
    let t = text.trim_end();
    t.ends_with(['。', '！', '？', '!', '?', '；', ';', '…'])
        || [
            "可以了",
            "没问题",
            "对吧",
            "好吧",
            "是不是",
            "这样子",
            "讲完了",
        ]
        .iter()
        .any(|x| t.ends_with(x))
}

fn follows(text: &str) -> bool {
    [
        "它的",
        "它是",
        "这个版",
        "这个料",
        "这款的",
        "这件的",
        "穿起来",
        "穿上去",
        "穿在身上",
        "你看它",
        "你看这个",
        "所以它",
        "而且它",
        "然后它",
        "尤其是",
        "上身",
    ]
    .iter()
    .any(|s| text.trim_start().starts_with(s))
}

fn supplement(c: &RuleCandidate) -> bool {
    c.product_key == "语义补选"
        && c.conflicts.is_empty()
        && c.reasons.iter().any(|s| s.starts_with("AI 补选 · "))
}

pub(super) fn finish(
    rows: &[&TranscriptSegment],
    clips: Vec<RuleCandidate>,
    pref: DurationPreference,
    rules: &Value,
    blocked: impl Fn(&TimeSpan) -> bool,
) -> Vec<RuleCandidate> {
    let min = rules["min_duration_ms"].as_u64().unwrap_or(0);
    let max = rules["max_duration_ms"].as_u64().unwrap_or(90_000);
    let gap = rules["merge_gap_ms"].as_u64().unwrap_or(3_000);
    let terms = |k: &str| {
        rules[k]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
    };
    let keep = terms("keep");
    let avoid = terms("downrank");
    let products =
        serde_json::from_value::<Vec<Product>>(rules["products"].clone()).unwrap_or_default();
    let catalog = Continuity::new(&products);
    let texts =
        |source: &[&TranscriptSegment]| source.iter().map(|s| s.text.trim()).collect::<String>();
    let negative = |text: &str| avoid.iter().any(|word| text.contains(word));
    let identity = |c: &RuleCandidate, source: &[&TranscriptSegment]| {
        let text = texts(source);
        if negative(&text) {
            return Err(());
        }
        let spoken = catalog.identity(&text)?;
        let mut id = spoken;
        for reason in &c.reasons {
            if let Some(title) = reason.strip_prefix("AI 补选 · ")
                && let Some(hint) = catalog.identity(title)?
            {
                if id.is_some_and(|key| key != hint) {
                    return Err(());
                }
                id = Some(hint);
            }
        }
        Ok(id)
    };
    // Keep a 25–30 s pick intact for the final joint and content checks.
    // The quick-cut pass can still extend it on matching evidence.
    let standalone_min = if pref == DurationPreference::speech() {
        min.max(DurationPreference::speech_limits().0)
    } else {
        pref.target_min_ms
    };
    let mut out = Vec::with_capacity(clips.len());
    let mut clips = clips.into_iter().peekable();
    while let Some(mut c) = clips.next() {
        if !supplement(&c) || c.time.end_ms - c.time.start_ms >= standalone_min {
            out.push(c);
            continue;
        }
        let a = rows.partition_point(|s| s.time.start_ms < c.time.start_ms);
        let b = a + c.evidence_segment_ids.len();
        let Some(source) = rows.get(a..b).filter(|r| {
            !r.is_empty() && r.iter().map(|s| &s.segment_id).eq(&c.evidence_segment_ids)
        }) else {
            out.push(c);
            continue;
        };
        let Ok(id) = identity(&c, source) else {
            // A short sales prompt or a change of item is not a standalone explanation.
            continue;
        };
        // Join two complementary, explicitly identified parts of the same item.
        // Both must have been selected by the model; do not fill intervening text.
        if let Some(next) = clips.peek().filter(|n| supplement(n)) {
            let end = b + next.evidence_segment_ids.len();
            if let Some(right) = rows.get(b..end).filter(|r| !r.is_empty())
                && right
                    .iter()
                    .map(|s| &s.segment_id)
                    .eq(&next.evidence_segment_ids)
                && id.is_some()
                && identity(next, right) == Ok(id)
                && next.time.start_ms.saturating_sub(c.time.end_ms) < 1200
                && (!ends(&rows[b - 1].text) || follows(&rows[b].text))
                && valid_window(&rows[a..end], pref.target_min_ms, pref.target_max_ms, gap)
                && !blocked(&span(&rows[a..end]))
            {
                let mut right = clips.next().unwrap();
                c.time.end_ms = right.time.end_ms;
                c.evidence_segment_ids
                    .append(&mut right.evidence_segment_ids);
                c.reasons.append(&mut right.reasons);
                c.reasons.push("同款连续讲解，合并相邻补选".into());
                out.push(c);
                continue;
            }
        }
        // Search for a natural end only while every new cue continues the
        // explanation. A full stop, change of product, a sale prompt, other
        // selected clip or an excluded interval is a hard stop for extension.
        let limit = clips.peek().map(|n| n.time.start_ms).unwrap_or(u64::MAX);
        let mut best = None;
        let mut edge = c.time.end_ms;
        for i in b..rows.len().min(b + 32) {
            let row = rows[i];
            let text = row.text.trim();
            if row.time.start_ms < edge
                || row.time.end_ms > limit
                || row.time.end_ms - c.time.start_ms > pref.target_max_ms
                || row.time.start_ms - edge > gap
                || row.time.start_ms - edge >= 1200
                || (ends(&rows[i - 1].text) && !follows(text))
                || text.is_empty()
                || negative(text)
                || blocked(&row.time)
            {
                break;
            }
            let Ok(mention) = catalog.identity(text) else {
                break;
            };
            if mention.is_some() && mention != id {
                break;
            }
            if mention.is_none() && !follows(text) && !keep.iter().any(|k| text.contains(k)) {
                break;
            }
            edge = row.time.end_ms;
            let length = edge - c.time.start_ms;
            if length < pref.target_min_ms || ((i + 1 - a) as u64) < pref.min_sentence_count {
                continue;
            }
            let complete = ends(text)
                || rows
                    .get(i + 1)
                    .is_none_or(|next| next.time.start_ms.saturating_sub(edge) >= 1200);
            let rank = (!complete, length.abs_diff(pref.optimal_ms), i + 1);
            if best.is_none_or(|prev| rank < prev) {
                best = Some(rank);
            }
            if complete {
                break;
            }
        }
        if let Some((_, _, end)) = best {
            let extended = &rows[a..end];
            let proposed = span(extended);
            if !blocked(&proposed)
                && valid_window(extended, min, max, gap)
                && identity(&c, extended) == Ok(id)
            {
                c.time = proposed;
                c.evidence_segment_ids
                    .extend(rows[b..end].iter().map(|s| s.segment_id.clone()));
                c.reasons.push("按连续原字幕补全同款讲解".into());
            }
        }
        if c.time.end_ms - c.time.start_ms < pref.target_min_ms {
            // ASR often omits punctuation. Also accept a clean pause or a named
            // product with an actual selling point, not a fragment of generic chat.
            let text = texts(source);
            let complete = ends(&rows[b - 1].text)
                || rows
                    .get(b)
                    .is_none_or(|next| next.time.start_ms.saturating_sub(c.time.end_ms) >= 1_200);
            let described = catalog.identity(&text).ok().flatten().is_some()
                && keep.iter().any(|k| text.contains(k));
            if (source.len() as u64) < pref.min_sentence_count || !(complete || described) {
                continue;
            }
            c.reasons.push("保留有独立收尾或商品卖点的短讲解".into());
        }
        out.push(c);
    }
    out
}
