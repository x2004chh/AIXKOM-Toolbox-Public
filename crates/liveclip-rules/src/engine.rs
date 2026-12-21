use super::{DurationPreference, RulePack, SAFE, duration_preference, folded, invalid};
use aho_corasick::AhoCorasick;
use liveclip_service::{
    RuleCandidate, RulesInput, RulesPort, RulesReport, SegmentDiagnostic, SegmentDiagnosticReason,
    TaskResult, TranscriptSegment,
};
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Serialize)]
pub struct Evaluation {
    pub media_id: String,
    pub media_sha256: String,
    pub transcript_id: String,
    pub transcript_revision: u64,
    pub rule_version_id: String,
    pub rule_sha256: String,
    pub candidates: Vec<RuleCandidate>,
    pub skipped: Vec<Skipped>,
}
#[derive(Debug, Serialize)]
pub struct Skipped {
    pub segment_id: String,
    pub time: liveclip_service::TimeSpan,
    pub reason: String,
    pub matched: BTreeSet<String>,
}
#[derive(Default)]
struct Term {
    owners: BTreeSet<String>,
    excluded_product: bool,
    keep: bool,
    exclude: bool,
    downrank: bool,
}
struct Index {
    terms: Vec<(String, Term)>,
    matcher: AhoCorasick,
}
impl Index {
    fn build(pack: &RulePack) -> TaskResult<Self> {
        let mut terms = BTreeMap::<String, Term>::new();
        for p in &pack.products {
            for name in p
                .aliases
                .iter()
                .chain([&p.name, &p.sku])
                .filter(|s| !s.is_empty())
            {
                let term = terms.entry(folded(name)).or_default();
                term.owners.insert(p.id.clone());
                term.excluded_product |= pack.excluded_ids.contains(&p.id);
            }
        }
        for k in &pack.keep {
            terms.entry(k.clone()).or_default().keep = true;
        }
        for k in &pack.exclude {
            terms.entry(k.clone()).or_default().exclude = true;
        }
        for k in &pack.downrank {
            terms.entry(k.clone()).or_default().downrank = true;
        }
        let matcher = AhoCorasick::new(terms.keys()).map_err(invalid)?;
        Ok(Self {
            terms: terms.into_iter().collect(),
            matcher,
        })
    }

    // Literal terms can straddle touching ASR segments. Byte offsets only index normalized text.
    fn scan(&self, segs: &[&TranscriptSegment], facts: &mut [Facts], limit: u64) {
        let mut text = String::new();
        let mut ends = Vec::new();
        for s in segs {
            text.push_str(&folded(&s.text));
            ends.push(text.len());
        }
        let mut products = Vec::new();
        for m in self.matcher.find_overlapping_iter(&text) {
            let start = ends.partition_point(|e| *e <= m.start());
            let end = ends.partition_point(|e| *e < m.end());
            if start != end && segs[end].time.end_ms - segs[start].time.start_ms > limit {
                continue;
            }
            let (key, t) = &self.terms[m.pattern().as_usize()];
            for f in &mut facts[start..=end] {
                if t.keep {
                    f.keep.insert(key.clone());
                }
                if t.downrank {
                    f.downrank.insert(key.clone());
                }
                if t.exclude {
                    f.exclude.insert(key.clone());
                }
            }
            if !t.owners.is_empty() {
                products.push((
                    Reverse(key.chars().count()),
                    m.start(),
                    m.end(),
                    start,
                    end,
                    m.pattern().as_usize(),
                ));
            }
        }
        // Reserve the longest product occurrence first, preserving every owner of an identical term.
        products.sort_unstable();
        let mut occupied = BTreeMap::<usize, usize>::new();
        for (_, left, right, start, end, i) in products {
            if occupied
                .range(..right)
                .next_back()
                .is_some_and(|(_, e)| *e > left)
            {
                continue;
            }
            occupied.insert(left, right);
            let (key, t) = &self.terms[i];
            let evidence_end = segs[end].time.end_ms;
            for f in &mut facts[start..=end] {
                f.required_end_ms = f.required_end_ms.max(evidence_end);
                if t.excluded_product {
                    f.exclude.insert(key.clone());
                }
                for id in &t.owners {
                    f.products
                        .entry(id.clone())
                        .or_default()
                        .insert(key.clone());
                }
                if t.owners.len() > 1 {
                    f.ambiguous.insert(key.clone());
                }
            }
        }
        // A split product mention cannot survive on just one side of an excluded clause.
        for (&left, &right) in &occupied {
            let start = ends.partition_point(|e| *e <= left);
            let end = ends.partition_point(|e| *e < right);
            if end > start {
                let negatives = facts[start..=end]
                    .iter()
                    .flat_map(|f| f.exclude.iter().cloned())
                    .collect::<BTreeSet<_>>();
                for f in &mut facts[start..=end] {
                    f.exclude.extend(negatives.iter().cloned());
                }
            }
        }
    }
}

