//! Assign labels on the original recording timeline, before the selected clips
//! are exported. A label is display text from the rule pack, never a path.
use super::TimeSpan;
use liveclip_rules::Product;
use liveclip_service::RuleCandidate;
use regex::Regex;
use serde_json::Value;
use std::{collections::HashMap, sync::LazyLock};

const UNKNOWN: &str = "待确认商品";

fn normalize(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            '！'..='～' => ((ch as u32 - 0xfee0) as u8 as char).to_ascii_uppercase(),
            '\u{3000}' => ' ',
            _ => ch.to_ascii_uppercase(),
        })
        .collect()
}

fn informative(s: &str) -> bool {
    !matches!(
        s.trim(),
        "" | "未分类"
            | "未知"
            | "语义补选"
            | "高光片段"
            | "商品讲解"
            | "商品"
            | "产品"
            | "这一款"
            | "这款"
            | "同款"
            | "男装"
            | "衣服"
            | "面料"
            | "版型"
            | "尺码"
            | "价格"
            | "搭配"
            | "上身"
            | "身高"
            | "体重"
            | UNKNOWN
    )
}

// Unlike an ordinary mention of a number, a labelled article code can split
// two garments which belong to the same category in a legacy rule pack.
fn article(text: &str) -> Result<Option<&str>, ()> {
    static CODE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:货号|款号|型号|产品编号|商品编号|SKU) *(?:是|为|叫)? *:? *([A-Z0-9]+(?:[-_][A-Z0-9]+)*)").unwrap()
    });
    let mut found = None;
    for hit in CODE.captures_iter(text) {
        let m = hit.get(1).unwrap();
        let code = m.as_str();
        let digits = code.bytes().filter(u8::is_ascii_digit).count();
        if !(2..=20).contains(&code.len())
            || digits == 0
            || (digits == code.len() && digits < 3)
            || measured(&text[m.end()..])
        {
            continue;
        }
        if found.is_some_and(|previous| previous != code) {
            return Err(());
        }
        found = Some(code);
    }
    Ok(found)
}

#[derive(Default, Clone)]
struct Evidence<'a> {
    id: Option<&'a str>,
    mixed: bool,
}

impl<'a> Evidence<'a> {
    fn add(&mut self, id: &'a str) {
        self.mixed |= self.id.is_some_and(|prior| prior != id);
        self.id = Some(id);
    }
}

#[derive(Default)]
struct Catalog<'a> {
    products: HashMap<&'a str, &'a Product>,
    // Prefix index for semantic supplements lacking an exact rule candidate.
    terms: HashMap<char, Vec<(String, &'a str)>>,
}

impl<'a> Catalog<'a> {
    fn new(products: &'a [Product]) -> Self {
        let mut catalog = Self::default();
        for p in products {
            if !informative(&p.name) && p.sku.is_empty() {
                continue;
            }
            catalog.products.insert(&p.id, p);
            for raw in p.aliases.iter().chain([&p.name, &p.sku]) {
                if !informative(raw) {
                    continue;
                }
                let term = normalize(raw.trim());
                if let Some(first) = term.chars().next() {
                    catalog.terms.entry(first).or_default().push((term, &p.id));
                }
            }
        }
        for group in catalog.terms.values_mut() {
            group.sort_unstable_by_key(|(term, _)| std::cmp::Reverse(term.len()));
        }
        catalog
    }

