use crate::{
    db::*,
    events::append_event,
    publication::{finalize, intent_row},
    queue::{current_lease, finish_task, missing, task, validate_fence, write_completion},
    review::export_receipt,
    *,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json as event_json};
use std::sync::atomic::{AtomicBool, Ordering};

const ARTIFACTS: [(&str, &str); 3] = [
    ("video", "clip.mp4"),
    ("subtitles", "clip.srt"),
    ("manifest", "manifest.json"),
];

/// An opaque private directory identity, bound to the last writer of its contents.
#[derive(Clone, PartialEq, Eq)]
pub struct ExportScratchRecord {
    pub key: String,
    pub path_sha256: String,
    pub owner: TaskFence,
}

#[derive(Deserialize, Serialize)]
struct ScratchRegistration {
    key: String,
    path_sha256: String,
    owner_id: String,
    generation: u64,
    fence: String,
}

fn scratch_row(
    row: &rusqlite::Row<'_>,
    task_id: &str,
) -> rusqlite::Result<Option<ExportScratchRecord>> {
    Ok(
        optional_json::<ScratchRegistration>(row, 0)?.map(|record| ExportScratchRecord {
            key: record.key,
            path_sha256: record.path_sha256,
            owner: TaskFence {
                task_id: task_id.into(),
                owner_id: record.owner_id,
                generation: record.generation,
                fence: record.fence,
            },
        }),
    )
}

/// One attempt to clean an exact scratch registration after publication commits.
pub struct ExportCleanupPermit {
    registration: PublishedExportScratch,
    used: AtomicBool,
}

impl ExportCleanupPermit {
    pub fn registration(&self) -> &PublishedExportScratch {
        &self.registration
    }

    pub fn consume(&self, export_id: &str, key: &str, owner: &TaskFence) -> TaskResult<()> {
        let record = &self.registration.scratch;
        if self.registration.export_id != export_id || record.key != key || record.owner != *owner {
            return Err(invalid("export cleanup registration does not match"));
        }
        self.used
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ())
            .map_err(|_| invalid("export cleanup permit was already used"))
    }
}

/// Database evidence for a restart sweep. The host must still prove filesystem ownership.
pub struct PublishedExportScratch {
    pub export_id: String,
    pub scratch: ExportScratchRecord,
}

pub struct ExportExecutionState {
    pub receipt: ExportReceipt,
    pub scratch: Option<ExportScratchRecord>,
    pub checkpoint: Option<Checkpoint>,
}

pub enum ExportFileResult {
    Verified(CheckedExportItem),
    Failed {
        kind: String,
        error: TaskError,
    },
    PublicationFailed {
        item: CheckedExportItem,
        error: TaskError,
    },
}

pub enum ExportIntentResolution {
    Published,
    Absent(TaskError),
    Conflict(TaskError),
}

enum CleanupAdmission<'a> {
    Disabled,
    Registered,
    Export(&'a str),
}

impl LiveclipStore {
    pub fn export_execution_state(
        &self,
        identity: &TaskFence,
        project_id: &str,
        now: i64,
    ) -> TaskResult<ExportExecutionState> {
        self.read(|tx| {
            validate_fence(tx, identity, now)?;
            let (scratch, checkpoint) = tx
                .query_row(
                    "SELECT e.scratch_json,t.checkpoint_json FROM live_export e
                 JOIN live_task t USING(task_id) JOIN live_review r USING(review_id)
                 WHERE e.task_id=?1 AND r.project_id=?2",
                    (&identity.task_id, project_id),
                    |r| Ok((scratch_row(r, &identity.task_id)?, optional_json(r, 1)?)),
                )
                .optional()?
                .ok_or_else(|| missing("project export reservation"))?;
            Ok(ExportExecutionState {
                receipt: export_receipt(tx, &identity.task_id)?,
                scratch,
                checkpoint,
            })
        })
    }