#[derive(Default)]
struct Facts {
    required_end_ms: u64,
    preferred_start: bool,
    continuation: bool,
    products: BTreeMap<String, BTreeSet<String>>,
    keep: BTreeSet<String>,
    downrank: BTreeSet<String>,
    exclude: BTreeSet<String>,
    ambiguous: BTreeSet<String>,
}

// Plan *before* the hard maximum truncates a run (otherwise e.g. a 95 s
// explanation leaves a 5 s tail). Only an unambiguous product can anchor it.
fn plan_durations(
    segs: &[&TranscriptSegment],
    facts: &mut [Facts],
    mixed: &[bool],
    pack: &RulePack,
    pref: DurationPreference,
) {
    let mut i = 0;
    while i < segs.len() {
        let first = i;
        i += 1;
        if mixed[first] || !facts[first].exclude.is_empty() || !facts[first].downrank.is_empty() {
            continue;
        }
        let Some(product) = facts[first].products.keys().next().cloned() else {
            continue;
        };
        let mut end = segs[first].time.end_ms;
        while i < segs.len() {
            let row = segs[i];
            let f = &mut facts[i];
            if mixed[i]
                || !f.exclude.is_empty()
                || !f.downrank.is_empty()
                || row.time.start_ms.saturating_sub(end) > pack.merge_gap_ms
            {
                break;
            }
            if f.products.is_empty() {
                if f.keep.is_empty() {
                    // Only direct references to the item, never arbitrary filler
                    // between two hits. Normal inheritance still checks the gap.
                    let text = row.text.trim_start();
                    if !pref.prefer_complete_product_explanation
                        || !["这件", "这款", "它的", "这个版", "这个料"]
                            .iter()
                            .any(|p| text.starts_with(p))
                        || text
                            .split(|c: char| !c.is_ascii_digit())
                            .any(|n| n.len() >= 11)
                    {
                        break;
                    }
                    f.continuation = true;
                }
            } else if !f.products.contains_key(&product) {
                break;
            }
            end = end.max(row.time.end_ms);
            i += 1;
        }
        let mut start = first;
        while end - segs[start].time.start_ms > pref.target_max_ms {
            let origin = segs[start].time.start_ms;
            let mut through = origin;
            let mut best = None;
            for next in start + 1..i {
                let last = segs[next - 1];
                through = through
                    .max(last.time.end_ms)
                    .max(facts[next - 1].required_end_ms);
                let duration = through - origin;
                if duration > pack.max_duration_ms {
                    break;
                }
                let boundary = segs[next].time.start_ms;
                // Do not split inside overlapping subtitles or a multi-cue SKU.
                if through > boundary
                    || duration < pack.min_duration_ms
                    || end - boundary < pack.min_duration_ms
                {
                    continue;
                }
                let short = duration < pref.target_min_ms || end - boundary < pref.target_min_ms;
                let few = ((next - start) as u64) < pref.min_sentence_count
                    || ((i - next) as u64) < pref.min_sentence_count;
                if (short || few) && end - origin <= pack.max_duration_ms {
                    continue;
                }
                let text = last.text.trim_end();
                let complete = boundary - through >= 1200
                    || text.ends_with(['。', '！', '？', '!', '?', '；', ';', '…'])
                    || [
                        "可以了",
                        "没问题",
                        "对吧",
                        "好吧",
                        "是不是",
                        "看一下",
                        "讲完了",
                        "这样子",
                        "这款",
                    ]
                    .iter()
                    .any(|s| text.ends_with(s));
                let rank = (
                    short,
                    few,
                    duration > pref.target_max_ms,
                    pref.prefer_complete_product_explanation && !complete,
                    duration.abs_diff(pref.optimal_ms),
                    next,
                );
                if best.is_none_or(|prior| rank < prior) {
                    best = Some(rank);
                }
            }
            let Some((.., next)) = best else { break };
            facts[next].preferred_start = true;
            start = next;
        }
    }
}

