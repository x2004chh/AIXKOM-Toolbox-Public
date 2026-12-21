use crate::{
    db::*,
    events::append_event,
    queue::{finish_task, missing, task, validate_fence},
    *,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyImportProgress {
    pub batch: ImportBatchView,
    pub next_record: u64,
    pub unresolved: u64,
    pub conflicts: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyImportSource<'a> {
    pub workspace_id: &'a str,
    pub source_kind: &'a str,
    pub source_key: &'a str,
    pub source_version: &'a str,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LegacyImportMapping {
    pub content_sha256: String,
    pub compatibility: String,
    pub record_id: Option<String>,
    pub sanitized_payload: Option<Value>,
}

#[derive(Deserialize)]
struct ConfirmedRecord {
    source_kind: String,
    source_key: String,
    source_version: String,
    content_sha256: String,
    compatibility: String,
    sanitized_payload: Value,
    isolation_reason: Option<String>,
    missing_refs: Vec<String>,
}

enum RecordOutcome {
    Imported,
    Unresolved,
    Conflict,
}

impl LiveclipStore {
    pub fn legacy_import_progress(&self, task_id: &str) -> TaskResult<LegacyImportProgress> {
        self.read(|tx| import_progress(tx, task_id))
    }

    pub fn legacy_import_mapping(
        &self,
        source: &LegacyImportSource<'_>,
        content_sha256: &str,
    ) -> TaskResult<Option<LegacyImportMapping>> {
        require_hash(content_sha256)?;
        self.read(|tx| {
            Ok(tx
                .query_row(
                    "SELECT m.content_sha256,m.compatibility,m.target_id,r.payload_json
             FROM live_legacy_map m LEFT JOIN live_legacy_record r
                 ON m.target_kind='legacy_record' AND r.record_id=m.target_id
             WHERE m.workspace_id=?1 AND m.source_kind=?2 AND m.source_key=?3
               AND m.source_version=?4 AND m.content_sha256=?5",
                    params![
                        source.workspace_id,
                        source.source_kind,
                        source.source_key,
                        source.source_version,
                        content_sha256
                    ],
                    |row| {
                        Ok(LegacyImportMapping {
                            content_sha256: row.get(0)?,
                            compatibility: row.get(1)?,
                            record_id: row.get(2)?,
                            sanitized_payload: optional_json(row, 3)?,
                        })
                    },
                )
                .optional()?)
        })
    }

    /// Commits one page from the immutable confirmed selection. A previously committed
    /// cursor is a read-only replay. Future cursors cannot skip any selected record.
    pub fn commit_legacy_import_batch(
        &self,
        identity: &TaskFence,
        expected_next_record: u64,
        limit: u32,
        now: i64,
    ) -> TaskResult<LegacyImportProgress> {
        if !(1..=128).contains(&limit) {
            return Err(invalid("import batch size must be between 1 and 128"));
        }
        self.write(|tx| {
            let progress = import_progress(tx, &identity.task_id)?;
            if expected_next_record > progress.next_record {
                return Err(failure(
                    ErrorCode::RevisionConflict,
                    "import cursor has not been reached",
                ));
            }
            if let Some(receipt) = tx.query_row(
                "SELECT receipt_json FROM live_legacy_import_page WHERE batch_id=?1 AND first_record=?2",
                params![progress.batch.batch_id, expected_next_record],
                |row| from_json(row, 0),
            ).optional()? {
                return Ok(receipt);
            }
            if matches!(
                progress.batch.state.as_str(),
                "complete" | "partial" | "failed"
            ) {
                return Ok(progress);
            }
            validate_fence(tx, identity, now)?;
            if expected_next_record < progress.next_record {
                return Err(failure(ErrorCode::RevisionConflict, "import cursor is not a committed page boundary"));
            }
            let receipt = commit_page(tx, identity, progress, limit, now)?;
            tx.execute(
                "INSERT INTO live_legacy_import_page(batch_id,first_record,receipt_json) VALUES(?1,?2,?3)",
                params![receipt.batch.batch_id, expected_next_record, json(&receipt)?],
            )?;
            Ok(receipt)
        })
    }
}

fn commit_page(
    tx: &Transaction<'_>,
    identity: &TaskFence,
    mut progress: LegacyImportProgress,
    limit: u32,
    now: i64,
) -> TaskResult<LegacyImportProgress> {
    let view = task(tx, &identity.task_id)?;
    if view.cancel_requested {
        let state = if progress.next_record == 0 {
            "failed"
        } else {
            "partial"
        };
        return settle_batch(
            tx,
            identity,
            progress,
            state,
            WorkCompletion::Cancelled,
            now,
        );
    }

    let total = selection_size(tx, &progress.batch)?;
    let Some(total) = total.filter(|total| *total >= progress.next_record && *total != 0) else {
        progress.unresolved += 1;
        return settle_batch(
            tx,
            identity,
            progress,
            "partial",
            WorkCompletion::Succeeded,
            now,
        );
    };
    for record in selection_page(tx, &progress, limit)? {
        match commit_record(tx, &progress.batch, &record)? {
            RecordOutcome::Imported => {}
            RecordOutcome::Unresolved => progress.unresolved += 1,
            RecordOutcome::Conflict => progress.conflicts += 1,
        }
        progress.next_record += 1;
    }
    if progress.next_record == total {
        let state = if progress.unresolved == 0 && progress.conflicts == 0 {
            "complete"
        } else {
            "partial"
        };
        settle_batch(
            tx,
            identity,
            progress,
            state,
            WorkCompletion::Succeeded,
            now,
        )
    } else {
        save_progress(tx, &mut progress, "importing", now)?;
        Ok(progress)
    }
}

fn import_progress(db: &Connection, task_id: &str) -> TaskResult<LegacyImportProgress> {
    db.query_row(
        "SELECT batch_id,task_id,workspace_id,snapshot_sha256,state,next_record,unresolved,conflicts
         FROM live_import_batch WHERE task_id=?1",
        [task_id],
        |row| Ok(LegacyImportProgress {
            batch: ImportBatchView {
                batch_id: row.get(0)?,
                task_id: row.get(1)?,
                workspace_id: row.get(2)?,
                snapshot_sha256: row.get(3)?,
                state: row.get(4)?,
            },
            next_record: row.get(5)?,
            unresolved: row.get(6)?,
            conflicts: row.get(7)?,
        }),
    )
    .optional()?
    .ok_or_else(|| missing("import batch"))
}

fn selection_size(db: &Connection, batch: &ImportBatchView) -> TaskResult<Option<u64>> {
    Ok(db.query_row(
        "SELECT CASE WHEN kind='import' AND input_version=1
            AND json_extract(input_json,'$.workspace_id')=?2
            AND json_extract(input_json,'$.snapshot_sha256')=?3
            AND json_type(input_json,'$.records')='array'
         THEN json_array_length(input_json,'$.records') END
         FROM live_task WHERE task_id=?1",
        params![batch.task_id, batch.workspace_id, batch.snapshot_sha256],
        |row| row.get(0),
    )?)
}

fn selection_page(
    db: &Connection,
    progress: &LegacyImportProgress,
    limit: u32,
) -> TaskResult<Vec<String>> {
    let mut stmt = db.prepare(
        "SELECT CASE WHEN r.type='object' THEN r.value ELSE 'null' END
         FROM live_task t, json_each(t.input_json,'$.records') r
         WHERE t.task_id=?1 AND r.key>=?3 AND r.key<?3+?2
         ORDER BY r.key",
    )?;
    Ok(stmt
        .query_map(
            params![progress.batch.task_id, limit, progress.next_record],
            |row| row.get(0),
        )?
        .collect::<Result<Vec<_>, _>>()?)
}

fn commit_record(
    tx: &Transaction<'_>,
    batch: &ImportBatchView,
    record: &str,
) -> TaskResult<RecordOutcome> {
    let Ok(record) = serde_json::from_str::<ConfirmedRecord>(record) else {
        return Ok(RecordOutcome::Unresolved);
    };
    if [
        &record.source_kind,
        &record.source_key,
        &record.source_version,
    ]
    .iter()
    .any(|id| required_id(id).is_err())
        || require_hash(&record.content_sha256).is_err()
        || canonical_hash(&record.sanitized_payload)? != record.content_sha256
    {
        return Ok(RecordOutcome::Unresolved);
    }
    let key = params![
        batch.workspace_id,
        record.source_kind,
        record.source_key,
        record.source_version
    ];
    let conflict: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM live_legacy_map WHERE workspace_id=?1 AND source_kind=?2
         AND source_key=?3 AND source_version=?4 AND content_sha256<>?5)",
        params![
            batch.workspace_id,
            record.source_kind,
            record.source_key,
            record.source_version,
            record.content_sha256
        ],
        |row| row.get(0),
    )?;
    if conflict {
        return Ok(RecordOutcome::Conflict);
    }
    let previous: Option<String> = tx
        .query_row(
            "SELECT compatibility FROM live_legacy_map WHERE workspace_id=?1 AND source_kind=?2
         AND source_key=?3 AND source_version=?4",
            key,
            |row| row.get(0),
        )
        .optional()?;
    if let Some(previous) = previous {
        return Ok(outcome(&previous));
    }

    let (compatibility, retain) = classify(&record);
    let target_id = if retain {
        let id = random_id(tx)?;
        tx.execute(
            "INSERT INTO live_legacy_record(record_id,payload_json) VALUES(?1,?2)",
            params![id, json(&record.sanitized_payload)?],
        )?;
        Some(id)
    } else {
        None
    };
    let reason = match compatibility {
        "unsupported" => Some("unsupported_legacy_record"),
        "quarantined" => Some("quarantined_legacy_record"),
        _ => None,
    };
    tx.execute(
        "INSERT INTO live_legacy_map(workspace_id,source_kind,source_key,source_version,content_sha256,
         batch_id,target_kind,target_id,compatibility,isolation_reason,missing_refs_json)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
        params![batch.workspace_id, record.source_kind, record.source_key, record.source_version,
            record.content_sha256, batch.batch_id, target_id.as_ref().map(|_| "legacy_record"),
            target_id, compatibility, reason, json(&record.missing_refs)?],
    )?;
    Ok(outcome(compatibility))
}

