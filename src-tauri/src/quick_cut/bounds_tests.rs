use super::*;
use serde_json::json;
fn fixture(words: &[&str], count: usize) -> (RulesReport, Value, Value) {
    let rows: Vec<_> = words
        .iter()
        .enumerate()
        .map(|(i, s)| {
            json!({
                "segment_id":i.to_string(),"text":s,"raw_segment_ids":[],
                "time":{"start_ms":i*10000,"end_ms":(i+1)*10000}
            })
        })
        .collect();
    let report=serde_json::from_value(json!({"media_id":"m","transcript_revision_id":"t","rule_version_id":"r","rule_sha256":"h",
       "diagnostics":[],"diagnostics_available":true,
       "candidates":[{"product_key":"毛衣","conflicts":[],"reasons":["AI 补选 · 面料"],"time":{"start_ms":0,"end_ms":count*10000},
            "evidence_segment_ids":(0..count).map(|i|i.to_string()).collect::<Vec<_>>()}]
    })).unwrap();
    (
        report,
        json!(rows),
        json!({"products":[{"name":"毛衣","id":"毛衣"},{"name":"夹克","id":"夹克"}],"keep":["面料","毛衣","保暖"],"exclude":["不宜"],"downrank":["下单"]}),
    )
}

#[test]
fn complete_thought_outranks_ideal_and_limits_are_inclusive() {
    let (mut r, s, p) = fixture(
        &[
            "这件毛衣",
            "肩部设计",
            "上身效果",
            "如果你穿在里面",
            "那就更保暖了。",
        ],
        4,
    );
    fit(&mut r, &s, &p, &[]).unwrap();
    assert_eq!(r.candidates[0].time.end_ms, 50000);
    assert_eq!(r.candidates[0].evidence_segment_ids.len(), 5);
    for (ms, ok) in [
        (24999, false),
        (25000, true),
        (26000, true),
        (30000, true),
        (60000, true),
        (65000, true),
        (65001, false),
    ] {
        assert_eq!(length_ok(ms), ok);
    }
}
#[test]
fn no_padding_with_other_items_sales_privacy_or_missing_speech() {
    for tail in [
        "换一款毛衣。",
        "这件夹克面料很舒服。",
        "毛衣下单。",
        "面料不宜。",
        "面料 12345678901。",
        "闲聊。",
    ] {
        let (mut r, s, p) = fixture(&["这件毛衣", "如果你喜欢", tail], 2);
        fit(&mut r, &s, &p, &[]).unwrap();
        assert!(r.candidates.is_empty(), "{tail}");
    }
    let (mut r, s, p) = fixture(&["这件毛衣", "如果你喜欢", "那就更保暖了。"], 2);
    fit(&mut r, &s, &p, &[(25100, 25500)]).unwrap();
    assert!(r.candidates.is_empty());
}
#[test]
fn continuous_long_explanation_can_split_but_never_at_a_forced_second() {
    let (mut r, s, p) = fixture(&["这件毛衣很舒服。"; 8], 8);
    fit(&mut r, &s, &p, &[]).unwrap();
    assert_eq!(
        r.candidates
            .iter()
            .map(|c| (c.time.start_ms, c.time.end_ms))
            .collect::<Vec<_>>(),
        [(0, 40000), (40000, 80000)]
    );
    let (mut r, s, p) = fixture(&["如果你喜欢"; 8], 8);
    fit(&mut r, &s, &p, &[]).unwrap();
    assert!(r.candidates.is_empty());
}