    fn recognize(&self, text: &str) -> Evidence<'a> {
        let mut hits = Evidence::default();
        let mut end = 0;
        for (i, ch) in text.char_indices() {
            if i < end {
                continue;
            }
            let Some(group) = self.terms.get(&ch) else {
                continue;
            };
            for (term, id) in group {
                if i + term.len() < end {
                    break;
                }
                if text[i..].starts_with(term) && delimited(text, i, term) {
                    // Prefer 西装裤 over 西装, but keep all owners of a shared alias.
                    end = i + term.len();
                    hits.add(id);
                }
            }
        }
        hits
    }

    fn label(&self, evidence: &Evidence<'_>, text: &str) -> Option<String> {
        if evidence.mixed {
            return None;
        }
        let code = article(text).ok()?;
        let fallback = self.recognize(text);
        if fallback.mixed || evidence.id.zip(fallback.id).is_some_and(|(a, b)| a != b) {
            return None;
        }
        let Some(product) = evidence
            .id
            .or(fallback.id)
            .and_then(|id| self.products.get(id))
        else {
            return code.map(|c| format!("货号 {c}"));
        };
        // The rule engine uses literal substrings. Ignore a match if the only
        // evidence is a partial code embedded in a price or longer model number.
        if fallback.id.is_none()
            && product
                .aliases
                .iter()
                .chain([&product.name, &product.sku])
                .any(|raw| {
                    let key = normalize(raw);
                    key.bytes().any(|b| b.is_ascii_digit()) && text.contains(&key)
                })
        {
            return None;
        }
        let sku = product.sku.trim();
        if !sku.is_empty() && code.is_some_and(|c| normalize(sku) != c) {
            return None;
        }
        let name = product.name.trim();
        let code = if sku.is_empty() { code } else { Some(sku) };
        Some(match code {
            Some(c) if !informative(name) => format!("货号 {c}"),
            Some(c) if normalize(name) != normalize(c) => format!("{name} · {c}"),
            _ => name.to_owned(),
        })
    }
}

fn measured(tail: &str) -> bool {
    tail.trim_start().starts_with([
        '元', '块', '斤', '码', '岁', '折', '米', '年', '号', '克', '厘',
    ])
}

fn delimited(text: &str, start: usize, term: &str) -> bool {
    let bytes = text.as_bytes();
    let end = start + term.len();
    if (term.as_bytes()[0].is_ascii_alphanumeric()
        && start > 0
        && bytes[start - 1].is_ascii_alphanumeric())
        || (term.as_bytes()[term.len() - 1].is_ascii_alphanumeric()
            && bytes.get(end).is_some_and(u8::is_ascii_alphanumeric))
    {
        return false;
    }
    if term.bytes().all(|b| b.is_ascii_digit()) {
        return term.len() >= 3 && !measured(&text[end..]);
    }
    true
}

// A semantic highlight may contain only a detail ("领子可以立起来").
pub(super) fn switch(s: &str) -> bool {
    [
        "下一款",
        "上一款",
        "换款",
        "换一款",
        "下一个品",
        "下一件",
        "换一件",
        "换链接",
        "接下来",
        "货号",
        "款号",
        "型号",
        "SKU",
        "另外一款",
        "另一款",
        "换一个",
        "换一条",
        "下一个链接",
        "上一件",
        "再看一款",
    ]
    .iter()
    .any(|token| s.contains(token))
}

/// Never infer continuity from the shared placeholder “语义补选”.
pub(crate) struct Continuity<'a>(Catalog<'a>);
impl<'a> Continuity<'a> {
    pub(crate) fn new(products: &'a [Product]) -> Self {
        Self(Catalog::new(products))
    }

    pub(crate) fn identity(&self, raw: &str) -> Result<Option<&'a str>, ()> {
        let text = normalize(raw);
        let evidence = self.0.recognize(&text);
        if evidence.mixed || switch(&text) || !matches!(article(&text), Ok(None)) {
            return Err(());
        }
        Ok(evidence.id)
    }
}

// Use context only for a rule category, never for a specific SKU. Require
// independent mentions on BOTH sides and reject switches, gaps and conflicts.
fn nearby<'a>(
    catalog: &Catalog<'a>,
    cues: &[(u64, u64, &str)],
    span: &TimeSpan,
    clip: &str,
) -> Option<&'a str> {
    if clip.is_empty() || switch(clip) || span.end_ms.saturating_sub(span.start_ms) > 90_000 {
        return None;
    }
    let left = cues.partition_point(|&(a, _, _)| a < span.start_ms);
    let right = cues.partition_point(|&(a, _, _)| a < span.end_ms);
    let side = |before: bool| {
        let mut edge = if before { span.start_ms } else { span.end_ms };
        for n in 0..32 {
            let idx = if before {
                left.checked_sub(n + 1)?
            } else {
                right + n
            };
            let &(a, b, s) = cues.get(idx)?;
            let (gap, range) = if before {
                (edge.saturating_sub(b), span.start_ms.saturating_sub(a))
            } else {
                (a.saturating_sub(edge), b.saturating_sub(span.end_ms))
            };
            if gap > 8_000 || range > 45_000 || switch(s) {
                return None;
            }
            edge = if before { a } else { b };
            let mention = catalog.recognize(&normalize(s));
            if mention.mixed {
                return None;
            }
            if mention.id.is_some() {
                return mention.id;
            }
        }
        None
    };
    let id = side(true)?;
    (side(false)? == id && catalog.products.get(id)?.sku.is_empty()).then_some(id)
}

