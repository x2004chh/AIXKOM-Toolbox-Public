use super::FrozenRuleRequest;
use crate::liveclip_ai::{self, selection};
use crate::liveclip_host::fault;
use liveclip_rules::RuleEngine;
use liveclip_service::{
    ErrorCode, LiveclipService, RuleCandidate, RulesInput, RulesPort, RulesReport,
    SegmentDiagnostic, SegmentDiagnosticReason, ShutdownHook, TaskFence, TaskResult, TaskService,
    WorkerQueue,
};
use regex::Regex;
use std::{path::Path, sync::LazyLock, time::Duration};

pub(super) struct Adapter<'a> {
    pub service: &'a LiveclipService,
    pub owner: &'a TaskFence,
    pub request: &'a FrozenRuleRequest,
    pub root: &'a Path,
}

impl Adapter<'_> {
    fn check(&self) -> TaskResult<()> {
        if !self.service.drain_progress()?.accepting_tasks {
            return Err(fault(ErrorCode::ShuttingDown, "liveclip_ai_draining", true));
        }
        if self.service.task(&self.owner.task_id)?.cancel_requested {
            return Err(fault(ErrorCode::Cancelled, "liveclip_ai_cancelled", false));
        }
        // The bounded HTTP request has a 180s timeout. Renew before every batch.
        self.service
            .heartbeat(self.owner, Duration::from_secs(240))?;
        Ok(())
    }
}

// Apply the imported fashion pack's rejection patterns before constructing
// prompts. Match numeric runs conservatively, also covering spaced phone numbers.
pub(super) fn check_remote(batch:&str)->Result<(),String>{
    let v:serde_json::Value=serde_json::from_str(batch).map_err(|_|"不能核对发送内容，请改用本机模型")?;
    fn fields(v:&serde_json::Value,joined:&mut String){
        match v{
            serde_json::Value::String(s)=>joined.push_str(s),
            serde_json::Value::Array(a)=>for v in a{fields(v,joined)},
            serde_json::Value::Object(o)=>for v in o.values(){fields(v,joined)},
            _=>{}
        }
    }
    let mut joined=String::new();fields(&v,&mut joined);
    if selection::private(&joined){return Err("仍有疑似联系方式，请检查提示词或使用本机模式".into());}
    Ok(())
}
pub(super) fn shield(input: &RulesInput, report: &mut RulesReport) {
    static SENSITIVE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:\p{Nd}[\s-]*){11}|(?:上|置顶).{0,4}链接|公屏.{0,4}(?:推荐|看|回复)|点关注")
            .unwrap()
    });
    for segment in &input.segments {
        if SENSITIVE.is_match(&segment.text) {
            report.diagnostics.push(SegmentDiagnostic {
                segment_id: segment.segment_id.clone(),
                time: segment.time.clone(),
                reason: SegmentDiagnosticReason::HardExclude,
                matched_terms: vec!["隐私或引流话术".into()],
            });
        }
    }
}