    /// Initialize all items for the current attempt with the exclusive scratch guard held.
    pub fn begin_export_attempt(
        &self,
        identity: &TaskFence,
        scratch: &ExportScratchRecord,
        resume: bool,
        now: i64,
    ) -> TaskResult<()> {
        require_hash(&scratch.path_sha256)?;
        if scratch.owner != *identity || !valid_export_scratch_key(&scratch.key) {
            return Err(invalid("invalid private export directory registration"));
        }
        self.write(|tx| {
            validate_fence(tx, identity, now)?;
            let receipt = unpublished_export(tx, &identity.task_id)?;
            let prior: Option<ExportScratchRecord> = tx.query_row(
                "SELECT scratch_json FROM live_export WHERE export_id=?1",
                [&receipt.export_id],
                |r| scratch_row(r, &identity.task_id),
            )?;
            let same = prior.is_some_and(|prior| {
                prior.key == scratch.key && prior.path_sha256 == scratch.path_sha256
            });
            if resume != same {
                return Err(invalid(
                    "private export directory registration does not match",
                ));
            }
            tx.execute(
                "UPDATE live_export SET state='generating',scratch_json=?2 WHERE export_id=?1",
                (
                    &receipt.export_id,
                    json(&ScratchRegistration {
                        key: scratch.key.clone(),
                        path_sha256: scratch.path_sha256.clone(),
                        owner_id: identity.owner_id.clone(),
                        generation: identity.generation,
                        fence: identity.fence.clone(),
                    })?,
                ),
            )?;
            if !resume {
                clear_checkpoint(tx, &identity.task_id)?;
            }
            replace_export_items(tx, &receipt.export_id, &[])?;
            append_event(tx, &identity.task_id, "export_attempt", &Value::Null, now)
        })
    }

    pub fn export_intent(&self, task_id: &str) -> TaskResult<Option<FileIntent>> {
        self.read(|tx| {
            Ok(tx
                .query_row(
                    "SELECT intent_id,task_id,owner_id,generation,fence,publication_json,state
                 FROM live_file_intent WHERE task_id=?1 AND kind='export_directory'",
                    [task_id],
                    intent_row,
                )
                .optional()?)
        })
    }

    /// Replace the attempt's item ledger and finish in the same IMMEDIATE transaction.
    pub fn complete_unpublished_export(
        &self,
        identity: &TaskFence,
        items: &[ExportFileResult],
        completion: WorkCompletion,
        error: Option<&TaskError>,
        keep_checkpoint: bool,
        now: i64,
    ) -> TaskResult<TaskView> {
        if matches!(completion, WorkCompletion::Succeeded) {
            return Err(invalid("export success requires a published intent"));
        }
        self.write(|tx| {
            validate_fence(tx, identity, now)?;
            let receipt = unpublished_export(tx, &identity.task_id)?;
            replace_export_items(tx, &receipt.export_id, items)?;
            if !keep_checkpoint {
                clear_checkpoint(tx, &identity.task_id)?;
            }
            finish_task(tx, identity, completion, error, now)
        })
    }

    /// Preserve the original publication and make it eligible for guarded reconciliation.
    pub fn defer_export_intent(
        &self,
        identity: &TaskFence,
        intent_id: &str,
        error: &TaskError,
        now: i64,
    ) -> TaskResult<()> {
        self.write(|tx| {
            validate_fence(tx, identity, now)?;
            lock_export_intent(tx, identity, intent_id)?;
            tx.execute(
                "UPDATE live_task SET state='recovering',
                 error_json=?3,updated_at_ms=max(updated_at_ms,?2),revision=revision+1 WHERE task_id=?1",
                params![identity.task_id, now, json(error)?],
            )?;
            append_event(tx, &identity.task_id, "publication_recovery", &Value::Null, now)
        })
    }

    /// Complete the intent, export, items and task together. Expired owners require host
    /// reclamation proof before calling this method, in addition to the destination guard.
    pub fn settle_export_intent(
        &self,
        identity: &TaskFence,
        intent_id: &str,
        resolution: &ExportIntentResolution,
        expired: bool,
        now: i64,
    ) -> TaskResult<ExportReceipt> {
        self.settle_export_intent_inner(
            identity,
            intent_id,
            resolution,
            expired,
            now,
            CleanupAdmission::Disabled,
        )
        .map(|(receipt, _)| receipt)
    }

    pub fn settle_export_intent_with_cleanup(
        &self,
        identity: &TaskFence,
        intent_id: &str,
        resolution: &ExportIntentResolution,
        expired: bool,
        now: i64,
    ) -> TaskResult<(ExportReceipt, Option<ExportCleanupPermit>)> {
        self.settle_export_intent_inner(
            identity,
            intent_id,
            resolution,
            expired,
            now,
            CleanupAdmission::Registered,
        )
    }

    /// Atomically checks the expected export and settles its intent before issuing a permit.
    pub fn settle_export_intent_with_cleanup_for(
        &self,
        identity: &TaskFence,
        intent_id: &str,
        export_id: &str,
        resolution: &ExportIntentResolution,
        expired: bool,
        now: i64,
    ) -> TaskResult<(ExportReceipt, Option<ExportCleanupPermit>)> {
        self.settle_export_intent_inner(
            identity,
            intent_id,
            resolution,
            expired,
            now,
            CleanupAdmission::Export(export_id),
        )
    }

