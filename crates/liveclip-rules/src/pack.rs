use super::{SAFE, folded, invalid};
use liveclip_service::{ErrorCode, RuleVersion, TaskResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Product {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub sku: String,
    #[serde(default)]
    pub aliases: BTreeSet<String>,
}
fn gap() -> u64 {
    3000
}
fn max_duration() -> u64 {
    90000
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RulePack {
    pub products: Vec<Product>,
    #[serde(default)]
    pub keep: BTreeSet<String>,
    #[serde(default)]
    pub exclude: BTreeSet<String>,
    #[serde(default)]
    pub downrank: BTreeSet<String>,
    #[serde(default)]
    pub excluded_ids: BTreeSet<String>,
    #[serde(default)]
    pub conflicts: BTreeSet<[String; 2]>,
    #[serde(default = "gap")]
    pub merge_gap_ms: u64,
    #[serde(default)]
    pub min_duration_ms: u64,
    #[serde(default = "max_duration")]
    pub max_duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_preference: Option<super::DurationPreference>,
}

impl RulePack {
    pub fn canonical(mut self) -> TaskResult<Self> {
        fn normalize(set: &mut BTreeSet<String>) -> TaskResult<()> {
            *set = std::mem::take(set)
                .into_iter()
                .map(|x| folded(x.trim()))
                .collect();
            if set.contains("") {
                return Err(invalid("empty term"));
            }
            Ok(())
        }
        for set in [&mut self.keep, &mut self.exclude, &mut self.downrank] {
            normalize(set)?;
        }
        self.products.sort_by(|a, b| a.id.cmp(&b.id));
        let mut ids = BTreeSet::new();
        for p in &mut self.products {
            p.name = p.name.trim().into();
            p.sku = p.sku.trim().into();
            if p.id.trim().is_empty()
                || p.id.trim() != p.id
                || p.name.is_empty()
                || !ids.insert(p.id.clone())
            {
                return Err(invalid("invalid or duplicate product identity"));
            }
            normalize(&mut p.aliases)?;
        }
        self.conflicts = self
            .conflicts
            .into_iter()
            .map(|mut pair| {
                pair.sort();
                pair
            })
            .collect();
        if self
            .conflicts
            .iter()
            .any(|[a, b]| a == b || !ids.contains(a) || !ids.contains(b))
            || !self.excluded_ids.is_subset(&ids)
        {
            return Err(invalid("unknown or invalid product reference"));
        }
        if self.max_duration_ms == 0
            || self.min_duration_ms > self.max_duration_ms
            || self.max_duration_ms > SAFE
            || self.merge_gap_ms > SAFE
        {
            return Err(invalid("invalid window limits"));
        }
        if let Some(ref mut timing) = self.duration_preference {
            timing.normalize(self.min_duration_ms, self.max_duration_ms)?;
        }
        Ok(self)
    }
    fn content(&self) -> TaskResult<(Value, String)> {
        let mut value = serde_json::to_value(self).map_err(invalid)?;
        value.sort_all_objects();
        let bytes = serde_json::to_vec(&value).map_err(invalid)?;
        Ok((value, format!("{:x}", Sha256::digest(bytes))))
    }
    pub(crate) fn verify(v: &RuleVersion) -> TaskResult<Self> {
        let pack: Self = serde_json::from_value(v.canonical_rules.clone()).map_err(invalid)?;
        let pack = pack.canonical()?;
        if v.version == 0
            || v.version > SAFE
            || v.pack_id.trim().is_empty()
            || v.rule_version_id.trim().is_empty()
            || pack.content()?.1 != v.sha256
        {
            return Err(invalid("invalid pinned rule version or content digest"));
        }
        Ok(pack)
    }
}
/// Pure append-only version builder. The service owns durable storage and its transaction.
pub struct RuleHistory {
    pack_id: String,
    versions: BTreeMap<u64, RuleVersion>,
}
impl RuleHistory {
    pub fn new(pack_id: &str) -> Self {
        Self {
            pack_id: pack_id.into(),
            versions: BTreeMap::new(),
        }
    }
    /// Reconstruct append state from a consistent store snapshot, checking every digest.
    pub fn from_versions(pack_id: &str, versions: Vec<RuleVersion>) -> TaskResult<Self> {
        let mut history = Self::new(pack_id);
        let mut version_ids = BTreeSet::new();
        for v in versions {
            RulePack::verify(&v)?;
            if v.pack_id != pack_id
                || !version_ids.insert(v.rule_version_id.clone())
                || history.versions.insert(v.version, v).is_some()
            {
                return Err(invalid("inconsistent rule history"));
            }
        }
        if history
            .versions
            .keys()
            .copied()
            .ne(1..=history.versions.len() as u64)
        {
            return Err(invalid("incomplete rule history"));
        }
        Ok(history)
    }
    pub fn get(&self, n: u64) -> Option<&RuleVersion> {
        self.versions.get(&n)
    }
    pub fn append(&mut self, expected: u64, pack: RulePack) -> TaskResult<&RuleVersion> {
        let latest = self.versions.last_key_value().map_or(0, |(n, _)| *n);
        if latest != expected {
            let mut e = invalid("stale rule revision");
            e.code = ErrorCode::RevisionConflict;
            return Err(e);
        }
        if latest >= SAFE || self.pack_id.trim().is_empty() {
            return Err(invalid("invalid version identity"));
        }
        let version = latest + 1;
        let (canonical_rules, sha256) = pack.canonical()?.content()?;
        let rule_version_id = format!("{}:{version}", self.pack_id);
        if self
            .versions
            .values()
            .any(|v| v.rule_version_id == rule_version_id)
        {
            return Err(invalid("duplicate rule version ID"));
        }
        let value = RuleVersion {
            pack_id: self.pack_id.clone(),
            version,
            rule_version_id,
            sha256,
            canonical_rules,
        };
        Ok(self.versions.entry(version).or_insert(value))
    }
    pub fn restore(&mut self, expected: u64, historical: u64) -> TaskResult<&RuleVersion> {
        let pack = RulePack::verify(
            self.get(historical)
                .ok_or_else(|| invalid("unknown historical version"))?,
        )?;
        self.append(expected, pack)
    }
}