impl RulesPort for Adapter<'_> {
    fn evaluate(&self, input: &RulesInput) -> TaskResult<Vec<RuleCandidate>> {
        Ok(self.report(input)?.candidates)
    }

    fn report(&self, input: &RulesInput) -> TaskResult<RulesReport> {
        let config_error = || fault(ErrorCode::InvalidInput, "liveclip_ai_config", false);
        self.check()?;
        let client = liveclip_ai::session(self.root).map_err(|_| config_error())?;
        let req = self.request;
        if req.ai_config_id != client.id() {
            return Err(config_error());
        }
        if !client.is_local() && !req.ai_remote_confirmed {
            return Err(fault(ErrorCode::InvalidInput, "liveclip_ai_denied", false));
        }
        let mut baseline = RulesPort::report(&RuleEngine, input)?;
        shield(input, &mut baseline);
        let mut failure = None;
        let local_fallback = req.local_rule_fallback
            && client.is_local()
            && !req.ai_remote_confirmed
            && req.ai_mode == "supplement";
        let selected = selection::select_resilient(
            input,
            baseline,
            &req.ai_mode,
            &req.ai_instructions,
            local_fallback,
            |system, batch| {
                if let Err(error) = self.check() {
                    failure = Some(error);
                    return Err("任务已停止".into());
                }
                let _slot = if client.is_local() {
                    match crate::inference_queue::acquire(|| self.check()) {
                        Ok(slot) => Some(slot),
                        Err(error) => {
                            failure = Some(error);
                            return Err("任务已停止".into());
                        }
                    }
                } else { None };
                if !client.is_local(){check_remote(batch)?;}
                client.chat(system, batch).inspect_err(|_| {
                    failure = Some(fault(
                        ErrorCode::CapabilityUnavailable,
                        "liveclip_ai_connection",
                        false,
                    ));
                })
            },
        );
        self.check()?;
        if let Some(e) = &failure
            && e.code != ErrorCode::CapabilityUnavailable
        {
            return Err(e.clone());
        }
        selected.map_err(|_| {
            failure.unwrap_or_else(|| {
                fault(
                    ErrorCode::VerificationFailed,
                    "liveclip_ai_invalid_result",
                    false,
                )
            })
        })
    }
}