pub struct RuleEngine;
impl RulesPort for RuleEngine {
    fn evaluate(&self, input: &RulesInput) -> TaskResult<Vec<RuleCandidate>> {
        Ok(self.assess(input, None)?.candidates)
    }
    fn report(&self, input: &RulesInput) -> TaskResult<RulesReport> {
        let mut diagnostics = Vec::new();
        let evaluation = self.assess(input, Some(&mut diagnostics))?;
        Ok(RulesReport {
            media_id: evaluation.media_id,
            transcript_revision_id: evaluation.transcript_id,
            rule_version_id: evaluation.rule_version_id,
            rule_sha256: evaluation.rule_sha256,
            candidates: evaluation.candidates,
            diagnostics,
            diagnostics_available: true,
            screening: Some(liveclip_service::ScreeningStats {
                target_min_ms: duration_preference(&input.rules).map(|t| t.target_min_ms),
                target_max_ms: duration_preference(&input.rules).map(|t| t.target_max_ms),
                ..Default::default()
            }),
        })
    }
}
impl RuleEngine {
    pub fn report(&self, input: &RulesInput) -> TaskResult<Evaluation> {
        self.assess(input, None)
    }

    fn assess(
        &self,
        input: &RulesInput,
        diagnostics: Option<&mut Vec<SegmentDiagnostic>>,
    ) -> TaskResult<Evaluation> {
        let pack = RulePack::verify(&input.rules)?;
        if input.media.media_id.trim().is_empty()
            || input.media.sha256.len() != 64
            || !input.media.sha256.bytes().all(|c| c.is_ascii_hexdigit())
            || input.transcript_id.trim().is_empty()
            || input.transcript_revision > SAFE
            || input.media.duration_ms > SAFE
        {
            return Err(invalid("invalid media or transcript identity"));
        }
        let mut segs: Vec<_> = input.segments.iter().collect();
        segs.sort_by_key(|s| (s.time.start_ms, s.time.end_ms, &s.segment_id));
        let mut ids = BTreeSet::new();
        for s in &segs {
            if s.time.start_ms >= s.time.end_ms
                || s.time.end_ms > input.media.duration_ms
                || s.segment_id.trim().is_empty()
                || !ids.insert(&s.segment_id)
            {
                return Err(invalid("invalid evidence segment"));
            }
        }
        let index = Index::build(&pack)?;
        let mut facts: Vec<_> = segs.iter().map(|_| Facts::default()).collect();
        let mut start = 0;
        while start < segs.len() {
            let mut end = start + 1;
            while end < segs.len()
                && segs[end].time.start_ms == segs[end - 1].time.end_ms
                && !segs[end].text.trim().is_empty()
                && !segs[end - 1].text.trim().is_empty()
            {
                end += 1;
            }
            index.scan(
                &segs[start..end],
                &mut facts[start..end],
                pack.max_duration_ms,
            );
            start = end;
        }
        let mut candidates = Vec::<RuleCandidate>::new();
        let mut skipped = Vec::new();
        let mut previous = BTreeMap::<String, usize>::new();
        // Exclusions normally remove a sentence. When competing products are present
        // at the same source time, retain the rejected evidence for manual review.
        let mut mixed: Vec<_> = facts.iter().map(|f| f.products.len() > 1).collect();
        for (i, s) in segs.iter().enumerate() {
            for (j, _) in segs
                .iter()
                .enumerate()
                .skip(i + 1)
                .take_while(|(_, other)| other.time.start_ms < s.time.end_ms)
            {
                if !facts[i].products.is_empty()
                    && !facts[j].products.is_empty()
                    && (facts[i].products.len() > 1
                        || facts[j].products.len() > 1
                        || facts[i].products.keys().next() != facts[j].products.keys().next())
                {
                    mixed[i] = true;
                    mixed[j] = true;
                }
            }
        }
        if let Some(pref) = duration_preference(&input.rules) {
            plan_durations(&segs, &mut facts, &mixed, &pack, pref);
        }
        for ((s, f), mixed) in segs.iter().copied().zip(&mut facts).zip(mixed) {
            if !f.exclude.is_empty() {
                skipped.push(Skipped {
                    segment_id: s.segment_id.clone(),
                    time: s.time.clone(),
                    reason: "excluded".into(),
                    matched: f.exclude.clone(),
                });
                previous.clear();
                if !mixed {
                    continue;
                }
            }
            let products = &mut f.products;
            if products.is_empty() && (!f.keep.is_empty() || f.continuation) && previous.len() == 1
            {
                let (id, &i) = previous.first_key_value().expect("one previous candidate");
                if mergeable(&candidates[i], s, &pack) {
                    products.insert(id.clone(), BTreeSet::new());
                }
            }
            if products.is_empty() {
                skipped.push(Skipped {
                    segment_id: s.segment_id.clone(),
                    time: s.time.clone(),
                    reason: "no_product".into(),
                    matched: f.keep.union(&f.downrank).cloned().collect(),
                });
            }
            let mut current = BTreeMap::new();
            for (id, hits) in products.iter() {
                let i = previous
                    .get(id)
                    .copied()
                    .filter(|&i| {
                        !f.preferred_start
                            && mergeable(&candidates[i], s, &pack)
                            && f.required_end_ms
                                .saturating_sub(candidates[i].time.start_ms)
                                <= pack.max_duration_ms
                    })
                    .unwrap_or_else(|| {
                        candidates.push(RuleCandidate {
                            product_key: id.clone(),
                            time: s.time.clone(),
                            evidence_segment_ids: vec![],
                            reasons: vec!["manual_review".into()],
                            conflicts: vec![],
                        });
                        candidates.len() - 1
                    });
                let c = &mut candidates[i];
                c.time.end_ms = c.time.end_ms.max(s.time.end_ms);
                c.evidence_segment_ids.push(s.segment_id.clone());
                let evidence = serde_json::json!({"segment":s.segment_id,"raw_segment_ids":s.raw_segment_ids,"time":s.time,"product_terms":hits,"keep":f.keep,"downrank":f.downrank,"excluded":f.exclude});
                c.reasons.push(evidence.to_string());
                for term in f.ambiguous.intersection(hits) {
                    c.conflicts.push(format!("ambiguous:{term}"));
                }
                current.insert(id.clone(), i);
            }
            if f.exclude.is_empty() {
                previous = current;
            } else {
                previous.clear();
            }
        }
        // An independently timed subtitle can overlap a rejected utterance even
        // when neither sentence contains the other's words.
        let negatives: Vec<_> = skipped.iter().filter(|x| x.reason == "excluded").collect();
        candidates.sort_by(|a, b| {
            (&a.time.start_ms, &a.time.end_ms, &a.product_key).cmp(&(
                &b.time.start_ms,
                &b.time.end_ms,
                &b.product_key,
            ))
        });
        let mut first_negative = 0;
        for i in 0..candidates.len() {
            let (earlier, later) = candidates.split_at_mut(i + 1);
            let c = &mut earlier[i];
            while first_negative < negatives.len()
                && negatives[first_negative].time.end_ms <= c.time.start_ms
            {
                first_negative += 1;
            }
            for neg in negatives[first_negative..]
                .iter()
                .take_while(|n| n.time.start_ms < c.time.end_ms)
                .filter(|n| n.time.end_ms > c.time.start_ms)
            {
                c.reasons.push(serde_json::json!({"excluded_overlap":neg.segment_id,"time":neg.time,"excluded":neg.matched}).to_string());
            }
            let duration = c.time.end_ms - c.time.start_ms;
            if duration < pack.min_duration_ms || duration > pack.max_duration_ms {
                c.reasons.push("duration_outside_limits".into());
            }
            for other in later
                .iter_mut()
                .take_while(|x| x.time.start_ms < c.time.end_ms)
            {
                if other.product_key != c.product_key {
                    let mut pair = [c.product_key.clone(), other.product_key.clone()];
                    pair.sort();
                    let kind = if pack.conflicts.contains(&pair) {
                        "declared_overlap"
                    } else {
                        "overlap"
                    };
                    c.conflicts.push(format!("{kind}:{}", other.product_key));
                    other.conflicts.push(format!("{kind}:{}", c.product_key));
                }
            }
            c.conflicts.sort();
            c.conflicts.dedup();
        }
        if let Some(output) = diagnostics {
            collect_diagnostics(output, &segs, &facts, &candidates, &pack);
        }
        Ok(Evaluation {
            media_id: input.media.media_id.clone(),
            media_sha256: input.media.sha256.clone(),
            transcript_id: input.transcript_id.clone(),
            transcript_revision: input.transcript_revision,
            rule_version_id: input.rules.rule_version_id.clone(),
            rule_sha256: input.rules.sha256.clone(),
            candidates,
            skipped,
        })
    }
}
fn mergeable(c: &RuleCandidate, s: &TranscriptSegment, p: &RulePack) -> bool {
    s.time.start_ms.saturating_sub(c.time.end_ms) <= p.merge_gap_ms
        && c.time.end_ms.max(s.time.end_ms) - c.time.start_ms <= p.max_duration_ms
}
fn collect_diagnostics(
    output: &mut Vec<SegmentDiagnostic>,
    segments: &[&TranscriptSegment],
    facts: &[Facts],
    candidates: &[RuleCandidate],
    pack: &RulePack,
) {
    use SegmentDiagnosticReason::{DownWeighted, HardExclude, NoMatch, Other, TooShort};
    // Duration policy applies to the finished window. Individual source sentences
    // can be short in a valid merged candidate or shared across competing windows.
    let mut short = BTreeSet::<&String>::new();
    let mut long = BTreeSet::<&String>::new();
    for candidate in candidates {
        let duration = candidate.time.end_ms - candidate.time.start_ms;
        if duration < pack.min_duration_ms {
            short.extend(&candidate.evidence_segment_ids);
        } else if duration > pack.max_duration_ms {
            long.extend(&candidate.evidence_segment_ids);
        }
    }
    for (s, f) in segments.iter().zip(facts) {
        let mut emit = |reason, terms: &BTreeSet<String>| {
            output.push(SegmentDiagnostic {
                segment_id: s.segment_id.clone(),
                time: s.time.clone(),
                reason,
                matched_terms: terms.iter().cloned().collect(),
            })
        };
        if !f.exclude.is_empty() {
            emit(HardExclude, &f.exclude);
        } else if f.products.is_empty() {
            emit(NoMatch, &f.keep.union(&f.downrank).cloned().collect());
        }
        if !f.downrank.is_empty() {
            emit(DownWeighted, &f.downrank);
        }
        let is_short = short.contains(&s.segment_id);
        let is_long = long.contains(&s.segment_id);
        if is_short || is_long {
            let terms = f
                .products
                .values()
                .flatten()
                .chain(&f.keep)
                .chain(&f.downrank)
                .chain(&f.exclude)
                .cloned()
                .collect();
            if is_short {
                emit(TooShort, &terms);
            }
            if is_long {
                emit(Other, &terms);
            }
        }
    }
}

#[cfg(test)]
#[path = "duration_tests.rs"]
mod duration_tests;
