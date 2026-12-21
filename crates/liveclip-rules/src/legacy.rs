use super::{DurationPreference, Product, RulePack, SAFE, invalid};
use liveclip_service::TaskResult;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
struct OldPack {
    id: String,
    name: String,
    version: u64,
    rules: OldRules,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}
#[derive(Deserialize)]
struct OldRules {
    products: Vec<String>,
    #[serde(default)]
    product_aliases: BTreeMap<String, BTreeSet<String>>,
    #[serde(default)]
    keep_keywords: BTreeSet<String>,
    #[serde(default)]
    drop_keywords: BTreeSet<String>,
    #[serde(default)]
    hard_reject_keywords: BTreeSet<String>,
    #[serde(default)]
    excluded_products: BTreeSet<String>,
    #[serde(default)]
    clip_constraints: BTreeMap<String, Value>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}
pub struct LegacyPreview {
    pub pack_id: String,
    pub name: String,
    pub source_version: u64,
    pub rules: RulePack,
    pub unmapped: BTreeMap<String, String>,
}
pub fn import_183(json: &str) -> TaskResult<LegacyPreview> {
    let old: OldPack = serde_json::from_str(json).map_err(invalid)?;
    if old.id.trim().is_empty()
        || old.name.trim().is_empty()
        || old.version == 0
        || old.version > SAFE
    {
        return Err(invalid("invalid legacy pack header"));
    }
    let mut r = old.rules;
    let mut unmapped: BTreeMap<_, _> = old
        .extra
        .keys()
        .map(|k| (k.clone(), "unsupported pack metadata".into()))
        .collect();
    for key in r.extra.keys() {
        let reason = match key.as_str() {
            "ai_prompt_constraints" => "model processing deferred",
            "regex_filter_patterns" | "hard_reject_patterns" => "only literal terms supported",
            _ => "unknown legacy rule",
        };
        unmapped.insert(format!("rules.{key}"), reason.into());
    }
    let mut products = Vec::new();
    let mut excluded_ids = BTreeSet::new();
    let names: BTreeSet<_> = r
        .products
        .into_iter()
        .chain(r.product_aliases.keys().cloned())
        .collect();
    for name in names {
        if r.excluded_products.remove(&name) {
            excluded_ids.insert(name.clone());
        }
        products.push(Product {
            id: name.clone(),
            aliases: r.product_aliases.remove(&name).unwrap_or_default(),
            name,
            sku: String::new(),
        });
    }
    // Legacy treats excluded product labels as hard negative text as well.
    r.hard_reject_keywords.extend(r.excluded_products);
    r.hard_reject_keywords.extend(excluded_ids.iter().cloned());
    let mut rules = RulePack {
        products,
        excluded_ids,
        keep: r.keep_keywords,
        exclude: r.hard_reject_keywords,
        downrank: r.drop_keywords,
        conflicts: Default::default(),
        merge_gap_ms: 3000,
        min_duration_ms: 10000,
        max_duration_ms: 90000,
        duration_preference: None,
    };
    let mut timing = DurationPreference::original();
    let mut has_timing = false;
    for (key, v) in r.clip_constraints {
        let slot = match key.as_str() {
            "max_gap_seconds" => &mut rules.merge_gap_ms,
            "min_clip_seconds" => &mut rules.min_duration_ms,
            "max_clip_seconds" => &mut rules.max_duration_ms,
            "target_min_clip_seconds" => {
                has_timing = true;
                &mut timing.target_min_ms
            }
            "target_max_clip_seconds" => {
                has_timing = true;
                &mut timing.target_max_ms
            }
            "optimal_clip_seconds" => {
                has_timing = true;
                &mut timing.optimal_ms
            }
            "min_sentence_count" => {
                timing.min_sentence_count = v
                    .as_u64()
                    .ok_or_else(|| invalid("invalid min_sentence_count"))?;
                has_timing = true;
                continue;
            }
            "prefer_complete_product_explanation" => {
                timing.prefer_complete_product_explanation = v
                    .as_bool()
                    .ok_or_else(|| invalid("invalid prefer_complete_product_explanation"))?;
                has_timing = true;
                continue;
            }
            _ => {
                unmapped.insert(
                    format!("rules.clip_constraints.{key}"),
                    "legacy flexible boundary heuristic".into(),
                );
                continue;
            }
        };
        let ms = v
            .as_f64()
            .ok_or_else(|| invalid(format!("invalid {key}")))?
            * 1000.;
        if !(0.0..=SAFE as f64).contains(&ms) || (ms - ms.round()).abs() > 0.000001 {
            return Err(invalid(format!("invalid millisecond duration: {key}")));
        }
        *slot = ms.round() as u64;
    }
    rules.duration_preference = has_timing.then_some(timing);
    Ok(LegacyPreview {
        pack_id: old.id,
        name: old.name,
        source_version: old.version,
        rules: rules.canonical()?,
        unmapped,
    })
}
