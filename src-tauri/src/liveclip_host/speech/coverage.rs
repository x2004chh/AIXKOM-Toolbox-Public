//! Detect holes in text independently from holes in the media. Listen to the
//! actual samples twice before accepting new words. Never stretch the last cue
//! over a silence. Original machine checkpoints and edited tracks remain intact.
use super::{RATE, recheck};
use liveclip_service::{AsrWindow, TaskResult, TimeSpan, TranscriptSegment, WindowOutput};
use serde_json::json;
use std::collections::BTreeMap;

const GAP: u64 = 4_000;
const PIECE: u64 = 18_000;
const BUDGET: usize = 72;
const BYTES: u64 = RATE * 2 / 1000;
fn norm(s: &str) -> Vec<char> {
    s.chars()
        .filter(|x| x.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .take(1024)
        .collect()
}
fn text(cues: &[TranscriptSegment]) -> Vec<char> {
    cues.iter().flat_map(|x| norm(&x.text)).take(1024).collect()
}
fn mid(r: &TranscriptSegment) -> u64 {
    r.time.start_ms + (r.time.end_ms - r.time.start_ms) / 2
}
fn compressed(c: &TranscriptSegment) -> bool {
    let len = c.text.chars().filter(char::is_ascii_alphabetic).count() as u64;
    len >= 9 && len * 1000 > (c.time.end_ms - c.time.start_ms) * 14
}
fn crowded(c: &TranscriptSegment) -> bool {
    let ms = c.time.end_ms - c.time.start_ms;
    ms >= 12000 || c.text.len() >= 70 && norm(&c.text).len() >= 70
}

// Multiset overlap of adjacent characters. Require enough corroborated words,
// not just matching "嗯", punctuation, silence, credits or a stock phrase.
fn agrees(left: &[char], right: &[char]) -> bool {
    let (n, m) = (left.len().min(right.len()), left.len().max(right.len()));
    if n < 6 || n * 2 < m {
        return false;
    }
    let mut pairs = BTreeMap::new();
    for v in left.windows(2) {
        *pairs.entry((v[0], v[1])).or_insert(0usize) += 1
    }
    let mut common = 0;
    for v in right.windows(2) {
        if let Some(k) = pairs.get_mut(&(v[0], v[1]))
            && *k > 0
        {
            *k -= 1;
            common += 1
        }
    }
    common >= 3 && common * 100 >= (n - 1) * 43 && common * 100 >= (m - 1) * 30
}

// Cheap speech activity screen only. It cannot identify words. Reject digital
// silence, DC and flat noise/tones before any expensive secondary inference.
fn active(pcm: &[u8]) -> bool {
    let mut power: Vec<u64> = Vec::new();
    for block in pcm.chunks_exact(1600) {
        let (mut sum, mut sq) = (0i64, 0i64);
        for b in block.chunks_exact(2) {
            let v = i16::from_le_bytes([b[0], b[1]]) as i64;
            sum += v;
            sq += v * v
        }
        power.push(((sq * 800 - sum * sum) / 640000) as u64);
    }
    let n = power.len();
    if n < 11 {
        return false;
    }
    power.sort_unstable();
    power[n * 3 / 4] > 90 * 90 && power[n * 9 / 10] > power[n / 10].saturating_mul(2)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Missing,
    Long,
    Compressed,
}
impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Long => "long",
            Self::Compressed => "compressed",
        }
    }
}
#[derive(Clone, Copy, Debug)]
struct Span {
    a: u64,
    z: u64,
    kind: Kind,
}
fn targets(rows: &[TranscriptSegment], start: u64, end: u64) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut last = start;
    for row in rows {
        let a = row.time.start_ms;
        if a >= last + GAP {
            spans.push(Span {
                a: last,
                z: a,
                kind: Kind::Missing,
            })
        }
        last = last.max(row.time.end_ms)
    }
    if end >= last + GAP {
        spans.push(Span {
            a: last,
            z: end,
            kind: Kind::Missing,
        })
    }
    let mut occupied = 0;
    for (i, r) in rows.iter().enumerate() {
        if r.time.start_ms < occupied || !compressed(r) {
            continue;
        }
        // Never infer a replacement word solely from a 200 ms crop. Include
        // whole neighbouring lines so the spoken context can be confirmed.
        let (mut lo, mut hi) = (i, i);
        while lo > 0
            && r.time.start_ms - rows[lo].time.start_ms < 3600
            && rows[lo - 1].time.start_ms >= occupied
            && !crowded(&rows[lo - 1])
            && rows[lo].time.start_ms < rows[lo - 1].time.end_ms + 500
        {
            lo -= 1
        }
        while hi + 1 < rows.len()
            && rows[hi].time.end_ms.saturating_sub(r.time.end_ms) < 3600
            && !crowded(&rows[hi + 1])
            && rows[hi + 1].time.start_ms < rows[hi].time.end_ms + 500
        {
            hi += 1
        }
        let (a, z) = (rows[lo].time.start_ms, rows[hi].time.end_ms);
        if (3500..=22000).contains(&z.saturating_sub(a)) {
            spans.push(Span {
                a,
                z,
                kind: Kind::Compressed,
            });
            occupied = z;
        }
    }
    for r in rows.iter().filter(|r| crowded(r)) {
        if r.time.end_ms - r.time.start_ms <= 32000 {
            spans.push(Span {
                a: r.time.start_ms,
                z: r.time.end_ms,
                kind: Kind::Long,
            })
        }
    }
    spans.sort_by_key(|s| (s.kind != Kind::Missing, s.a, s.z));
    spans
}