#[test]
#[ignore = "replay local subtitle and rule snapshots from stdin, report durations only"]
fn replay_speech() {
    use std::io::BufRead;
    for line in std::io::stdin().lock().lines() {
        let mut v: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let mut report: RulesReport = serde_json::from_value(v["report"].take()).unwrap();
        let gaps: Vec<(u64, u64)> = serde_json::from_value(v["gaps"].take()).unwrap();
        let rows = timeline(&v["segments"]).unwrap();
        let mut edge = 0;
        fit(&mut report, &v["segments"], &v["rules"], &gaps).unwrap();
        let mut durations = vec![];
        for c in report.candidates {
            let t = &c.time;
            assert!(allowed(t) && t.start_ms >= edge);
            assert!(!gaps.iter().any(|&(a, b)| t.start_ms < b && t.end_ms > a));
            assert!(!report.diagnostics.iter().any(|d| d.reason
                == liveclip_service::SegmentDiagnosticReason::HardExclude
                && t.start_ms < d.time.end_ms
                && t.end_ms > d.time.start_ms));
            let i = rows.partition_point(|r| r.time.start_ms < t.start_ms);
            assert_eq!(rows[i].time.start_ms, t.start_ms);
            assert_eq!(
                rows[i + c.evidence_segment_ids.len() - 1].time.end_ms,
                t.end_ms
            );
            edge = t.end_ms;
            durations.push(t.end_ms - t.start_ms);
        }
        println!("DURATIONS={}", json!(durations));
    }
}

#[test]
fn only_adjacent_same_product_evidence_can_join() {
    let (mut r, s, p) = fixture(&["这件毛衣很舒服。"; 4], 2);
    let mut second = r.candidates[0].clone();
    second.time = TimeSpan {
        start_ms: 20000,
        end_ms: 40000,
    };
    second.evidence_segment_ids = vec!["2".into(), "3".into()];
    r.candidates.push(second);
    let mut other = r.clone();
    other.candidates[1].product_key = "夹克".into();
    fit(&mut r, &s, &p, &[]).unwrap();
    assert_eq!(r.candidates.len(), 1);
    assert_eq!(r.candidates[0].time.end_ms, 40000);
    fit(&mut other, &s, &p, &[]).unwrap();
    assert!(other.candidates.is_empty());
}
#[test]
fn repair_never_breaks_a_sentence_or_undercuts_the_minimum() {
    let (_, mut s, _) = fixture(&["这件毛衣。", "这件毛衣很舒服。", "这款也保暖。"], 3);
    s[0]["time"]["end_ms"] = json!(1500);
    s[1]["time"]["start_ms"] = json!(1500);
    s[2]["time"]["end_ms"] = json!(32000);
    let span = TimeSpan {
        start_ms: 0,
        end_ms: 32000,
    };
    assert_eq!(recovered_start(&s, &span, 950, 30000), Some(1500));
    assert_eq!(recovered_start(&s, &span, 950, 31000), None);
    s[1]["text"] = json!("那就选这个。");
    assert_eq!(recovered_start(&s, &span, 950, 30000), None);
}

#[test]
fn grace_preserves_complete_pitches_and_respects_editorial_stops() {
    for (ms, words, ok) in [
        (24_999, "这件毛衣上身很保暖。", false),
        (25_000, "这件毛衣上身很保暖。", true),
        (26_000, "这件毛衣上身很保暖。", true),
        (26_000, "这件毛衣如果", false),
        (26_000, "这件毛衣快下单。", false),
        (26_000, "这件毛衣不宜。", false),
        (63_000, "这件毛衣上身很保暖。", true),
        (65_000, "这件毛衣上身很保暖。", true),
        (65_001, "这件毛衣上身很保暖。", false),
    ] {
        let (mut r, mut s, p) = fixture(&[words], 1);
        s[0]["time"]["end_ms"] = json!(ms);
        r.candidates[0].time.end_ms = ms;
        fit(&mut r, &s, &p, &[]).unwrap();
        assert_eq!(r.candidates.len(), usize::from(ok), "{words} {ms}");
    }
}
#[test]
fn grace_does_not_displace_a_natural_preferred_cut() {
    let (mut r, mut s, p) = fixture(&["这件毛衣保暖。", "上身也显瘦。"], 2);
    s[0]["time"]["end_ms"] = json!(26000);
    s[1]["time"] = json!({"start_ms":26000,"end_ms":34000});
    r.candidates[0].time.end_ms = 34000;
    fit(&mut r, &s, &p, &[]).unwrap();
    assert_eq!(r.candidates[0].time.end_ms, 34000);
}
