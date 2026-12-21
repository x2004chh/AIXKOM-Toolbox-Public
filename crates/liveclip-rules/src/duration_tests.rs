use super::*;
use crate::RuleHistory;
use serde_json::json;

fn evaluate(text: &[&str], enabled: bool, pause: Option<usize>) -> Vec<RuleCandidate> {
    let mut pack: RulePack = serde_json::from_value(json!({
        "products":[{"id":"西裤","name":"西裤","aliases":["西装裤"]},{"id":"夹克","name":"夹克"}],
        "keep":["面料"], "exclude":["抽奖"], "min_duration_ms":10000
    }))
    .unwrap();
    pack.duration_preference = enabled.then(DurationPreference::original);
    let mut history = RuleHistory::new("test");
    let rules = history.append(0, pack).unwrap();
    let segments = text
        .iter()
        .enumerate()
        .map(|(i, text)| {
            let start = i * 5000
                + if pause.is_some_and(|at| i >= at) {
                    3001
                } else {
                    0
                };
            json!({"segment_id": i.to_string(), "time":{"start_ms":start,"end_ms":start+5000},
            "text":text, "raw_segment_ids":[]})
        })
        .collect::<Vec<_>>();
    let input = serde_json::from_value(json!({
        "media":{"media_id":"media","sha256":"a".repeat(64),"file_bytes":10,"duration_ms":200000,"streams":[]},
        "transcript_id":"track","transcript_revision":1,"rules":rules,"segments":segments
    })).unwrap();
    RuleEngine.evaluate(&input).unwrap()
}

#[test]
fn avoids_a_short_tail_and_preserves_every_cue_once() {
    let rows = ["西裤。"; 19];
    let clips = evaluate(&rows, true, None);
    assert_eq!(
        clips
            .iter()
            .map(|c| c.time.end_ms - c.time.start_ms)
            .collect::<Vec<_>>(),
        [35000, 35000, 25000]
    );
    assert_eq!(
        clips
            .iter()
            .flat_map(|c| c.evidence_segment_ids.iter())
            .cloned()
            .collect::<Vec<_>>(),
        (0..19).map(|i| i.to_string()).collect::<Vec<_>>()
    );
    let old = evaluate(&rows, false, None);
    assert_eq!(old.len(), 2);
    assert_eq!(old[0].time.end_ms, 90000);
    assert!(
        old[1]
            .reasons
            .contains(&"duration_outside_limits".to_owned())
    );
}

#[test]
fn preserves_sentence_and_split_product_boundaries() {
    let mut rows = ["西裤"; 14];
    rows[6] = "西装";
    rows[7] = "裤";
    rows[8] = "面料很挺。";
    let clips = evaluate(&rows, true, None);
    assert_eq!(clips.len(), 2);
    assert_eq!(clips[0].time.end_ms, 45000);
    assert_eq!(clips[1].time.start_ms, 45000);
    rows[8] = "面料很挺";
    assert_ne!(evaluate(&rows, true, None)[0].time.end_ms, 35000);
}

#[test]
fn only_related_cues_may_extend_a_short_explanation() {
    let rows = [
        "西裤",
        "这款显瘦",
        "面料轻薄",
        "这件能搭白衬衣",
        "夹克",
        "夹克",
        "抽奖",
        "夹克",
        "夹克",
        "夹克",
        "夹克",
    ];
    let clips = evaluate(&rows, true, Some(9));
    assert_eq!(clips.len(), 4);
    assert_eq!(clips[0].evidence_segment_ids, ["0", "1", "2", "3"]);
    assert_eq!(clips[1].evidence_segment_ids, ["4", "5"]);
    assert_eq!(clips[2].evidence_segment_ids, ["7", "8"]);
    assert_eq!(clips[3].evidence_segment_ids, ["9", "10"]);
    assert!(
        clips
            .iter()
            .all(|c| !c.reasons.contains(&"duration_outside_limits".to_owned()))
    );
    assert_eq!(
        evaluate(&rows, false, Some(9))[0].evidence_segment_ids,
        ["0"]
    );
}
