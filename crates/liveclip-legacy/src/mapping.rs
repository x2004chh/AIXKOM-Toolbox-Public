use std::collections::{BTreeMap, BTreeSet};

use liveclip_service::{
    ErrorCode, LegacyCompatibility, LegacyImportService, LegacyPreview, LegacyRecord,
    SubmissionReceipt, TaskResult,
};
use serde::{Deserialize, Serialize};

use crate::{canonical_hash, error, issue, snapshot_hash};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LegacyMapKey {
    pub workspace_id: String,
    pub source_kind: String,
    pub source_key: String,
    pub source_version: String,
    pub content_sha256: String,
}

impl LegacyMapKey {
    fn new(workspace: &str, row: &LegacyRecord) -> Self {
        Self {
            workspace_id: workspace.to_owned(),
            source_kind: row.source_kind.clone(),
            source_key: row.source_key.clone(),
            source_version: row.source_version.clone(),
            content_sha256: row.content_sha256.clone(),
        }
    }

    fn identity(&self) -> (&str, &str, &str, &str) {
        (
            &self.workspace_id,
            &self.source_kind,
            &self.source_key,
            &self.source_version,
        )
    }
}

#[derive(Debug, PartialEq)]
pub struct MappedRecord<'a> {
    pub key: LegacyMapKey,
    pub record: &'a LegacyRecord,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportCursor {
    selection_sha256: String,
    next: usize,
}

#[derive(Debug, PartialEq)]
pub struct ImportBatch<'a> {
    pub records: Vec<MappedRecord<'a>>,
    pub next: Option<ImportCursor>,
}

pub struct ImportPlan<'a> {
    preview: &'a LegacyPreview,
    indices: Vec<u32>,
    selection_sha256: String,
}

fn selectable(row: &LegacyRecord) -> bool {
    row.isolation_reason.is_none()
        && row.sanitized_payload.is_object()
        && matches!(
            row.compatibility,
            LegacyCompatibility::Imported | LegacyCompatibility::MissingReference
        )
}

/// Use only the server-held preview for the user's confirmation. Accept
/// duplicate selection indices and write each selected mapping at most once.
pub fn prepare_import<'a>(
    preview: &'a LegacyPreview,
    indices: &[u32],
) -> TaskResult<ImportPlan<'a>> {
    if indices.is_empty()
        || snapshot_hash(&preview.workspace_id, &preview.records) != preview.snapshot_sha256
    {
        return Err(error(
            ErrorCode::InvalidInput,
            "旧资料预览或导入选择无效",
            false,
        ));
    }
    let mut indices = indices.to_vec();
    indices.sort_unstable();
    indices.dedup();
    for &index in &indices {
        let Some(row) = preview
            .records
            .get(index as usize)
            .filter(|row| selectable(row))
        else {
            return Err(error(
                ErrorCode::InvalidInput,
                "所选项目不在可导入预览内",
                false,
            ));
        };
        if canonical_hash(&row.sanitized_payload) != row.content_sha256 {
            return Err(error(
                ErrorCode::InvalidInput,
                "所选项目的净化内容已变化",
                false,
            ));
        }
    }
    let selection_sha256 = canonical_hash(&serde_json::json!([preview.snapshot_sha256, indices]));
    Ok(ImportPlan {
        preview,
        indices,
        selection_sha256,
    })
}