fn keep(mut rows: Vec<TranscriptSegment>, a: u64, z: u64) -> Vec<TranscriptSegment> {
    rows.retain_mut(|c| {
        if c.time.start_ms >= c.time.end_ms
            || !(a..z).contains(&mid(c))
            || recheck::artifact(&c.text)
        {
            return false;
        }
        c.time.start_ms = c.time.start_ms.max(a);
        c.time.end_ms = c.time.end_ms.min(z);
        c.time.end_ms - c.time.start_ms >= 80 && !norm(&c.text).is_empty()
    });
    rows.sort_by_key(|r| (r.time.start_ms, r.time.end_ms));
    if rows
        .windows(2)
        .any(|p| p[0].time.end_ms > p[1].time.start_ms)
        || !recheck::ranges(&rows).is_empty()
    {
        return vec![];
    }
    let w = text(&rows);
    let s: String = w.iter().collect();
    if w.len() < 6
        || w.len() as u64 * 1000 > (z - a + 1000) * 14
        || rows.iter().any(compressed)
        || [
            "字幕由",
            "字幕组",
            "字幕君",
            "感谢观看",
            "謝謝觀看",
            "thanksforwatching",
            "请不吝点赞",
            "amaraorg",
        ]
        .iter()
        .any(|k| s.contains(k))
    {
        return vec![];
    }
    rows
}

fn covered(rows: &[TranscriptSegment]) -> u64 {
    rows.iter().map(|c| c.time.end_ms - c.time.start_ms).sum()
}

fn trim_to_core(rows: &mut Vec<TranscriptSegment>, scope: &AsrWindow) -> usize {
    let (a, z) = (scope.core.start_ms, scope.core.end_ms);
    let mut trimmed = 0;
    rows.retain_mut(|s| {
        if s.time.start_ms >= s.time.end_ms || !(a..z).contains(&mid(s)) {
            return false;
        }
        if s.time.start_ms < a || s.time.end_ms > z {
            s.time.start_ms = s.time.start_ms.max(a);
            s.time.end_ms = s.time.end_ms.min(z);
            trimmed += 1
        }
        true
    });
    rows.sort_by_key(|s| (s.time.start_ms, s.time.end_ms));
    trimmed
}

