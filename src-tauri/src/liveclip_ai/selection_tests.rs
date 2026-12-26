use super::*;

fn data() -> (RulesInput, RulesReport) {
    let input: RulesInput = serde_json::from_value(json!({
        "media":{"media_id":"m","sha256":"a".repeat(64),"file_bytes":20,"duration_ms":5000000,"streams":[]},
        "transcript_id":"t","transcript_revision":1,
        "rules":{"rule_version_id":"r","pack_id":"p","version":2,"sha256":"b".repeat(64),
            "canonical_rules":{"min_duration_ms":10000,"max_duration_ms":90000,"merge_gap_ms":3000}},
        "segments":[
            {"segment_id":"s1","time":{"start_ms":0,"end_ms":5000},"text":"西装","raw_segment_ids":[]},
            {"segment_id":"s2","time":{"start_ms":5000,"end_ms":12000},"text":"亚麻材质","raw_segment_ids":[]},
            {"segment_id":"s3","time":{"start_ms":12000,"end_ms":23000},"text":"隐私信息","raw_segment_ids":[]},
            {"segment_id":"s4","time":{"start_ms":23000,"end_ms":37000},"text":"面料展示","raw_segment_ids":[]}
        ]
    })).unwrap();
    let report: RulesReport = serde_json::from_value(json!({
        "media_id":"m","transcript_revision_id":"t","rule_version_id":"r","rule_sha256":"b".repeat(64),
        "candidates":[{"product_key":"西装","time":{"start_ms":0,"end_ms":12000},"evidence_segment_ids":["s1","s2"],"reasons":[],"conflicts":["原始冲突"]}],
        "diagnostics":[{"segment_id":"s3","time":{"start_ms":12000,"end_ms":23000},"reason":"hard_exclude","matched_terms":[]}],
        "diagnostics_available":true
    })).unwrap();
    (input, report)
}

