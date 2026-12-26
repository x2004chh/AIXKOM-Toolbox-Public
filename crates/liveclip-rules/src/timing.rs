use super::{SAFE, invalid};
use liveclip_service::{RuleVersion, TaskResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DurationPreference {
    pub target_min_ms: u64,
    pub target_max_ms: u64,
    pub optimal_ms: u64,
    pub min_sentence_count: u64,
    pub prefer_complete_product_explanation: bool,
}

impl DurationPreference {
    /// Personal quick-cut target. This does not rewrite any stored rule revision.
    pub fn speech() -> Self {
        Self {
            target_min_ms: 30_000,
            target_max_ms: 60_000,
            optimal_ms: 40_000,
            ..Self::original()
        }
    }

    /// Grace for complete explanations only. Keep the preferred range for ranking.
    pub fn speech_limits() -> (u64, u64) {
        let target = Self::speech();
        (target.target_min_ms - 5_000, target.target_max_ms + 5_000)
    }

    pub(crate) fn original() -> Self {
        Self {
            target_min_ms: 20_000,
            target_max_ms: 55_000,
            optimal_ms: 35_000,
            min_sentence_count: 2,
            prefer_complete_product_explanation: true,
        }
    }

    pub(crate) fn normalize(&mut self, min: u64, max: u64) -> TaskResult<()> {
        if min > max
            || self.min_sentence_count == 0
            || self.min_sentence_count > SAFE
            || self.target_min_ms > SAFE
            || self.target_max_ms > SAFE
            || self.optimal_ms > SAFE
        {
            return Err(invalid("invalid clip preferences"));
        }
        // Keep soft preferences inside the hard bounds if the user shortens a preset.
        self.target_min_ms = self.target_min_ms.clamp(min, max);
        self.target_max_ms = self.target_max_ms.clamp(self.target_min_ms, max);
        self.optimal_ms = self
            .optimal_ms
            .clamp(self.target_min_ms, self.target_max_ms);
        Ok(())
    }
}

// The initial 1.8.3 migration retained only the hard limits. Match the three
// verified 男装商品讲解 snapshots by content, never by name or duration alone.
// Do not rewrite their canonical JSON: historical reports pin the original hash.
const MIGRATED: [&str; 3] = [
    "75363132cd73e4644c230aacb21ceea4568a3420608a7a54fd43c9c02cf9f251",
    "cb707c1d8920ac8b8ff03f912dbe0582b7f5d70f12a0ed26d63990acb5c2b050",
    "19e01f5f6f5699d19cad31a77c9bf56a02808afaf88f10de628d8d969eadb16a",
];

pub fn preference_for_content(hash: &str, rules: &Value) -> Option<DurationPreference> {
    let mut timing = match rules.get("duration_preference") {
        Some(value) => serde_json::from_value::<DurationPreference>(value.clone()).ok()?,
        None if MIGRATED.contains(&hash) => DurationPreference::speech(),
        None => return None,
    };
    timing
        .normalize(
            rules["min_duration_ms"].as_u64()?,
            rules["max_duration_ms"].as_u64()?,
        )
        .ok()?;
    Some(timing)
}

pub fn duration_preference(rules: &RuleVersion) -> Option<DurationPreference> {
    preference_for_content(&rules.sha256, &rules.canonical_rules)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn prior_versions_keep_their_identity_and_custom_packs_stay_opt_in() {
        let rules = json!({"min_duration_ms":10000,"max_duration_ms":90000});
        for digest in MIGRATED {
            assert_eq!(
                preference_for_content(digest, &rules),
                Some(DurationPreference::speech())
            );
        }
        assert!(preference_for_content("unrelated", &rules).is_none());
        let pack: crate::RulePack = serde_json::from_value(json!({"products":[]})).unwrap();
        assert!(
            serde_json::to_value(pack)
                .unwrap()
                .get("duration_preference")
                .is_none()
        );
    }
}