pub(super) fn needs_review(rows: &[TranscriptSegment]) -> bool {
    let mut end = 0;
    for r in rows {
        if r.time.start_ms >= r.time.end_ms
            || r.time.start_ms < end
            || r.time.start_ms - end >= GAP
            || crowded(r)
            || compressed(r)
        {
            return true;
        }
        end = r.time.end_ms;
    }
    false
}
pub(super) fn recover(
    mut out: WindowOutput,
    window: &AsrWindow,
    bytes: &[u8],
    mut listen: impl FnMut(usize, &AsrWindow, &[u8]) -> TaskResult<Vec<TranscriptSegment>>,
) -> TaskResult<WindowOutput> {
    let WindowOutput::Segments {
        segments,
        engine_result,
    } = &mut out
    else {
        return Ok(out);
    };
    let trimmed = trim_to_core(segments, window);
    let first = window.decode.start_ms;
    let last = (first + bytes.len() as u64 / BYTES).min(window.decode.end_ms);
    let samples =
        |a: u64, z: u64| &bytes[((a - first) * BYTES) as usize..((z - first) * BYTES) as usize];
    let mut tries = 0;
    let mut appended = 0;
    let mut events = Vec::new();
    // Never create speech over a verified media discontinuity. The adapter
    // also re-applies its media mask after any secondary decode.
    let blocked: Vec<_> = engine_result["audio_gaps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|g| g["start_ms"].as_u64().zip(g["end_ms"].as_u64()))
        .collect();
    for span in targets(segments, window.core.start_ms, window.core.end_ms.min(last)) {
        let Span { a, z, kind } = span;
        if a >= z || a < first || z > last || blocked.iter().any(|&(s, e)| s < z && e > a) {
            continue;
        }
        let before = tries;
        let pieces = (z - a).div_ceil(PIECE);
        let mut proposed = Vec::new();
        let mut confirmed = 0;
        let mut skipped = 0;
        let mut uncertain = 0;
        for part in 0..pieces {
            let x = a + (z - a) * part / pieces;
            let y = a + (z - a) * (part + 1) / pieces;
            if !active(samples(x, y)) {
                skipped += 1;
                continue;
            }
            let mut runs = Vec::new();
            let mut tested = Vec::new();
            // First use only the hole. Its neighbours cannot leak into that
            // result. For confirmation, listen with real surrounding speech.
            let mut chosen = None;
            for (pre, post) in [(0u64, 0u64), (3150, 2700), (1250, 3100)] {
                if tries >= BUDGET {
                    break;
                }
                let from = x.saturating_sub(pre).max(first);
                let to = y.saturating_add(post).min(last);
                if tested.contains(&(from, to)) {
                    continue;
                }
                tested.push((from, to));
                tries += 1;
                let scope = AsrWindow {
                    number: window.number,
                    core: TimeSpan {
                        start_ms: x,
                        end_ms: y,
                    },
                    decode: TimeSpan {
                        start_ms: from,
                        end_ms: to,
                    },
                };
                let cues = keep(listen(tries, &scope, samples(from, to))?, x, y);
                if cues.is_empty() || (covered(&cues) * 2 < y - x && text(&cues).len() < 10) {
                    continue;
                }
                let v = text(&cues);
                if let Some(i) = runs
                    .iter()
                    .position(|(_, w): &(Vec<TranscriptSegment>, Vec<char>)| agrees(w, &v))
                {
                    let (previous, _) = runs.swap_remove(i);
                    chosen = Some(previous);
                    break;
                }
                runs.push((cues, v));
            }
            if let Some(replacement) = chosen {
                proposed.extend(replacement);
                confirmed += 1
            } else {
                uncertain += 1
            }
        }
        let prev: Vec<_> = segments
            .iter()
            .filter(|c| c.time.start_ms < z && c.time.end_ms > a)
            .cloned()
            .collect();
        let mut accepted = !proposed.is_empty() && recheck::ranges(&proposed).is_empty();
        if kind != Kind::Missing {
            // A blank can be repaired partially. Substitution of *existing*
            // words requires full coverage, corroboration and intact context.
            let clean: Vec<_> = prev.iter().filter(|c| !compressed(c)).cloned().collect();
            accepted &= confirmed == pieces
                && covered(&proposed) * 4 >= (z - a) * 3
                && prev
                    .iter()
                    .all(|s| s.time.start_ms >= a && s.time.end_ms <= z)
                && agrees(&text(&clean), &text(&proposed))
                && (kind == Kind::Compressed
                    || proposed.len() > prev.len() && !proposed.iter().any(crowded));
        } else {
            accepted &= prev.is_empty()
        }
        if accepted {
            if !prev.is_empty() {
                segments.retain(|c| c.time.start_ms >= z || c.time.end_ms <= a)
            }
            for cue in &mut proposed {
                let id = format!("coverage-{appended}");
                cue.segment_id = id.clone();
                cue.raw_segment_ids = vec![id.clone()];
                if let Some(ticks) = engine_result["raw_ticks"].as_array_mut() {
                    ticks.push(json!([
                        id,
                        (cue.time.start_ms - first) / 10,
                        (cue.time.end_ms - first).div_ceil(10)
                    ]));
                }
                appended += 1;
            }
            segments.extend(proposed.iter().cloned());
        }
        events.push(json!({"start_ms":a,"end_ms":z,"kind":kind.label(),"before":prev.len(),
            "after":if accepted{proposed.len()}else{prev.len()},"accepted":accepted,"attempts":tries-before,
            "confirmed":confirmed,"pieces":pieces,"uncertain":uncertain,"inactive":skipped,
            "covered_ms":if accepted{covered(&proposed)}else{0}}));
    }
    segments.sort_by_key(|c| (c.time.start_ms, c.time.end_ms));
    engine_result["coverage_review"] = json!(events);
    engine_result["trimmed_edges"] = json!(trimmed);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cue(a: u64, z: u64, w: &str) -> TranscriptSegment {
        let id = format!("worker-{a}");
        TranscriptSegment {
            segment_id: id.clone(),
            raw_segment_ids: vec![id],
            time: TimeSpan {
                start_ms: a,
                end_ms: z,
            },
            text: w.into(),
        }
    }
    fn scope() -> AsrWindow {
        AsrWindow {
            number: 1,
            core: TimeSpan {
                start_ms: 600000,
                end_ms: 610000,
            },
            decode: TimeSpan {
                start_ms: 598000,
                end_ms: 612000,
            },
        }
    }
    fn output(rows: Vec<TranscriptSegment>) -> WindowOutput {
        WindowOutput::Segments {
            segments: rows,
            engine_result: json!({"raw_ticks":[]}),
        }
    }
    fn pcm() -> Vec<u8> {
        (0..224000i32)
            .flat_map(|i| {
                ((i % 12 - 6) as i16 * if i / 800 % 3 == 0 { 44i16 } else { 544i16 }).to_le_bytes()
            })
            .collect()
    }
    fn patchword() -> Vec<TranscriptSegment> {
        vec![
            cue(601000, 604000, "连帽外套有两个颜色"),
            cue(604000, 609000, "宽松版型配直筒裤"),
        ]
    }
    #[test]
    fn independent_crops_fill_only_the_blank_and_keep_segment_ids() {
        let original = vec![
            cue(599400, 601000, "第一件"),
            cue(609000, 610600, "还有第二件"),
        ];
        assert!(needs_review(&original));
        let mut crops = Vec::new();
        let out = recover(output(original), &scope(), &pcm(), |_, w, pcm| {
            crops.push(w.decode.start_ms);
            assert_eq!(pcm.len() as u64, (w.decode.end_ms - w.decode.start_ms) * 32);
            Ok(patchword())
        })
        .unwrap();
        let WindowOutput::Segments {
            segments,
            engine_result,
        } = out
        else {
            panic!()
        };
        assert_eq!(crops, [601000, 598000]);
        assert_eq!(segments.len(), 4);
        assert_eq!(segments[0].time.start_ms, 600000);
        assert_eq!(segments[3].time.end_ms, 610000);
        assert_eq!(segments[0].segment_id, "worker-599400");
        assert_eq!(segments[1].segment_id, "coverage-0");
        assert_eq!(engine_result["trimmed_edges"], 2);
        assert_eq!(engine_result["coverage_review"][0]["accepted"], true);
        assert_eq!(engine_result["raw_ticks"][0][1], 300);
        assert!(!needs_review(&[cue(0, 1500, "短句")]));
    }
    #[test]
    fn no_words_over_silence_constant_tone_or_missing_audio() {
        let mut data = vec![0u8; 448000];
        for _ in 0..2 {
            let no = recover(output(vec![]), &scope(), &data, |_, _, _| panic!()).unwrap();
            assert!(matches!(no,WindowOutput::Segments{segments,..} if segments.is_empty()));
            for (i, b) in data.chunks_exact_mut(2).enumerate() {
                b.copy_from_slice(&if i % 2 == 0 { 3200i16 } else { -3200i16 }.to_le_bytes())
            }
        }
        let blocked = WindowOutput::Segments {
            segments: vec![],
            engine_result: json!({"audio_gaps":[{"start_ms":604000,"end_ms":604300}]}),
        };
        recover(blocked, &scope(), &pcm(), |_, _, _| panic!()).unwrap();
    }
    #[test]
    fn conflicting_crops_retain_unverified_blank_and_cancellation_propagates() {
        let out = recover(output(vec![]), &scope(), &pcm(), |n, _, _| {
            Ok(match n {
                1 => patchword(),
                2 => vec![cue(600100, 609900, "其他颜色明天再试")],
                _ => vec![cue(601000, 609000, "字幕由字幕组提供")],
            })
        })
        .unwrap();
        let WindowOutput::Segments {
            segments,
            engine_result,
        } = out
        else {
            panic!()
        };
        assert!(segments.is_empty());
        assert_eq!(engine_result["coverage_review"][0]["uncertain"], 1);
        let error = recover(output(vec![]), &scope(), &pcm(), |_, _, _| {
            Err(crate::liveclip_host::fault(
                liveclip_service::ErrorCode::Cancelled,
                "cancelled",
                false,
            ))
        })
        .unwrap_err();
        assert_eq!(error.code, liveclip_service::ErrorCode::Cancelled);
    }
    #[test]
    fn two_adjacent_windows_cannot_both_own_the_same_time() {
        let mut a = vec![
            cue(599000, 600200, "重复边界"),
            cue(599600, 600950, "左边"),
            cue(609400, 610400, "右边"),
            cue(609800, 611900, "下段"),
        ];
        assert!(needs_review(&a));
        assert_eq!(trim_to_core(&mut a, &scope()), 2);
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].time.start_ms, 600000);
        assert_eq!(a[1].time.end_ms, 610000);
    }
    #[test]
    fn long_and_compressed_lines_require_full_corroboration() {
        let raw = vec![
            cue(600000, 603900, "连帽外套有两个颜色"),
            cue(603900, 604100, "it is going to be wrong"),
            cue(604100, 610000, "宽松版型配直筒裤"),
        ];
        let out = recover(output(raw), &scope(), &pcm(), |_, _, _| Ok(patchword())).unwrap();
        let WindowOutput::Segments {
            segments,
            engine_result,
        } = out
        else {
            panic!()
        };
        assert_eq!(segments.len(), 2);
        assert_eq!(engine_result["coverage_review"][0]["kind"], "compressed");
        let old = vec![cue(600000, 614200, "连帽外套一共给大家做了两种颜色")];
        assert!(crowded(&old[0]));
        assert_eq!(targets(&old, 600000, 614200)[0].kind, Kind::Long);
        assert!(!agrees(&norm("你好"), &norm("你好")));
        assert!(!agrees(&norm("这件夹克适合搭配"), &norm("面料很有垂感")));
    }
}