fn classify(record: &ConfirmedRecord) -> (&'static str, bool) {
    if record.compatibility == "quarantined" {
        return ("quarantined", false);
    }
    if record.isolation_reason.is_some()
        || !record.sanitized_payload.is_object()
        || !matches!(
            record.source_kind.as_str(),
            "rule_packs"
                | "rule_history"
                | "rule_deleted"
                | "drafts"
                | "jobs"
                | "workbench_media"
                | "rule_learning"
                | "studio_audits"
                | "record"
                | "record_completion"
                | "record_naming_session"
                | "record_naming_asset"
                | "record_naming_batch"
                | "verified_article"
                | "videos"
        )
    {
        return ("unsupported", false);
    }
    match record.compatibility.as_str() {
        "missing_reference" => ("missing_reference", true),
        "imported" if record.source_kind == "videos" || !record.missing_refs.is_empty() => {
            ("missing_reference", true)
        }
        "imported" => ("imported", true),
        _ => ("unsupported", false),
    }
}

fn outcome(compatibility: &str) -> RecordOutcome {
    if compatibility == "imported" {
        RecordOutcome::Imported
    } else {
        RecordOutcome::Unresolved
    }
}

fn settle_batch(
    tx: &Transaction<'_>,
    identity: &TaskFence,
    mut progress: LegacyImportProgress,
    state: &str,
    completion: WorkCompletion,
    now: i64,
) -> TaskResult<LegacyImportProgress> {
    finish_task(tx, identity, completion, None, now)?;
    save_progress(tx, &mut progress, state, now)?;
    Ok(progress)
}

fn save_progress(
    tx: &Transaction<'_>,
    progress: &mut LegacyImportProgress,
    state: &str,
    now: i64,
) -> TaskResult<()> {
    tx.execute(
        "UPDATE live_import_batch SET state=?2,next_record=?3,unresolved=?4,conflicts=?5 WHERE task_id=?1",
        params![progress.batch.task_id, state, progress.next_record, progress.unresolved, progress.conflicts],
    )?;
    progress.batch.state = state.into();
    append_event(
        tx,
        &progress.batch.task_id,
        "legacy_import_progress",
        &json!({"state": state, "next_record": progress.next_record,
            "unresolved": progress.unresolved, "conflicts": progress.conflicts}),
        now,
    )?;
    Ok(())
}
