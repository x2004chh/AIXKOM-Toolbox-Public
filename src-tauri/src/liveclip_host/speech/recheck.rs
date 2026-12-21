//! Whisper can repeat a line through the rest of a window even when audio changes.
//! Re-listen only to suspect regions, with a fresh context. Never manufacture text.
use super::RATE;
use liveclip_service::{AsrWindow, TaskResult, TimeSpan, TranscriptSegment, WindowOutput};
use serde_json::json;

fn normalized(s: &str) -> String {
    s.chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn inside(s: &str) -> bool {
    if s.len() < 10 {
        return false;
    }
    let chars: Vec<_> = s.chars().collect();
    for n in 2..=12.min(chars.len() / 5) {
        if chars.windows(n * 5).any(|w| w[..n * 4] == w[n..]) {
            return true;
        }
    }
    false
}

pub(super) fn ranges(rows: &[TranscriptSegment]) -> Vec<(u64, u64)> {
    let mut candidates = Vec::new();
    let words: Vec<_> = rows.iter().map(|r| normalized(&r.text)).collect();
    for period in 1..=4 {
        let mut i = 0;
        while i + period < rows.len() {
            let start = i;
            while i + period < rows.len()
                && !words[i].is_empty()
                && words[i] == words[i + period]
                && rows[i + period].time.start_ms
                    <= rows[i + period - 1].time.end_ms.saturating_add(2200)
            {
                i += 1
            }
            if start == i {
                i += 1;
                continue;
            }
            let end = i + period;
            let count = (end - start) / period;
            let letters = words[start..start + period]
                .iter()
                .map(|s| s.chars().count())
                .sum::<usize>();
            let a = rows[start].time.start_ms;
            let z = rows[end - 1].time.end_ms;
            if count >= (if period == 1 { 4 } else { 3 })
                && (letters >= 3 || count >= 6)
                && z.saturating_sub(a) >= 3000
            {
                candidates.push((a, z));
            }
        }
    }
    for (cue, word) in rows.iter().zip(words.iter()) {
        if inside(word) {
            candidates.push((cue.time.start_ms, cue.time.end_ms))
        }
    }
    // A short change of punctuation or an intervening fragment should not create
    // two separate cuts. Include recurring lead-ins around a credit loop.
    candidates.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::new();
    for (a, z) in candidates {
        if let Some(last) = merged.last_mut()
            && a <= last.1.saturating_add(3000)
        {
            last.1 = last.1.max(z);
        } else if a < z {
            merged.push((a, z))
        }
    }
    for span in &mut merged {
        if span.1 - span.0 >= 30_000 {
            for (r, word) in rows.iter().zip(&words) {
                if word.contains("字幕")
                    && r.time.end_ms.saturating_add(45_000) >= span.0
                    && r.time.start_ms <= span.1.saturating_add(5000)
                {
                    span.0 = span.0.min(r.time.start_ms);
                    span.1 = span.1.max(r.time.end_ms);
                }
            }
        }
    }
    // Bound pathological inputs. Recheck the whole affected range instead of
    // spawning a process for each sub-second repetition.
    if merged.len() > 8 {
        return vec![(merged[0].0, merged.last().unwrap().1)];
    }
    let mut joined: Vec<(u64, u64)> = Vec::new();
    for (a, z) in merged {
        if let Some(last) = joined.last_mut()
            && a <= last.1
        {
            last.1 = last.1.max(z)
        } else {
            joined.push((a, z))
        }
    }
    joined
}

fn midpoint(c: &TranscriptSegment) -> u64 {
    c.time.start_ms + (c.time.end_ms - c.time.start_ms) / 2
}
pub(super) fn artifact(text: &str) -> bool {
    let t = normalized(text);
    (t.starts_with("字幕") || t.starts_with("中文字幕"))
        && (t.to_lowercase().contains("cin")
            || t == "中文字幕c"
            || t == "字幕c"
            || t.contains("amara"))
}
fn segment_in(c: &TranscriptSegment, a: u64, z: u64) -> bool {
    c.time.start_ms < c.time.end_ms && (a..z).contains(&midpoint(c))
}
fn core(mut raw: Vec<TranscriptSegment>, a: u64, z: u64) -> Vec<TranscriptSegment> {
    raw.retain_mut(|c| {
        if !segment_in(c, a, z) || artifact(&c.text) {
            return false;
        }
        c.time.start_ms = c.time.start_ms.max(a);
        c.time.end_ms = c.time.end_ms.min(z);
        c.time.end_ms - c.time.start_ms >= 80 && !normalized(&c.text).is_empty()
    });
    raw
}

pub(super) fn repair(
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
    let regions = ranges(segments);
    if regions.is_empty() {
        return Ok(out);
    }
    let first = window.decode.start_ms;
    let bytes_ms = 2 * RATE / 1000;
    let last = (first + bytes.len() as u64 / bytes_ms).min(window.decode.end_ms);
    let mut tries = 0;
    let mut meta = Vec::new();
    let mut added = 0;
    // A retry cannot recursively spawn more retries. The second pass is deliberately
    // shifted and shorter, so an earlier bad decoding context cannot carry forward.
    for (a, z) in regions {
        let a = a.max(first);
        let z = z.min(last);
        if a >= z {
            continue;
        }
        let count = (z - a).div_ceil(22_000);
        let old_count = segments.iter().filter(|c| segment_in(c, a, z)).count();
        let mut new = Vec::new();
        let mut unverified = 0;
        let begin = tries;
        for piece in 0..count {
            let b = a + (z - a) * piece / count;
            let e = a + (z - a) * (piece + 1) / count;
            let mut read =
                |x: u64, y: u64, lead: u64, tail: u64| -> TaskResult<Vec<TranscriptSegment>> {
                    if tries >= 96 {
                        return Ok(Vec::new());
                    }
                    let from = x.saturating_sub(lead).max(first);
                    let until = y.saturating_add(tail).min(last);
                    let data = &bytes[((from - first) * bytes_ms) as usize
                        ..((until - first) * bytes_ms) as usize];
                    let scope = AsrWindow {
                        number: window.number,
                        core: TimeSpan {
                            start_ms: x,
                            end_ms: y,
                        },
                        decode: TimeSpan {
                            start_ms: from,
                            end_ms: until,
                        },
                    };
                    tries += 1;
                    Ok(core(listen(tries, &scope, data)?, x, y))
                };
            let mut decoded = read(b, e, 3500, 3500)?;
            if decoded.is_empty() || !ranges(&decoded).is_empty() {
                let mid = if e - b > 12_000 { b + (e - b) / 2 } else { e };
                let mut again = read(b, mid, 1300, 1300)?;
                if mid < e {
                    again.extend(read(mid, e, 1300, 1300)?)
                }
                if !again.is_empty() && ranges(&again).is_empty() {
                    decoded = again
                }
            }
            // A sub-second cue may be absorbed by its next sentence in a
            // symmetric crop. Give it more trailing speech, with a strict core.
            if e - b < 3500 && (decoded.is_empty() || !ranges(&decoded).is_empty()) {
                let alternate = read(b, e, 1900, 5000)?;
                if !alternate.is_empty() && ranges(&alternate).is_empty() {
                    decoded = alternate
                }
            }
            if decoded.is_empty() || !ranges(&decoded).is_empty() {
                unverified += 1;
                // Keep ordinary speech when a second pass cannot disambiguate a real
                // repetition. Do not replace it with an empty or invented sentence.
                new.extend(
                    segments
                        .iter()
                        .filter(|c| segment_in(c, b, e) && !artifact(&c.text))
                        .cloned(),
                );
                continue;
            }
            for mut c in decoded {
                let id = format!("listen-{added}");
                c.segment_id = id.clone();
                c.raw_segment_ids = vec![id.clone()];
                if let Some(ticks) = engine_result["raw_ticks"].as_array_mut() {
                    ticks.push(json!([
                        id,
                        (c.time.start_ms - first) / 10,
                        (c.time.end_ms - first).div_ceil(10)
                    ]));
                }
                added += 1;
                new.push(c);
            }
        }
        let changed = new.len();
        segments.retain(|c| !segment_in(c, a, z));
        segments.extend(new);
        meta.push(json!({"start_ms":a,"end_ms":z,"attempts":tries-begin,"before":old_count,"after":changed,"uncertain":unverified}));
    }
    segments.sort_by_key(|c| (c.time.start_ms, c.time.end_ms));
    engine_result["repeat_review"] = json!(meta);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cue(i: usize, t: u64, z: u64, s: &str) -> TranscriptSegment {
        TranscriptSegment {
            segment_id: format!("worker-{i}"),
            time: TimeSpan {
                start_ms: t,
                end_ms: z,
            },
            text: s.into(),
            raw_segment_ids: vec![format!("worker-{i}")],
        }
    }
    fn sequence(words: &[&str], base: u64) -> Vec<TranscriptSegment> {
        words
            .iter()
            .enumerate()
            .map(|(i, text)| {
                cue(
                    i,
                    base + 1000 * i as u64,
                    base + 1000 * i as u64 + 1000,
                    text,
                )
            })
            .collect()
    }
    fn output(rows: Vec<TranscriptSegment>) -> WindowOutput {
        WindowOutput::Segments {
            segments: rows,
            engine_result: json!({"raw_ticks":[]}),
        }
    }
    fn scope(base: u64, ms: u64) -> AsrWindow {
        let span = TimeSpan {
            start_ms: base,
            end_ms: base + ms,
        };
        AsrWindow {
            number: 1,
            core: span.clone(),
            decode: span,
        }
    }
    #[test]
    fn short_interjections_distant_chants_and_speech_are_preserved() {
        let mut rows = sequence(
            &["好", "好", "好", "好", "好", "领口", "裤型", "大衣", "大衣"],
            900,
        );
        rows.extend((0..7).map(|i| {
            cue(
                10 + i,
                20000 + i as u64 * 6000,
                21000 + i as u64 * 6000,
                "买家秀",
            )
        }));
        assert!(ranges(&rows).is_empty());
        let o = output(rows);
        let v = repair(o.clone(), &scope(0, 70000), &[], |_, _, _| {
            panic!("no inference expected")
        })
        .unwrap();
        assert_eq!(o, v);
    }
    #[test]
    fn normalized_runs_alternating_phrases_and_inline_loops_trigger() {
        assert_eq!(
            ranges(&sequence(
                &["试穿一下", "试穿 一下。", "试穿一下！", "试穿一下"],
                80
            )),
            [(80, 4080)]
        );
        assert_eq!(
            ranges(&sequence(
                &["今天", "穿搭", "今天", "穿搭", "今天", "穿搭"],
                99
            )),
            [(99, 6099)]
        );
        assert_eq!(ranges(&sequence(&["好"; 12], 500)), [(500, 12500)]);
        assert_eq!(
            ranges(&sequence(&["看它这个的发的发的发的发的发的发"], 200)),
            [(200, 1200)]
        );
    }
    #[test]
    fn only_suspect_speech_is_replaced_and_the_global_clock_survives() {
        let base = 6598000;
        let mut rows = sequence(&["开头原句"], base);
        rows.extend(sequence(&["相同的一句话"; 68], base + 1000));
        rows.push(cue(80, base + 69000, base + 70000, "最后原句"));
        let mut calls = 0;
        let pcm = vec![3u8; 70000 * 32];
        let out = repair(output(rows), &scope(base, 70000), &pcm, |n, w, data| {
            assert!(w.decode.start_ms >= base && w.decode.end_ms <= base + 70000);
            assert!(w.decode.end_ms - w.decode.start_ms <= 29000);
            assert_eq!(
                (w.decode.end_ms - w.decode.start_ms) * 32,
                data.len() as u64
            );
            calls += 1;
            Ok(vec![cue(
                n,
                w.decode.start_ms,
                w.decode.end_ms,
                &format!("讲解第{n}段"),
            )])
        })
        .unwrap();
        let WindowOutput::Segments {
            segments,
            engine_result,
        } = out
        else {
            panic!()
        };
        assert_eq!(calls, 4);
        assert_eq!(segments.len(), 6);
        assert_eq!(segments[0].text, "开头原句");
        assert_eq!(segments[5].text, "最后原句");
        assert!(
            segments
                .windows(2)
                .all(|r| r[0].time.end_ms == r[1].time.start_ms)
        );
        assert_eq!(engine_result["repeat_review"][0]["uncertain"], 0);
        assert_eq!(engine_result["raw_ticks"].as_array().unwrap().len(), 4);
        assert!(ranges(&segments).is_empty());
    }
    #[test]
    fn failed_second_pass_does_not_erase_genuine_words_or_run_forever() {
        let rows = sequence(&["天冷了"; 8], 0);
        let mut n = 0;
        let o = repair(
            output(rows.clone()),
            &scope(0, 8000),
            &vec![1; 8000 * 32],
            |_, _, _| {
                n += 1;
                Ok(rows.clone())
            },
        )
        .unwrap();
        let WindowOutput::Segments {
            segments,
            engine_result,
        } = o
        else {
            panic!()
        };
        assert_eq!(n, 2);
        assert_eq!(segments, rows);
        assert_eq!(engine_result["repeat_review"][0]["uncertain"], 1);
    }
    #[test]
    fn short_inline_loop_can_recover_without_appending_the_next_sentence() {
        let s = scope(0, 12000);
        let pcm = vec![1; 12000 * 32];
        let row = cue(0, 5000, 5500, "随随随随随随随随随随");
        let out = repair(output(vec![row.clone()]), &s, &pcm, |n, w, _| {
            if n == 1 {
                return Ok(vec![row.clone()]);
            }
            if n == 2 {
                return Ok(vec![cue(0, 4700, 6800, "带入了下个句子")]);
            }
            assert_eq!((w.decode.start_ms, w.decode.end_ms), (3100, 10500));
            Ok(vec![
                cue(0, 5000, 5480, "所以说"),
                cue(1, 5480, 6600, "下一句话"),
            ])
        })
        .unwrap();
        let WindowOutput::Segments { segments, .. } = out else {
            panic!()
        };
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].text, "所以说");
        assert_eq!(segments[0].time.end_ms, 5480);
    }
    #[test]
    fn retry_with_shorter_context_handles_a_second_loop_and_cancellation() {
        let rows = sequence(&["字幕：Cin 编号"; 22], 0);
        let s = scope(0, 22000);
        let pcm = vec![2; 32 * 22000];
        let out = repair(output(rows.clone()), &s, &pcm, |n, w, _| {
            if n == 1 {
                return Ok(rows.clone());
            }
            Ok(vec![cue(n, w.core.start_ms, w.core.end_ms, "外套的肩线")])
        })
        .unwrap();
        let WindowOutput::Segments {
            segments,
            engine_result,
        } = out
        else {
            panic!()
        };
        assert_eq!(segments.len(), 2);
        assert_eq!(engine_result["repeat_review"][0]["attempts"], 3);
        let e = repair(output(rows), &s, &pcm, |_, _, _| {
            Err(crate::liveclip_host::fault(
                liveclip_service::ErrorCode::Cancelled,
                "cancelled",
                false,
            ))
        })
        .unwrap_err();
        assert_eq!(e.code, liveclip_service::ErrorCode::Cancelled);
    }
}