impl<'a> ImportPlan<'a> {
    /// Persist the entire page and its cursor atomically. Include already
    /// committed keys from the service store for this workspace when retrying.
    pub fn batch(
        &self,
        cursor: Option<&ImportCursor>,
        limit: usize,
        committed: &BTreeSet<LegacyMapKey>,
    ) -> TaskResult<ImportBatch<'a>> {
        let offset = cursor.map_or(0, |cursor| cursor.next);
        if limit == 0
            || offset > self.indices.len()
            || cursor.is_some_and(|cursor| cursor.selection_sha256 != self.selection_sha256)
        {
            return Err(error(
                ErrorCode::InvalidInput,
                "旧资料续接游标或批量大小无效",
                false,
            ));
        }
        let end = offset.saturating_add(limit).min(self.indices.len());
        let mut records = Vec::new();
        for &index in &self.indices[offset..end] {
            let row = &self.preview.records[index as usize];
            let key = LegacyMapKey::new(&self.preview.workspace_id, row);
            // Keys sort by the four identity fields, then hash. Seek to
            // the first hash for this identity to detect divergent replays.
            let first = LegacyMapKey {
                content_sha256: String::new(),
                ..key.clone()
            };
            let mut same_identity = committed
                .range(first..)
                .take_while(|known| known.identity() == key.identity());
            if same_identity.any(|known| known.content_sha256 != key.content_sha256) {
                return Err(error(
                    ErrorCode::RequestConflict,
                    "同源主键及版本存在不同净化内容，需核对后导入",
                    false,
                ));
            }
            if !committed.contains(&key) {
                records.push(MappedRecord { key, record: row });
            }
        }
        let next = (end < self.indices.len()).then(|| ImportCursor {
            selection_sha256: self.selection_sha256.clone(),
            next: end,
        });
        Ok(ImportBatch { records, next })
    }
}

pub fn submit_import(
    service: &dyn LegacyImportService,
    request_id: &str,
    preview: &LegacyPreview,
    selected_indices: &[u32],
) -> TaskResult<SubmissionReceipt> {
    let plan = prepare_import(preview, selected_indices)?;
    service.submit_import(request_id, preview, &plan.indices)
}

pub(crate) fn normalize(rows: &mut Vec<LegacyRecord>) {
    let mut groups = BTreeMap::<_, Vec<LegacyRecord>>::new();
    for row in rows.drain(..) {
        let key = (
            row.source_kind.clone(),
            row.source_key.clone(),
            row.source_version.clone(),
        );
        groups.entry(key).or_default().push(row);
    }
    for ((kind, key, version), mut group) in groups {
        if version == "report-v1" {
            // Each malformed source row contributes to the preview counts.
            rows.extend(group);
            continue;
        }
        let first = group.pop().expect("nonempty source group");
        if group
            .iter()
            .any(|row| row.content_sha256 != first.content_sha256)
        {
            rows.push(issue(
                &kind,
                &key,
                LegacyCompatibility::Quarantined,
                "同源主键及版本具有不同内容",
            ));
        } else {
            rows.push(first);
            if !group.is_empty() {
                rows.push(issue(
                    &kind,
                    &key,
                    LegacyCompatibility::Unsupported,
                    "重复源记录已折叠",
                ));
            }
        }
    }
    quarantine_rule_conflicts(rows);
    rows.sort_by(|a, b| {
        (
            &a.source_kind,
            &a.source_key,
            &a.source_version,
            &a.content_sha256,
            &a.isolation_reason,
        )
            .cmp(&(
                &b.source_kind,
                &b.source_key,
                &b.source_version,
                &b.content_sha256,
                &b.isolation_reason,
            ))
    });
}

fn quarantine_rule_conflicts(rows: &mut [LegacyRecord]) {
    let mut versions = BTreeMap::<_, (String, bool)>::new();
    for row in rows
        .iter()
        .filter(|row| rule_version_identity(row).is_some())
    {
        let identity = rule_version_identity(row).expect("rule revision");
        let hash = rule_definition_hash(row);
        let entry = versions
            .entry(identity)
            .or_insert_with(|| (hash.clone(), false));
        entry.1 |= entry.0 != hash;
    }
    for row in rows {
        if rule_version_identity(row)
            .and_then(|identity| versions.get(&identity))
            .is_some_and(|(_, differs)| *differs)
        {
            *row = issue(
                &row.source_kind,
                &row.source_key,
                LegacyCompatibility::Quarantined,
                "同一规则包版本在当前与历史资料中定义冲突",
            );
        }
    }
}

fn rule_version_identity(row: &LegacyRecord) -> Option<(String, String)> {
    if !matches!(
        row.source_kind.as_str(),
        "rule_packs" | "rule_history" | "rule_deleted"
    ) || !selectable(row)
    {
        return None;
    }
    Some((
        row.sanitized_payload["id"].as_str()?.to_owned(),
        row.source_version.clone(),
    ))
}

fn rule_definition_hash(row: &LegacyRecord) -> String {
    let payload = &row.sanitized_payload;
    canonical_hash(&serde_json::json!([
        payload["name"],
        payload["description"],
        payload["rules"]
    ]))
}