#[test]
fn broken_local_supplement_keeps_eligible_rules_and_never_accepts_unknown_ids() {
    for response in [
        Err("offline".into()),
        Ok("invalid".into()),
        Ok(r#"{"clips":[{"start":1,"end":400,"reason":"不完整"}]}"#.into()),
    ] {
        let (input, report) = data();
        let result = select_resilient(&input, report, "supplement", "", true, |_, _| {
            response.clone()
        })
        .unwrap();
        assert_eq!(result.candidates.len(), 1);
        assert_eq!(result.candidates[0].evidence_segment_ids, ["s1", "s2"]);
        assert!(
            result.candidates[0]
                .reasons
                .iter()
                .any(|r| r.starts_with("本机 AI 未完成"))
        );
        let (input, report) = data();
        assert!(
            select_resilient(&input, report, "review", "", true, |_, _| response.clone()).is_err()
        );
    }
}

#[test]
fn malformed_local_reply_gets_one_repair_and_no_retry_on_connection_failure() {
    let (input, report) = data();
    let mut calls = 0;
    let result = select_resilient(
        &input,
        report.clone(),
        "supplement",
        "",
        true,
        |system, body| {
            calls += 1;
            assert!(!body.contains("隐私信息"));
            if calls == 1 {
                return Ok(r#"{"clips":[{"start":1,"end":99,"reason":"越界"}]}"#.into());
            }
            assert!(system.contains("范围为 1 到 4"));
            Ok(r#"{"clips":[{"start":4,"end":4,"reason":"讲面料"}]}"#.into())
        },
    )
    .unwrap();
    assert_eq!(calls, 2);
    assert_eq!(result.candidates[0].evidence_segment_ids, ["s4"]);
    assert_eq!(result.candidates[0].reasons, ["AI 补选 · 讲面料"]);
    for (local, offline) in [(false, false), (true, true), (true, false)] {
        let mut count = 0;
        let run = select_resilient(&input, report.clone(), "supplement", "", local, |_, _| {
            count += 1;
            if offline {
                Err("offline".into())
            } else {
                Ok("invalid".into())
            }
        });
        assert_eq!(count, if local && !offline { 2 } else { 1 });
        assert_eq!(run.is_ok(), local);
    }
}

#[test]
fn keep_original_evidence_and_shield_exclusions() {
    let (input, report) = data();
    let result=select(&input,report,"supplement","偏爱面料",|_,user|{
        assert!(!user.contains("隐私信息"));
        assert!(user.contains("偏爱面料"));
        Ok("<think>推理</think>\n\x60\x60\x60json\n{\"clips\":[{\"start\":1,\"end\":4,\"reason\":\"跨越排除句\"},{\"start\":1,\"end\":2,\"reason\":\"连贯\"},{\"start\":4,\"end\":4,\"reason\":\"面料\"}]}\n\x60\x60\x60".into())
    }).unwrap();
    assert_eq!(result.candidates.len(), 2);
    assert_eq!(result.candidates[0].conflicts, ["原始冲突"]);
    assert_eq!(result.candidates[0].reasons, ["AI 复核 · 连贯"]);
    assert_eq!(result.candidates[1].evidence_segment_ids, ["s4"]);
    assert_eq!(result.candidates[1].time.start_ms, 23000);
    assert_eq!(result.candidates[1].reasons, ["AI 补选 · 面料"]);
}

#[test]
fn review_cannot_add_highlights_or_accept_unknown_fields() {
    let (input, report) = data();
    let answer = json!({"clips":[{"start":4,"end":4,"reason":"亮点"}]}).to_string();
    let reviewed = select(&input, report.clone(), "review", "", |_, user| {
        assert!(!user.contains("面料展示"));
        Ok(answer.clone())
    })
    .unwrap();
    assert!(reviewed.candidates.is_empty());
    let highlights = select(&input, report.clone(), "highlight", "", |_, _| {
        Ok(answer.clone())
    })
    .unwrap();
    assert_eq!(highlights.candidates[0].product_key, "高光片段");
    assert!(
        select(&input, report, "highlight", "", |_, _| Ok(
            json!({"clips":[{"start":1,"end":50,"reason":"虚构"}]}).to_string()
        ))
        .is_err()
    );
    assert!(decode(r#"{"clips":[{"start":1,"end":2,"reason":"补选","path":"x"}]}"#).is_err());
}

#[test]
fn late_windows_use_global_numbers_and_suppress_duplicates() {
    let (mut input, report) = data();
    input.segments = (0..200)
        .map(|i| TranscriptSegment {
            segment_id: format!("n{i}"),
            time: TimeSpan {
                start_ms: i * 12000,
                end_ms: (i + 1) * 12000,
            },
            raw_segment_ids: vec![],
            text: if i == 0 {
                "19999999999".into()
            } else {
                "上身展示".into()
            },
        })
        .collect();
    let mut count = 0;
    let result = select(&input, report, "highlight", "", |_, user| {
        count += 1;
        assert!(!user.contains("19999999999"));
        Ok(json!({"clips":[{"start":150,"end":150,"reason":"上身展示"}]}).to_string())
    })
    .unwrap();
    assert_eq!(count, 2);
    assert_eq!(result.candidates.len(), 1);
    assert_eq!(result.candidates[0].evidence_segment_ids, ["n149"]);
}

fn timed() -> (RulesInput, RulesReport) {
    let (mut input, mut report) = data();
    let rules = &mut input.rules.canonical_rules;
    rules["duration_preference"] = json!({"target_min_ms":20000,"target_max_ms":55000,"optimal_ms":35000,
        "min_sentence_count":2,"prefer_complete_product_explanation":true});
    rules["products"] = json!([{"id":"a","name":"西装"},{"id":"b","name":"西裤"}]);
    rules["keep"] = json!(["面料", "版型", "上身", "手感", "隐私信息"]);
    rules["downrank"] = json!(["下单"]);
    report.diagnostics.clear();
    report.candidates.clear();
    input.segments = [
        "西装",
        "亚麻面料",
        "这个版型",
        "它的手感",
        "面料",
        "上身",
        "版型。",
        "下一款西裤",
    ]
    .iter()
    .enumerate()
    .map(|(i, t)| TranscriptSegment {
        segment_id: format!("r{i}"),
        text: t.to_string(),
        raw_segment_ids: vec![],
        time: TimeSpan {
            start_ms: i as u64 * 5000,
            end_ms: i as u64 * 5000 + 5000,
        },
    })
    .collect();
    (input, report)
}

#[test]
fn chooses_full_explanation_and_publishes_actual_model_counts() {
    let (input, report) = timed();
    let answer = json!({"clips":[{"start":1,"end":2,"reason":"开头"},{"start":1,"end":5,"reason":"中段"},{"start":1,"end":7,"reason":"完整讲解"}]});
    let result = select(&input, report, "supplement", "", |system, user| {
        assert!(system.contains("20～55 秒") && system.contains("理想 35 秒"));
        let b: Value = serde_json::from_str(user).unwrap();
        assert_eq!(b["字幕"][0], json!([1, 0, 5000, "西装", 4, 7]));
        assert!(user.contains("亮点词") && !user.contains("隐私信息"));
        Ok(answer.to_string())
    })
    .unwrap();
    assert_eq!(result.candidates.len(), 1);
    assert_eq!(result.candidates[0].time.end_ms, 35000);
    let s = result.screening.unwrap();
    assert_eq!((s.ai_ok, s.ai_failed), (1, 0));
}

#[test]
fn supplement_respects_product_switch_gap_sales_and_privacy_boundaries() {
    let answer = json!({"clips":[{"start":1,"end":2,"reason":"西装面料"}]});
    for (cue, len) in [
        ("这个版型", 7),
        ("下一款西装", 2),
        ("西裤", 2),
        ("下单", 2),
        ("货号A192", 2),
        ("19999999999", 2),
        ("无关话题", 2),
        ("", 2),
        ("版型停顿", 2),
    ] {
        let (mut input, report) = timed();
        input.segments[2].text = cue.to_owned();
        if cue == "版型停顿" {
            input.segments[2].time.start_ms += 3001;
        }
        let result = select(&input, report, "supplement", "", |_, user| {
            assert!(!user.contains("19999999999"));
            Ok(answer.to_string())
        })
        .unwrap();
        let clip = &result.candidates[0];
        assert_eq!(clip.evidence_segment_ids.len(), len, "{cue}");
        assert_eq!(clip.time.end_ms, 5000 * len as u64);
    }
}

#[test]
fn unrelated_short_picks_never_merge_and_empty_fallback_is_reported() {
    let (mut input, report) = timed();
    for (product, n) in [("西装", 1), ("西裤", 2)] {
        input.segments[2].text = product.into();
        let answer = json!({"clips":[{"start":1,"end":2,"reason":"西装"},{"start":3,"end":5,"reason":product}]});
        let result = select(&input, report.clone(), "supplement", "", |_, _| {
            Ok(answer.to_string())
        })
        .unwrap();
        assert_eq!(result.candidates.len(), n);
    }
    let r = select_resilient(&input, report, "supplement", "", true, |_, _| {
        Err("offline".into())
    })
    .unwrap();
    assert!(r.candidates.is_empty());
    let s = r.screening.unwrap();
    assert_eq!((s.ai_ok, s.ai_failed), (0, 1));
}

#[test]
fn short_supplements_need_a_clean_boundary_or_real_product_detail() {
    let (mut input, report) = timed();
    input.segments[0].text = "刚才说的".into();
    input.segments[1].text = "我们这个".into();
    input.segments[2].text = "你们".into();
    let answer = json!({"clips":[{"start":1,"end":2,"reason":"这里讲西装"}]});
    for (last, count) in [("我们这个", 0), ("上身非常挺括。", 1)] {
        input.segments[1].text = last.into();
        let result = select(&input, report.clone(), "supplement", "", |_, _| {
            Ok(answer.to_string())
        })
        .unwrap();
        assert_eq!(result.candidates.len(), count);
    }
}

#[test]
fn temporary_outage_does_not_disable_the_rest_of_a_long_recording() {
    let (mut input, report) = timed();
    input.segments = (0..800)
        .map(|i| TranscriptSegment {
            segment_id: format!("s{i}"),
            raw_segment_ids: vec![],
            text: "西装面料".into(),
            time: TimeSpan {
                start_ms: i * 1000,
                end_ms: i * 1000 + 1000,
            },
        })
        .collect();
    let mut calls = 0;
    let r = select_resilient(&input, report, "supplement", "", true, |_, _| {
        calls += 1;
        if calls < 3 {
            Err("offline".into())
        } else {
            Ok(json!({"clips":[]}).to_string())
        }
    })
    .unwrap();
    let s = r.screening.unwrap();
    assert_eq!((s.ai_ok, s.ai_failed, calls), (1, 5, 3));
}

#[test]
fn crossing_and_private(){
    for start in [110,126,129] {
        let (mut input,mut report)=data();
        input.segments=(0..240).map(|i|{
            let mut s=input.segments[0].clone();
            s.segment_id=format!("cue{i}");s.time=TimeSpan{start_ms:i*1000,end_ms:i*1000+1000};s
        }).collect();
        let c=&mut report.candidates[0];
        c.evidence_segment_ids=(start..start+40).map(|i|format!("cue{i}")).collect();
        c.time=TimeSpan{start_ms:start*1000,end_ms:(start+40)*1000};
        let result=select_resilient(&input,report,"supplement","",true,|_,_|Err("offline".into())).unwrap();
        assert_eq!(result.candidates.len(),1);
    }
    let (mut input,report)=data();
    for (s,t) in input.segments.iter_mut().zip(["180 00","000000","hello@","example.org"]){s.text=t.into();}
    let blocked=exclusions(&input.segments.iter().collect::<Vec<_>>(),&report);
    assert_eq!(blocked[0].end_ms,37000);
}

#[test]
fn speech_prompt_and_supplement_keep_a_single_complete_26s_cue(){
    let (mut input,report)=timed();
    input.rules.canonical_rules["duration_preference"]=json!(liveclip_rules::DurationPreference::speech());
    input.segments.truncate(1);
    input.segments[0].text="西装上身很好看。".into();
    input.segments[0].time.end_ms=26_000;
    let result=select(&input,report,"supplement","",|system,_|{
        assert!(system.contains("25000 至 65000") && system.contains("优先选30～60秒"));
        Ok(json!({"clips":[{"start":1,"end":1,"reason":"西装版型"}]}).to_string())
    }).unwrap();
    assert_eq!(result.candidates[0].time.end_ms,26000);
}
