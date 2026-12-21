#![forbid(unsafe_code)]

mod inventory;
mod mapping;
mod sanitize;
mod snapshot;
mod tables;

use std::collections::BTreeMap;
use std::path::{Component, Path};

use liveclip_service::{
    ErrorCode, LegacyCompatibility, LegacyPreview, LegacyPreviewPort, LegacyRecord, TaskError,
    TaskResult,
};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub use mapping::{
    ImportBatch, ImportCursor, ImportPlan, LegacyMapKey, MappedRecord, prepare_import,
    submit_import,
};

/// The host supplies a workspace identity and a guard proving the old app and
/// its recorder have stopped, and prevents relaunch through the snapshot.
pub trait WorkspaceAccess: Send + Sync {
    type StopGuard;

    fn acquire_stopped(&self, old_root: &Path) -> TaskResult<(String, Self::StopGuard)>;
}

pub struct LegacyAdapter<A> {
    access: A,
}

impl<A: WorkspaceAccess> LegacyAdapter<A> {
    pub fn new(access: A) -> Self {
        Self { access }
    }

    pub fn preview_with_report(&self, old_root: &Path) -> TaskResult<PreviewReport> {
        self.inspect(old_root, || {})
    }

    fn inspect(&self, old_root: &Path, after_copy: impl FnOnce()) -> TaskResult<PreviewReport> {
        if !old_root.is_absolute()
            || old_root
                .components()
                .any(|part| matches!(part, Component::ParentDir))
        {
            return Err(error(
                ErrorCode::InvalidInput,
                "旧工作区路径未经校验",
                false,
            ));
        }
        let (workspace_id, _stopped) = self.access.acquire_stopped(old_root)?;
        if sanitize::identifier(&workspace_id).is_none() {
            return Err(error(ErrorCode::InvalidInput, "旧工作区标识无效", false));
        }
        let snapshot = snapshot::take(old_root, after_copy)?;
        let mut records = Vec::new();
        for (index, path) in snapshot.paths.iter().enumerate() {
            if let Some(path) = path {
                tables::read(path, index, old_root, &mut records)?;
            } else {
                records.push(issue(
                    "inventory",
                    snapshot::DATABASES[index],
                    LegacyCompatibility::MissingReference,
                    "数据库缺失",
                ));
            }
        }
        inventory::enumerate(old_root, &mut records)?;
        mapping::normalize(&mut records);
        let snapshot_sha256 = snapshot_hash(&workspace_id, &records);
        let preview = LegacyPreview {
            workspace_id,
            snapshot_sha256,
            records,
        };
        Ok(PreviewReport::from_preview(preview))
    }
}

impl<A: WorkspaceAccess> LegacyPreviewPort for LegacyAdapter<A> {
    fn preview(&self, old_root: &Path) -> TaskResult<LegacyPreview> {
        self.preview_with_report(old_root)
            .map(|report| report.preview)
    }
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct SourceCounts {
    pub selectable: usize,
    pub missing_reference: usize,
    pub unsupported: usize,
    pub quarantined: usize,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct PreviewReport {
    pub preview: LegacyPreview,
    pub counts: BTreeMap<String, SourceCounts>,
    pub missing_files: Vec<String>,
    /// Indices in the preview carrying a fixed, sanitized explanation.
    pub unexplained_indices: Vec<usize>,
}

impl PreviewReport {
    pub fn from_preview(preview: LegacyPreview) -> Self {
        let mut counts: BTreeMap<String, SourceCounts> = tables::kinds()
            .chain(inventory::LOCATIONS)
            .chain(["inventory"])
            .map(|kind| (kind.to_owned(), SourceCounts::default()))
            .collect();
        let mut missing_files = Vec::new();
        let mut unexplained_indices = Vec::new();
        for (index, record) in preview.records.iter().enumerate() {
            let count = counts.entry(record.source_kind.clone()).or_default();
            match record.compatibility {
                LegacyCompatibility::Imported => count.selectable += 1,
                LegacyCompatibility::MissingReference => count.missing_reference += 1,
                LegacyCompatibility::Unsupported => count.unsupported += 1,
                LegacyCompatibility::Quarantined => count.quarantined += 1,
            }
            missing_files.extend(record.missing_refs.iter().cloned());
            if record.isolation_reason.is_some() {
                unexplained_indices.push(index);
            }
        }
        missing_files.sort_unstable();
        missing_files.dedup();
        Self {
            preview,
            counts,
            missing_files,
            unexplained_indices,
        }
    }
}

fn record(
    kind: &str,
    key: &str,
    version: &str,
    payload: Value,
    mut missing_refs: Vec<String>,
) -> LegacyRecord {
    missing_refs.sort_unstable();
    missing_refs.dedup();
    LegacyRecord {
        source_kind: kind.to_owned(),
        source_key: key.to_owned(),
        source_version: version.to_owned(),
        content_sha256: canonical_hash(&payload),
        compatibility: if missing_refs.is_empty() {
            LegacyCompatibility::Imported
        } else {
            LegacyCompatibility::MissingReference
        },
        sanitized_payload: payload,
        isolation_reason: None,
        missing_refs,
    }
}

fn issue(kind: &str, key: &str, compatibility: LegacyCompatibility, reason: &str) -> LegacyRecord {
    let mut row = record(kind, key, "report-v1", Value::Null, Vec::new());
    row.compatibility = compatibility;
    row.isolation_reason = Some(reason.to_owned());
    if compatibility == LegacyCompatibility::MissingReference {
        row.missing_refs.push(key.to_owned());
    }
    row
}

fn canonical_hash(value: &Value) -> String {
    let mut sorted = value.clone();
    sorted.sort_all_objects();
    format!("{:x}", Sha256::digest(sorted.to_string().as_bytes()))
}

fn snapshot_hash(workspace: &str, records: &[LegacyRecord]) -> String {
    canonical_hash(&serde_json::json!([workspace, records]))
}

fn error(code: ErrorCode, message: &str, retryable: bool) -> TaskError {
    TaskError {
        code,
        message: message.to_owned(),
        retryable,
        retry_at_ms: None,
    }
}

#[cfg(all(test, windows))]
mod tests;