// Explicit stdin-only fixture. No task, workspace store or export is created.
#[cfg(test)]
#[test]
#[ignore = "requires a private JSON fixture on stdin"]
fn verify_local_screening() {
    use liveclip_service::TimeSpan;
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, BTreeSet};

    #[derive(serde::Deserialize)]
    struct Fixture {
        input: RulesInput,
        mode: String,
        report: Option<RulesReport>,
        #[serde(default)]
        instructions: String,
    }
    let Fixture {
        input,
        mode,
        report,
        instructions,
    } = serde_json::from_reader(std::io::stdin().lock())
        .unwrap_or_else(|_| panic!("invalid screening fixture"));
    let mut baseline =
        RulesPort::report(&RuleEngine, &input).unwrap_or_else(|_| panic!("invalid rule input"));
    shield(&input, &mut baseline);
    let mut rows: Vec<_> = input.segments.iter().collect();
    rows.sort_by_key(|s| (s.time.start_ms, s.time.end_ms, &s.segment_id));
    let numbers: BTreeMap<_, _> = rows
        .iter()
        .enumerate()
        .map(|(i, s)| (s.segment_id.as_str(), i + 1))
        .collect();
    let blocked: BTreeMap<_, _> = baseline
        .diagnostics
        .iter()
        .filter(|d| d.reason == SegmentDiagnosticReason::HardExclude)
        .map(|d| (d.segment_id.clone(), d.time.clone()))
        .collect();
    let safe = |t: &TimeSpan| {
        !blocked
            .values()
            .any(|b| b.start_ms < t.end_ms && t.start_ms < b.end_ms)
    };
    let rules = &input.rules.canonical_rules;
    let min = rules["min_duration_ms"].as_u64().unwrap_or(0);
    let max = rules["max_duration_ms"].as_u64().unwrap_or(90_000);
    let gap = rules["merge_gap_ms"].as_u64().unwrap_or(3000);
    // Resolve on the actual sorted transcript. Reject partial, reordered or
    // duplicated evidence, including a span that extends past its last cue.
    let indices = |c: &RuleCandidate| -> Option<(usize, usize)> {
        let ids = &c.evidence_segment_ids;
        let a = *numbers.get(ids.first()?.as_str())?;
        let b = *numbers.get(ids.last()?.as_str())?;
        let source = rows.get(a - 1..b)?;
        if source.len() != ids.len() || source.first()?.time.start_ms != c.time.start_ms {
            return None;
        }
        let mut end = c.time.start_ms;
        for (row, id) in source.iter().zip(ids) {
            if row.segment_id != *id
                || row.text.trim().is_empty()
                || row.time.start_ms.saturating_sub(end) > gap
            {
                return None;
            }
            end = end.max(row.time.end_ms);
        }
        (end == c.time.end_ms && (min..=max).contains(&(end - c.time.start_ms)) && safe(&c.time))
            .then_some((a, b))
    };
    let rule_hits = baseline
        .candidates
        .iter()
        .filter_map(indices)
        .collect::<BTreeSet<_>>()
        .len();
    let mut pending = BTreeMap::new();
    let mut original = 0;
    let client = match mode.as_str() {
        "replay" => {
            let old = report.expect("missing replay report");
            assert!(
                old.media_id == baseline.media_id
                    && old.transcript_revision_id == baseline.transcript_revision_id
                    && old.rule_version_id == baseline.rule_version_id
                    && old.rule_sha256 == baseline.rule_sha256,
                "replay identity mismatch"
            );
            original = old.candidates.len();
            for c in &old.candidates {
                if let Some(bounds) = indices(c) {
                    let reason = c
                        .reasons
                        .iter()
                        .find_map(|r| {
                            r.strip_prefix("AI 补选 · ")
                                .or_else(|| r.strip_prefix("AI 复核 · "))
                        })
                        .filter(|r| {
                            !r.trim().is_empty()
                                && r.chars().count() <= 120
                                && !r.chars().any(char::is_control)
                        })
                        .unwrap_or("原选段回放");
                    pending.insert(bounds, reason.to_owned());
                }
            }
            None
        }
        "ai" => {
            let root = std::env::var_os("AIX_TEST_LIVECLIP_ROOT").expect("missing test root");
            assert!(Path::new(&root).is_absolute());
            let session = liveclip_ai::session(Path::new(&root))
                .unwrap_or_else(|_| panic!("no local test session"));
            assert!(session.is_local(), "remote session forbidden");
            Some(session)
        }
        _ => panic!("unknown screening mode"),
    };
    let (mut calls, mut raw_ok, mut batches, mut replayed) = (0usize, 0usize, 0usize, 0usize);
    let result = selection::select_resilient(
        &input,
        baseline,
        "supplement",
        &instructions,
        true,
        |system, body| {
            batches += 1;
            let batch: Value =
                serde_json::from_str(body).unwrap_or_else(|_| panic!("invalid screening batch"));
            let visible: BTreeSet<_> = batch["字幕"]
                .as_array()
                .expect("missing cues")
                .iter()
                .map(|cue| {
                    let n = cue[0].as_u64().expect("invalid cue number") as usize;
                    assert!(n > 0 && n <= rows.len() && safe(&rows[n - 1].time));
                    n
                })
                .collect();
            if let Some(session) = &client {
                calls += 1;
                let response = session.chat(system, body);
                raw_ok += usize::from(response.is_ok());
                return response;
            }
            // The same cue may appear in two overlapping model windows.
            let mut clips = Vec::new();
            pending.retain(|&(a, b), reason| {
                if clips.len() < 24 && (a..=b).all(|n| visible.contains(&n)) {
                    clips.push(json!({"start":a, "end":b, "reason":reason}));
                    false
                } else {
                    true
                }
            });
            replayed += clips.len();
            Ok(json!({"clips":clips}).to_string())
        },
    )
    .unwrap_or_else(|_| panic!("screening failed"));
    let stats = result
        .screening
        .as_ref()
        .expect("missing screening counters");
    let mut spans = Vec::new();
    let mut ai_added = 0usize;
    for c in &result.candidates {
        assert!(indices(c).is_some(), "invalid or excluded clip evidence");
        spans.push([c.time.start_ms, c.time.end_ms]);
        ai_added += usize::from(c.reasons.iter().any(|r| r.starts_with("AI 补选")));
    }
    spans.sort_unstable();
    assert!(
        spans.windows(2).all(|w| w[0][1] <= w[1][0]),
        "overlapping clips"
    );
    println!(
        "SUMMARY={}",
        json!({
            "rule_hits":rule_hits, "excluded":blocked.len(), "calls":calls,
            "raw_ok":raw_ok, "batches":batches, "ai_ok":stats.ai_ok,
            "ai_failed":stats.ai_failed, "ai_added":ai_added, "spans":spans,
            "replayed":replayed, "unreplayed":original - replayed,
        })
    );
}