    /// Records only the closed error code. A later sweep reopens the retained Published
    /// registration to retry cleanup under the filesystem ownership checks.
    pub fn record_export_cleanup_failure(
        &self,
        identity: &TaskFence,
        export_id: &str,
        code: ErrorCode,
        now: i64,
    ) -> TaskResult<()> {
        self.write(|tx| {
            let record = published_export_scratch(tx, &identity.task_id)?
                .ok_or_else(|| missing("published export scratch registration"))?;
            if record.scratch.owner != *identity {
                return Err(failure(
                    ErrorCode::StaleFence,
                    "export cleanup owner differs",
                ));
            }
            if record.export_id != export_id {
                return Err(invalid("export cleanup registration does not match"));
            }
            append_event(
                tx,
                &identity.task_id,
                "export_scratch_cleanup_deferred",
                &event_json!({"code": code, "retry_pending": true}),
                now,
            )
        })
    }

    fn settle_export_intent_inner(
        &self,
        identity: &TaskFence,
        intent_id: &str,
        resolution: &ExportIntentResolution,
        expired: bool,
        now: i64,
        cleanup: CleanupAdmission<'_>,
    ) -> TaskResult<(ExportReceipt, Option<ExportCleanupPermit>)> {
        self.write(|tx| {
            if expired {
                if current_lease(tx, identity)?.lease_until_ms > now
                    && task(tx, &identity.task_id)?.state != TaskState::Recovering
                {
                    return Err(failure(
                        ErrorCode::WriterUnverified,
                        "export owner is still active",
                    ));
                }
            } else {
                validate_fence(tx, identity, now)?;
            }
            lock_export_intent(tx, identity, intent_id)?;
            if let CleanupAdmission::Export(export_id) = cleanup
                && export_receipt(tx, &identity.task_id)?.export_id != export_id
            {
                return Err(invalid("export cleanup registration does not match"));
            }
            let (state, terminal, error) = match resolution {
                ExportIntentResolution::Published => {
                    (IntentState::Published, TaskState::Succeeded, None)
                }
                ExportIntentResolution::Absent(error) => {
                    (IntentState::Partial, TaskState::Failed, Some(error))
                }
                ExportIntentResolution::Conflict(error) => {
                    (IntentState::Conflict, TaskState::Failed, Some(error))
                }
            };
            finalize(tx, identity, intent_id, state, now)?;
            if let Some(error) = error {
                tx.execute(
                    "UPDATE live_export_item SET error_json=?2
                     WHERE export_id=(SELECT export_id FROM live_export WHERE task_id=?1)",
                    (&identity.task_id, json(error)?),
                )?;
            }
            clear_checkpoint(tx, &identity.task_id)?;
            write_completion(tx, &identity.task_id, terminal, error, None, false, now)?;
            let receipt = export_receipt(tx, &identity.task_id)?;
            let permit = if !matches!(cleanup, CleanupAdmission::Disabled)
                && state == IntentState::Published
            {
                published_export_scratch(tx, &identity.task_id)?.map(|registration| {
                    ExportCleanupPermit {
                        registration,
                        used: AtomicBool::new(false),
                    }
                })
            } else {
                None
            };
            Ok((receipt, permit))
        })
    }

    pub fn published_export_scratch(
        &self,
        task_id: &str,
    ) -> TaskResult<Option<PublishedExportScratch>> {
        self.read(|tx| published_export_scratch(tx, task_id))
    }
}

fn published_export_scratch(
    db: &Connection,
    task_id: &str,
) -> TaskResult<Option<PublishedExportScratch>> {
    Ok(db
        .query_row(
            "SELECT e.scratch_json,e.export_id,i.owner_id,i.generation,i.fence
             FROM live_export e JOIN live_file_intent i USING(task_id)
             JOIN live_task t USING(task_id)
             WHERE e.task_id=?1 AND e.state='published' AND t.state='succeeded' AND i.kind='export_directory'
             AND i.state='published'
             AND NOT EXISTS (
                 SELECT 1 FROM live_file_intent WHERE task_id=?1 AND state='prepared'
             )",
            [task_id],
            |row| {
                let Some(scratch) = scratch_row(row, task_id)? else {
                    return Ok(None);
                };
                let owner: String = row.get(2)?;
                let generation: u64 = row.get(3)?;
                let fence: String = row.get(4)?;
                if scratch.owner.owner_id != owner
                    || scratch.owner.generation != generation
                    || scratch.owner.fence != fence
                {
                    return Ok(None);
                }
                Ok(Some(PublishedExportScratch {
                    export_id: row.get(1)?,
                    scratch,
                }))
            },
        )
        .optional()?
        .flatten())
}

