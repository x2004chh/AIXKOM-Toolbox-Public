use liveclip_rules::*;
use liveclip_service::*;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
const DEFAULT: &str = include_str!("../../../migration/l6/fixtures/default-183.json");
const WORKER: &str = include_str!("../../../migration/l6/fixtures/worker-183.json");
fn version(rules: RulePack) -> RuleVersion {
    RuleHistory::new("shop").append(0, rules).unwrap().clone()
}
fn pack() -> RulePack {
    import_183(DEFAULT).unwrap().rules
}
fn input(rules: RuleVersion, rows: &[(u64, u64, &str)]) -> RulesInput {
    serde_json::from_value(json!({"media":{"media_id":"media","sha256":"a".repeat(64),"file_bytes":100,"duration_ms":10000000,"streams":[]},
"transcript_id":"subs","transcript_revision":3,"rules":rules,"segments":rows.iter().enumerate().map(|(i,(a,b,t))|json!({"segment_id":format!("s{i}"),"time":{"start_ms":a,"end_ms":b},"text":t,"raw_segment_ids":[]})).collect::<Vec<_>>()})).unwrap()
}
fn candidates(p: RulePack, rows: &[(u64, u64, &str)]) -> Vec<RuleCandidate> {
    RuleEngine.evaluate(&input(version(p), rows)).unwrap()
}
#[test]
fn original_worker_intervals_and_gate_fixtures() {
    for case in serde_json::from_str::<Vec<Value>>(WORKER).unwrap() {
        let rows = case["transcript"]["segments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| {
                (
                    1000 * s["startSec"].as_u64().unwrap(),
                    1000 * s["endSec"].as_u64().unwrap(),
                    s["text"].as_str().unwrap(),
                )
            })
            .collect::<Vec<_>>();
        let cs = candidates(pack(), &rows);
        let original = case["original"].as_array().unwrap();
        match case["name"].as_str().unwrap() {
            "short" => {
                assert!(original.is_empty());
                assert_eq!(cs.len(), 1);
                assert!(cs[0].reasons.contains(&"duration_outside_limits".into()));
            }
            "mixed" => {
                assert_eq!(original[0]["product"], "未分类");
                assert_eq!(cs.len(), 2);
                assert!(cs.iter().all(|c| !c.conflicts.is_empty()));
            }
            _ => {
                assert_eq!(cs.len(), original.len());
                for (c, o) in cs.iter().zip(original) {
                    assert_eq!(c.product_key, o["product"]);
                    assert_eq!(c.time.start_ms, o["startSec"].as_u64().unwrap() * 1000);
                    assert_eq!(c.time.end_ms, o["endSec"].as_u64().unwrap() * 1000);
                }
            }
        }
        assert!(
            cs.iter()
                .all(|c| c.reasons.contains(&"manual_review".into()))
        );
    }
}
#[test]
fn alias_ambiguity_and_declared_conflict() {
    let mut p = pack();
    for x in p.products.iter_mut().take(2) {
        x.aliases.insert("同款".into());
    }
    let ids = [p.products[0].id.clone(), p.products[1].id.clone()];
    p.conflicts.insert(ids);
    let cs = candidates(p, &[(0, 10000, "同款")]);
    assert_eq!(cs.len(), 2);
    for c in cs {
        assert!(c.conflicts.contains(&"ambiguous:同款".into()));
        assert!(
            c.conflicts
                .iter()
                .any(|s| s.starts_with("declared_overlap:"))
        );
    }
}
#[test]
fn identical_names_and_overlapping_source_times() {
    let mut p = pack();
    p.products[0].name = "同名".into();
    p.products[1].name = "同名".into();
    assert_eq!(candidates(p, &[(0, 10000, "同名")]).len(), 2);
    let cs = candidates(
        pack(),
        &[
            (0, 8000, "夹克"),
            (7000, 12000, "西裤"),
            (12000, 16000, "鞋"),
        ],
    );
    assert_eq!(cs[0].conflicts, ["overlap:西裤"]);
    assert_eq!(cs[1].conflicts, ["overlap:夹克"]);
    assert!(cs[2].conflicts.is_empty());
}
#[test]
fn keep_negative_exclude_unknown_and_merge_barrier() {
    let report = RuleEngine
        .report(&input(
            version(pack()),
            &[
                (0, 10000, "西裤"),
                (11000, 13000, "面料挺括"),
                (13000, 15000, "西裤无关闲聊"),
                (15000, 17000, "西裤抽奖"),
                (18000, 19000, "其他"),
            ],
        ))
        .unwrap();
    assert_eq!(report.candidates.len(), 2);
    assert_eq!(report.candidates[0].evidence_segment_ids, ["s0", "s1"]);
    let ev: Value = serde_json::from_str(&report.candidates[0].reasons[2]).unwrap();
    assert_eq!(ev["keep"], json!(["面料"]));
    assert!(report.candidates[1].reasons[1].contains("抽奖"));
    assert_eq!(report.skipped[0].reason, "excluded");
    assert!(report.skipped[0].matched.contains("无关闲聊"));
    assert_eq!(report.skipped[1].reason, "no_product");
}
#[test]
fn excluded_ambiguous_evidence_still_requires_review() {
    let report = RuleEngine
        .report(&input(
            version(pack()),
            &[(0, 10000, "西裤无关闲聊"), (9000, 12000, "夹克")],
        ))
        .unwrap();
    assert_eq!(report.skipped[0].reason, "excluded");
    assert_eq!(report.candidates.len(), 2);
    assert!(report.candidates.iter().all(|c| !c.conflicts.is_empty()));
}
#[test]
fn split_term_sku_and_gap_limit() {
    let mut p = pack();
    p.products.iter_mut().find(|x| x.id == "西裤").unwrap().sku = "Ab123".into();
    let cs = candidates(
        p,
        &[
            (0, 1000, "ＡＢ"),
            (1000, 3000, "１２３"),
            (6000, 7000, "西装裤"),
            (10001, 22000, "西裤"),
        ],
    );
    assert_eq!(cs.len(), 2);
    assert_eq!(cs[0].product_key, "西裤");
    assert_eq!(cs[0].evidence_segment_ids, ["s0", "s1", "s2"]);
}
#[test]
fn empty_track_and_empty_pack() {
    assert!(candidates(pack(), &[]).is_empty());
    let p = serde_json::from_value(json!({"products":[]})).unwrap();
    assert!(candidates(p, &[(0, 1, "x")]).is_empty());
}
#[test]
fn canonical_hash_replay_and_stale_revision() {
    let mut a = pack();
    let mut history = RuleHistory::new("shop");
    let first = history.append(0, a.clone()).unwrap().clone();
    a.products.reverse();
    assert_eq!(version(a.clone()).sha256, first.sha256);
    a.products.clear();
    history.append(1, a).unwrap();
    assert_eq!(
        history.restore(1, 1).unwrap_err().code,
        ErrorCode::RevisionConflict
    );
    let restored = history.restore(2, 1).unwrap().clone();
    assert_eq!(restored.version, 3);
    assert_eq!(first.sha256, restored.sha256);
    assert_ne!(restored.rule_version_id, first.rule_version_id);
    let mut i = input(first, &[(12000, 15000, "鞋"), (0, 9000, "西裤")]);
    let bytes = serde_json::to_vec(&RuleEngine.evaluate(&i).unwrap()).unwrap();
    i.rules = restored;
    i.segments.reverse();
    for _ in 0..4 {
        assert_eq!(
            bytes,
            serde_json::to_vec(&RuleEngine.evaluate(&i).unwrap()).unwrap()
        );
    }
}
#[test]
fn rejects_tampered_versions_and_invalid_timeline() {
    let mut i = input(version(pack()), &[(1, 0, "西裤")]);
    assert!(RuleEngine.evaluate(&i).is_err());
    i.segments.clear();
    i.rules.canonical_rules["merge_gap_ms"] = json!(4);
    assert!(RuleEngine.evaluate(&i).is_err());
}
#[test]
fn legacy_import_reports_and_maps() {
    let mut v: Value = serde_json::from_str(DEFAULT).unwrap();
    v["rules"]["excluded_products"] = json!(["夹克", "香水"]);
    v["rules"]["product_aliases"]["别名表商品"] = json!(["小号"]);
    let preview = import_183(&v.to_string()).unwrap();
    assert_eq!(preview.source_version, 1);
    assert!(
        !preview
            .unmapped
            .contains_key("rules.clip_constraints.target_min_clip_seconds")
    );
    let timing = preview.rules.duration_preference.unwrap();
    assert_eq!(
        (
            timing.target_min_ms,
            timing.optimal_ms,
            timing.target_max_ms
        ),
        (20000, 35000, 55000)
    );
    assert_eq!(timing.min_sentence_count, 2);
    assert!(timing.prefer_complete_product_explanation);
    assert!(preview.unmapped.contains_key("rules.ai_prompt_constraints"));
    assert!(preview.rules.products.iter().any(|x| x.id == "别名表商品"));
    assert!(preview.rules.excluded_ids.contains("夹克"));
    assert!(preview.rules.exclude.contains("香水"));
}
#[test]
fn large_pack_bound() {
    let start = Instant::now();
    let mut p = pack();
    for i in 0..20000 {
        p.products.push(Product {
            id: format!("p{i}"),
            name: format!("商品{i:06}"),
            sku: format!("sku{i:06}"),
            aliases: [format!("别名{i:06}")].into(),
        });
    }
    let rows = (0..1000)
        .map(|i| {
            (
                i * 2000,
                i * 2000 + 1000,
                if i % 10 == 0 {
                    "别名019999 面料抽奖"
                } else {
                    "别名019999 面料很好"
                },
            )
        })
        .collect::<Vec<_>>();
    let input = input(version(p), &rows);
    let port: &dyn RulesPort = &RuleEngine;
    let report = port.report(&input).unwrap();
    assert!(report.diagnostics_available);
    assert_eq!(report.diagnostics.len(), 100);
    assert!(
        report
            .diagnostics
            .iter()
            .all(|d| d.reason == SegmentDiagnosticReason::DownWeighted
                && d.matched_terms == ["抽奖"])
    );
    assert_eq!(report.candidates, port.evaluate(&input).unwrap());
    assert!(report.candidates.iter().all(|c| c.product_key == "p19999"));
    assert_eq!(
        report
            .candidates
            .iter()
            .map(|c| c.evidence_segment_ids.len())
            .sum::<usize>(),
        1000
    );
    let elapsed = start.elapsed();
    println!("L6_LARGE_MS={}", elapsed.as_millis());
    assert!(elapsed < Duration::from_secs(30));
}