pub(super) fn classify(
    segments: &Value,
    spans: &[TimeSpan],
    candidates: &[RuleCandidate],
    canonical_rules: &Value,
) -> Vec<String> {
    let products = serde_json::from_value::<Vec<Product>>(canonical_rules["products"].clone())
        .unwrap_or_default();
    let catalog = Catalog::new(&products);
    let mut by_time = HashMap::new();
    for c in candidates {
        let key = (c.time.start_ms, c.time.end_ms);
        let e = by_time.entry(key).or_insert_with(Evidence::default);
        e.mixed |= !c.conflicts.is_empty();
        if catalog.products.contains_key(c.product_key.as_str()) {
            e.add(&c.product_key);
        } else {
            // An AI reason can supply a known rule name, but never becomes
            // a directory name by itself. It cannot override conflicting speech.
            for reason in &c.reasons {
                if let Some(title) = reason.strip_prefix("AI 补选 · ") {
                    let hint = catalog.recognize(&normalize(title));
                    e.mixed |= hint.mixed;
                    if let Some(id) = hint.id {
                        e.add(id);
                    }
                }
            }
        }
    }
    let mut cues: Vec<_> = segments
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let t = &row["time"];
            let (a, b) = (t["start_ms"].as_u64()?, t["end_ms"].as_u64()?);
            (a < b).then_some((a, b, row["text"].as_str()?))
        })
        .collect();
    cues.sort_unstable_by_key(|&(a, b, _)| (a, b));
    spans
        .iter()
        .map(|span| {
            let mut text = String::new();
            let mut last = None;
            // Only complete cues inside this clip can identify it. Never carry the
            // previous product across an edit, a switch of style, or an audio gap.
            let start = cues.partition_point(|&(a, _, _)| a < span.start_ms);
            for &(a, b, s) in cues[start..]
                .iter()
                .take_while(|&&(a, _, _)| a < span.end_ms)
            {
                if b > span.end_ms {
                    continue;
                }
                if last.is_some_and(|end| end != a) {
                    text.push('\n');
                }
                text.push_str(s.trim());
                last = Some(b);
            }
            let key = (span.start_ms, span.end_ms);
            let mut evidence = by_time.get(&key).cloned().unwrap_or_default();
            let text = normalize(&text);
            if evidence.id.is_none() && !evidence.mixed && catalog.recognize(&text).id.is_none() {
                evidence.id = nearby(&catalog, &cues, span, &text);
            }
            catalog
                .label(&evidence, &text)
                .unwrap_or_else(|| UNKNOWN.to_owned())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rules() -> Value {
        json!({"products":[
            {"id":"j","name":"夹克","sku":"J-6201","aliases":["飞行茄克","短外套"]},
            {"id":"m","name":"大衣","aliases":["短外套"]},
            {"id":"s","name":"西装","aliases":["西服"]},
            {"id":"p","name":"西裤","aliases":["西装裤"]},
            {"id":"t","name":"内搭"},
            {"id":"n","name":"冰丝衫","sku":"86013"},
            {"id":"h","name":"高光片段"}
        ]})
    }

    fn clip(start_ms: u64, end_ms: u64) -> TimeSpan {
        TimeSpan { start_ms, end_ms }
    }

    fn candidate(id: &str) -> RuleCandidate {
        RuleCandidate {
            product_key: id.into(),
            time: clip(0, 1000),
            evidence_segment_ids: vec![],
            reasons: vec![],
            conflicts: vec![],
        }
    }

    fn one(text: &str, candidates: &[RuleCandidate]) -> String {
        let data = json!([{"text":text,"time":clip(0,1000)}]);
        classify(&data, &[clip(0, 1000)], candidates, &rules()).remove(0)
    }

    #[test]
    fn canonical_id_and_configured_sku_are_used() {
        assert_eq!(one("这件飞行茄克", &[candidate("j")]), "夹克 · J-6201");
        assert_eq!(one("看一下垂感", &[candidate("j")]), "夹克 · J-6201");
        assert_eq!(one("内搭的版型", &[candidate("t")]), "内搭");
        assert_eq!(
            one("大衣的货号是Ｂ９９２", &[candidate("m")]),
            "大衣 · B992"
        );
        assert_eq!(one("大衣款号 B993", &[candidate("m")]), "大衣 · B993");
    }

    #[test]
    fn semantic_clips_match_longest_alias_or_explicit_article() {
        let ai = [candidate("语义补选")];
        assert_eq!(one("西装裤很有垂感", &ai), "西裤");
        assert_eq!(one("讲的就是ｊ－６２０１", &ai), "夹克 · J-6201");
        assert_eq!(one("货号 86013", &ai), "冰丝衫 · 86013");
        assert_eq!(one("这件的款号为：AB1026", &ai), "货号 AB1026");
        assert_eq!(
            one("高光片段，讲一下版型", &[candidate("高光片段")]),
            UNKNOWN
        );
    }

    #[test]
    fn conflicts_and_numbers_without_product_evidence_are_not_guessed() {
        let mut conflicted = candidate("s");
        conflicted.conflicts.push("overlap:p".to_owned());
        assert_eq!(one("西装", &[conflicted]), UNKNOWN);
        assert_eq!(one("西裤", &[candidate("s"), candidate("p")]), UNKNOWN);
        assert_eq!(one("夹克货号 B993", &[candidate("j")]), UNKNOWN);
        assert_eq!(one("大衣货号 86013", &[candidate("m")]), UNKNOWN);
        assert_eq!(one("860130", &[candidate("n")]), UNKNOWN);
        for text in [
            "短外套",
            "西服配西装裤",
            "面料很好",
            "今天只要 169 元",
            "身高180体重165斤",
            "货号A23换款号B99",
            "J-62012",
            "86013元",
            "货号 180 斤",
        ] {
            assert_eq!(one(text, &[]), UNKNOWN, "{text}");
        }
    }

    #[test]
    fn semantic_reasons_and_unambiguous_continuity() {
        let mut ai = candidate("语义补选");
        ai.reasons = vec!["AI 补选 · 大衣的领口细节".into()];
        assert_eq!(one("看一下领子", &[ai.clone()]), "大衣");
        assert_eq!(one("这件西装", &[ai]), UNKNOWN);
        let test = |text: &str, following: &str| {
            let cues = json!([{"time":clip(0,1000),"text":"大衣"},
                {"time":clip(1000,2000),"text":text},{"time":clip(2000,3000),"text":following}]);
            classify(&cues, &[clip(1000, 2000)], &[], &rules())
        };
        assert_eq!(test("看这里的走线", "这件大衣"), ["大衣"]);
        assert_eq!(test("换一款看看", "大衣"), [UNKNOWN]);
        assert_eq!(test("看看版型", "西装"), [UNKNOWN]);
    }

    #[test]
    fn uses_clip_local_time_preserves_input_order_and_handles_adjacent_subtitles() {
        let data = json!([
            {"time":clip(1000,2000),"text":"裤"},
            {"time":clip(0,1000),"text":"西装"},
            {"time":clip(2000,3000),"text":"看看版型"},
            {"time":clip(3000,4000),"text":"内搭"},
            {"time":clip(3500,3500),"text":"大衣"},
            {"text":"夹克"}
        ]);
        let spans = [
            clip(3000, 4000),
            clip(0, 2000),
            clip(2000, 3000),
            clip(0, 2000),
        ];
        assert_eq!(
            classify(&data, &spans, &[], &rules()),
            ["内搭", "西裤", UNKNOWN, "西裤"]
        );
        assert_eq!(
            classify(&Value::Null, &spans, &[], &Value::Null),
            [UNKNOWN; 4]
        );
    }
}