/// A scratch key is a host-issued token, never an absolute or relative path.
pub fn valid_export_scratch_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn unpublished_export(db: &Connection, task_id: &str) -> TaskResult<ExportReceipt> {
    let receipt = export_receipt(db, task_id)?;
    if !matches!(receipt.state.as_str(), "reserved" | "generating")
        || db.query_row(
            "SELECT EXISTS(SELECT 1 FROM live_file_intent WHERE task_id=?1 AND kind='export_directory')",
            [task_id], |r| r.get::<_, bool>(0),
        )?
    {
        return Err(failure(ErrorCode::PublicationConflict, "export already has a publication result or intent"));
    }
    Ok(receipt)
}

fn lock_export_intent(db: &Connection, identity: &TaskFence, intent_id: &str) -> TaskResult<()> {
    let changed = db.execute(
        "UPDATE live_file_intent SET export_identity_required=1 WHERE intent_id=?1 AND task_id=?2
         AND owner_id=?3 AND generation=?4 AND fence=?5 AND kind='export_directory' AND state='prepared'",
        params![intent_id, identity.task_id, identity.owner_id, identity.generation, identity.fence],
    )?;
    if changed != 1 {
        return Err(failure(
            ErrorCode::StaleFence,
            "prepared export intent no longer belongs to this run",
        ));
    }
    Ok(())
}

fn clear_checkpoint(db: &Connection, task_id: &str) -> TaskResult<()> {
    db.execute(
        "UPDATE live_task SET checkpoint_json=NULL WHERE task_id=?1",
        [task_id],
    )?;
    Ok(())
}

pub(crate) fn replace_export_items(
    db: &Connection,
    export_id: &str,
    results: &[ExportFileResult],
) -> TaskResult<()> {
    let mut items = [None; ARTIFACTS.len()];
    for result in results {
        let kind = match result {
            ExportFileResult::Verified(item) | ExportFileResult::PublicationFailed { item, .. } => {
                &item.kind
            }
            ExportFileResult::Failed { kind, .. } => kind,
        };
        let index = ARTIFACTS
            .iter()
            .position(|(expected, _)| expected == kind)
            .ok_or_else(|| invalid("unexpected export artifact kind"))?;
        if items[index].replace(result).is_some() {
            return Err(invalid("duplicate export artifact kind"));
        }
    }
    db.execute(
        "DELETE FROM live_export_item WHERE export_id=?1",
        [export_id],
    )?;
    for (index, ((kind, path), result)) in ARTIFACTS.into_iter().zip(items).enumerate() {
        let (state, sha, bytes, verification, error) = match result {
            Some(
                result @ (ExportFileResult::Verified(item)
                | ExportFileResult::PublicationFailed { item, .. }),
            ) => {
                if item.relative_path != path {
                    return Err(invalid("unexpected export artifact name"));
                }
                require_hash(&item.sha256)?;
                let error = match result {
                    ExportFileResult::PublicationFailed { error, .. } => Some(json(error)?),
                    _ => None,
                };
                let state = if error.is_some() {
                    "failed"
                } else {
                    "verified"
                };
                (
                    state,
                    Some(&item.sha256),
                    Some(item.file_bytes),
                    Some(json(&item.verification)?),
                    error,
                )
            }
            Some(ExportFileResult::Failed { error, .. }) => {
                ("failed", None, None, None, Some(json(error)?))
            }
            None => ("pending", None, None, None, None),
        };
        db.execute(
            "INSERT INTO live_export_item(export_id,item_no,relative_path,kind,state,content_sha256,
             file_bytes,verification_json,error_json) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![export_id, index, path, kind, state, sha, bytes, verification, error],
        )?;
    }
    Ok(())
}

pub(crate) fn require_export_intent_admission(
    db: &Connection,
    identity: &TaskFence,
) -> TaskResult<()> {
    if task(db, &identity.task_id)?.cancel_requested {
        return Err(failure(
            ErrorCode::Cancelled,
            "export cancelled before publication",
        ));
    }
    Ok(())
}