#[test]
fn split_word_keeps_both_halves_when_previous_window_is_full() {
    let mut p = pack();
    p.max_duration_ms = 10000;
    let cs = candidates(
        p,
        &[(0, 9000, "西裤"), (9000, 9500, "西装"), (9500, 12000, "裤")],
    );
    assert_eq!(cs.len(), 2);
    assert_eq!(cs[0].evidence_segment_ids, ["s0"]);
    assert_eq!(cs[1].evidence_segment_ids, ["s1", "s2"]);
}
#[test]
fn legacy_semantic_fixture_keeps_unassigned_sentence_for_review() {
    let rows = [
        (0, 10000, "这里的完整场次敏感备注不应被发送。"),
        (51000, 60000, "下面分别讲西裤和西装。"),
        (60000, 90000, "这条面料比较挺括，腰部的剪裁留出了活动空间。"),
        (90000, 95000, "先来看细节。"),
    ];
    let report = RuleEngine.report(&input(version(pack()), &rows)).unwrap();
    assert_eq!(report.candidates.len(), 2);
    assert!(
        report
            .candidates
            .iter()
            .all(|c| c.evidence_segment_ids == ["s1"] && !c.conflicts.is_empty())
    );
    assert!(
        report
            .skipped
            .iter()
            .any(|s| s.segment_id == "s2" && s.matched.contains("面料"))
    );
}
#[test]
fn reload_history_validates_snapshot_and_never_overwrites() {
    let mut h = RuleHistory::new("p");
    let a = h.append(0, pack()).unwrap().clone();
    let b = h.append(1, pack()).unwrap().clone();
    assert!(RuleHistory::from_versions("p", vec![b.clone()]).is_err());
    let mut loaded = RuleHistory::from_versions("p", vec![b, a.clone()]).unwrap();
    assert_eq!(loaded.restore(2, 1).unwrap().sha256, a.sha256);
    assert_eq!(loaded.get(1), Some(&a));
}
#[test]
fn repeated_evaluations_serialize_full_report_identically() {
    let i = input(
        version(pack()),
        &[
            (10, 1000, "西裤和西装"),
            (1010, 2000, "面料"),
            (2001, 3000, "夹克无关闲聊"),
        ],
    );
    let expected = serde_json::to_vec(&RuleEngine.report(&i).unwrap()).unwrap();
    assert_eq!(
        expected,
        serde_json::to_vec(&RuleEngine.report(&i).unwrap()).unwrap()
    );
}
#[test]
fn public_report_matches_evaluation_and_binds_source_segments() {
    use SegmentDiagnosticReason::*;
    let mut p = pack();
    p.min_duration_ms = 4000;
    p.max_duration_ms = 10000;
    let mut i = input(
        version(p),
        &[
            (0, 1000, "面料抽奖"),
            (2000, 3000, "西裤无关闲聊"),
            (4000, 5000, "西裤抽奖"),
            (9000, 10000, "西裤和西装"),
            (14000, 25000, "西裤"),
            (26000, 28000, "西裤"),
            (28000, 30000, "面料"),
        ],
    );
    i.segments[0].raw_segment_ids = vec!["ancestor".into()];
    i.segments.reverse();
    let port: &dyn RulesPort = &RuleEngine;
    let r = port.report(&i).unwrap();
    assert!(r.diagnostics_available);
    assert_eq!(r.media_id, i.media.media_id);
    assert_eq!(r.transcript_revision_id, i.transcript_id);
    assert_eq!(r.rule_version_id, i.rules.rule_version_id);
    assert_eq!(r.rule_sha256, i.rules.sha256);
    assert_eq!(r.candidates, port.evaluate(&i).unwrap());
    let expected = [
        ("s0", 0, 1000, NoMatch, vec!["抽奖", "面料"]),
        ("s0", 0, 1000, DownWeighted, vec!["抽奖"]),
        ("s1", 2000, 3000, HardExclude, vec!["无关闲聊"]),
        ("s2", 4000, 5000, DownWeighted, vec!["抽奖"]),
        ("s2", 4000, 5000, TooShort, vec!["抽奖", "西裤"]),
        ("s3", 9000, 10000, TooShort, vec!["西装", "西裤"]),
        ("s4", 14000, 25000, Other, vec!["西裤"]),
    ]
    .into_iter()
    .map(|(id, start_ms, end_ms, reason, terms)| SegmentDiagnostic {
        segment_id: id.into(),
        time: TimeSpan { start_ms, end_ms },
        reason,
        matched_terms: terms.into_iter().map(String::from).collect(),
    })
    .collect::<Vec<_>>();
    assert_eq!(r.diagnostics, expected);
    assert!(r.candidates.iter().any(|c| !c.conflicts.is_empty()));
    i.segments.reverse();
    assert_eq!(
        serde_json::to_vec(&r).unwrap(),
        serde_json::to_vec(&port.report(&i).unwrap()).unwrap()
    );
}
#[test]
fn public_report_empty_track_and_invalid_input() {
    let port: &dyn RulesPort = &RuleEngine;
    let mut i = input(version(pack()), &[]);
    let r = port.report(&i).unwrap();
    assert!(r.diagnostics_available && r.diagnostics.is_empty());
    assert_eq!(r.candidates, port.evaluate(&i).unwrap());
    i.rules.sha256.clear();
    assert!(port.report(&i).is_err());
}
