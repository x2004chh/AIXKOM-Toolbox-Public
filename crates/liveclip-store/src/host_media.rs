use crate::{
    db::*,
    events::append_event,
    management::{apply_project_rebind, mutation},
    queue::{finish_task, missing, submit, task, validate_fence},
    *,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaReferencePurpose {
    Rebind,
    LocalImport,
}

/// Private registry metadata. The native host derives the snapshot path from the reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredMediaReference {
    pub reference: String,
    pub purpose: MediaReferencePurpose,
    pub object_key: String,
    pub sha256: String,
    pub file_bytes: u64,
    pub display_name: String,
    pub expires_at_ms: i64,
    pub consumed_task_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalMediaFormat {
    Mp4,
    Ts,
}

impl LocalMediaFormat {
    pub fn sealed_name(self) -> &'static str {
        match self {
            Self::Mp4 => "sealed.mp4",
            Self::Ts => "sealed.ts",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocalMediaEvidence {
    pub format: LocalMediaFormat,
    pub duration_ms: u64,
    pub streams: Value,
    pub origin: Option<ContainerOrigin>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LocalMediaImportItem {
    pub media_id: String,
    pub reference: RegisteredMediaReference,
    pub evidence: Option<LocalMediaEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LocalMediaImportProgress {
    pub task_id: String,
    pub total: u32,
    pub media_ids: Vec<String>,
}

/// One file in a local import. A selection can contain several files, and
/// its completed items remain usable even if a subsequent item fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalMediaImportRow {
    pub task_id: String,
    pub revision: u64,
    pub ordinal: u32,
    /// Native retry identity only. Only media_id denotes published media.
    pub reserved_media_id: String,
    pub media_id: Option<String>,
    pub display_name: String,
    pub file_bytes: u64,
    pub duration_ms: Option<u64>,
    pub video_size: Option<(u32, u32)>,
    pub created_at_ms: i64,
    pub state: TaskState,
    pub error: Option<TaskError>,
    pub waiting_for_previous: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalImportSelection {
    media_refs: Vec<String>,
}

const REFERENCE_COLUMNS: &str =
    "reference,purpose,object_key,sha256,file_bytes,display_name,expires_at_ms,consumed_task_id";

/// Domain separator and restricted spelling for filesystem-relative reference names.
pub const MEDIA_REFERENCE_PREFIX: &str = "lc-media-";

pub fn valid_registered_media_ref(reference: &str) -> bool {
    reference
        .strip_prefix(MEDIA_REFERENCE_PREFIX)
        .is_some_and(|id| {
            id.len() == 32
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
        })
}

impl LiveclipStore {
    pub fn register_media_reference(&self, entry: &RegisteredMediaReference) -> TaskResult<()> {
        if !valid_registered_media_ref(&entry.reference)
            || entry.file_bytes == 0
            || entry.expires_at_ms < 0
            || entry.consumed_task_id.is_some()
            || !valid_display_name(&entry.display_name)
        {
            return Err(invalid("invalid native media reference"));
        }
        require_hash(&entry.object_key)?;
        require_hash(&entry.sha256)?;
        self.write(|tx| {
            tx.execute(
                "INSERT INTO live_media_reference(reference,purpose,object_key,sha256,file_bytes,display_name,expires_at_ms)
                 VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![entry.reference,enum_sql(entry.purpose)?,entry.object_key,entry.sha256,
                    entry.file_bytes,entry.display_name,entry.expires_at_ms],
            )?;
            Ok(())
        })
    }

    pub fn registered_media_reference(
        &self,
        reference: &str,
    ) -> TaskResult<RegisteredMediaReference> {
        self.read(|db| registered(db, reference))
    }

    /// Only private, already-consumed imports are candidates. Ignore live writers,
    /// expiring picker selections and project bindings. Size alone never proves identity.
    pub fn local_snapshot_candidates(
        &self,
        file_bytes: u64,
    ) -> TaskResult<Vec<RegisteredMediaReference>> {
        self.read(|db| {
            let mut statement = db.prepare(&format!(
                "SELECT {REFERENCE_COLUMNS} FROM live_media_reference r
                 WHERE r.purpose='local_import' AND r.file_bytes=?1 AND EXISTS (
                     SELECT 1 FROM live_local_media_import i JOIN live_task t USING(task_id)
                     WHERE i.reference=r.reference AND i.task_id=r.consumed_task_id
                       AND t.state IN ('failed','succeeded','cancelled'))
                 AND NOT EXISTS (SELECT 1 FROM live_media_reference_cleanup c WHERE c.reference=r.reference)
                 ORDER BY r.expires_at_ms DESC, r.reference"
            ))?;
            Ok(statement.query_map([file_bytes], read_reference)?.collect::<Result<_, _>>()?)
        })
    }

    /// Authenticates that this token is the current binding of this project and medium.
    pub fn registered_project_reference(
        &self,
        project_id: &str,
        media_id: &str,
        reference: &str,
    ) -> TaskResult<Option<RegisteredMediaReference>> {
        self.read(|db| {
            let current = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM live_project_media
                 WHERE project_id=?1 AND media_id=?2 AND rebound_readonly_ref=?3 AND state='linked')",
                (project_id, media_id, reference), |r| r.get::<_,bool>(0),
            )?;
            if !current {
                return Ok(None);
            }
            let entry = registered(db, reference)?;
            if entry.purpose != MediaReferencePurpose::Rebind || entry.consumed_task_id.is_none() {
                return Err(unavailable());
            }
            Ok(Some(entry))
        })
    }

    /// First use requires the pinned snapshot proof. The original request replays its durable receipt.
    pub fn rebind_registered_project_media(
        &self,
        command: &RevisionRequest,
        binding: &ProjectRebind,
        held_object_key: Option<&str>,
        now: i64,
    ) -> TaskResult<ProjectView> {
        require_hash(&binding.sha256)?;
        self.write(|tx| {
            mutation(
                tx,
                command,
                TaskKind::Import,
                "registered_project_rebind",
                binding,
                now,
                || {
                    let reference = registered(tx, &binding.readonly_ref)?;
                    if Some(reference.object_key.as_str()) != held_object_key
                        || reference.sha256 != binding.sha256
                    {
                        return Err(unavailable());
                    }
                    let task_id: String = tx.query_row(
                        "SELECT task_id FROM live_task WHERE request_id=?1",
                        [&command.request_id],
                        |r| r.get(0),
                    )?;
                    consume(
                        tx,
                        &reference.reference,
                        MediaReferencePurpose::Rebind,
                        &task_id,
                        now,
                    )?;
                    apply_project_rebind(tx, command, binding, now)
                },
            )
        })
    }

    pub fn submit_local_media_import(
        &self,
        request: &TaskSubmission,
        now: i64,
    ) -> TaskResult<SubmissionReceipt> {
        if request.kind != TaskKind::Import || request.input_version != 1 {
            return Err(invalid("invalid local media import task"));
        }
        let selection: LocalImportSelection = serde_json::from_value(request.input.clone())?;
        let unique: BTreeSet<_> = selection.media_refs.iter().collect();
        if !(1..=16).contains(&unique.len())
            || unique.len() != selection.media_refs.len()
            || !unique
                .iter()
                .all(|reference| valid_registered_media_ref(reference))
        {
            return Err(invalid("invalid local media selection"));
        }
        self.write(|tx| {
            let receipt = submit(tx, request, now)?;
            if !receipt.created {
                import_progress(tx, &receipt.task_id)?;
                return Ok(receipt);
            }
            for (ordinal, reference) in selection.media_refs.iter().enumerate() {
                consume(tx, reference, MediaReferencePurpose::LocalImport, &receipt.task_id, now)?;
                tx.execute(
                    "INSERT INTO live_local_media_import(task_id,ordinal,reference,media_id) VALUES(?1,?2,?3,?4)",
                    params![receipt.task_id,ordinal,reference,random_id(tx)?],
                )?;
            }
            Ok(receipt)
        })
    }

    pub fn local_media_import_progress(
        &self,
        task_id: &str,
    ) -> TaskResult<LocalMediaImportProgress> {
        self.read(|db| import_progress(db, task_id))
    }

    /// Include dropped files and picker selections, excluding unrelated Import
    /// jobs such as project edits. Keep reserved_media_id out of the UI projection.
    pub fn local_media_import_history(&self) -> TaskResult<Vec<LocalMediaImportRow>> {
        self.read(|db| {
            let mut stmt = db.prepare(
                "SELECT i.task_id,i.ordinal,m.media_id,m.display_name,r.display_name,
                        r.file_bytes,m.duration_ms,t.created_at_ms,t.state,t.error_json,
                        EXISTS (SELECT 1 FROM live_local_media_import prev
                                WHERE prev.task_id=i.task_id AND prev.ordinal<i.ordinal
                                  AND prev.published=0),i.media_id,t.revision,m.streams_json
                 FROM live_local_media_import i
                 JOIN live_task t ON t.task_id=i.task_id
                 JOIN live_media_reference r ON r.reference=i.reference
                     AND r.consumed_task_id=i.task_id AND r.purpose='local_import'
                 LEFT JOIN live_media m ON m.media_id=i.media_id
                     AND i.published=1 AND m.seal_state='sealed'
                 ORDER BY t.created_at_ms DESC,i.task_id DESC,i.ordinal",
            )?;
            let rows = stmt.query_map([], |row| {
                let media_id: Option<String> = row.get(2)?;
                let waiting_for_previous = row.get(10)?;
                let task_state = sql_enum(row, 8)?;
                let state = match task_state {
                    _ if media_id.is_some() => TaskState::Succeeded,
                    TaskState::Running if waiting_for_previous => TaskState::Queued,
                    TaskState::Succeeded => TaskState::Failed,
                    other => other,
                };
                let name: Option<String> = row.get(3)?;
                let display_name = name
                    .filter(|name| valid_display_name(name))
                    .unwrap_or(row.get(4)?);
                let video_size = row
                    .get::<_, Option<String>>(13)?
                    .as_deref()
                    .and_then(video_size);
                Ok(LocalMediaImportRow {
                    task_id: row.get(0)?,
                    revision: row.get(12)?,
                    ordinal: row.get(1)?,
                    reserved_media_id: row.get(11)?,
                    media_id,
                    display_name,
                    file_bytes: row.get(5)?,
                    duration_ms: row.get(6)?,
                    video_size,
                    created_at_ms: row.get(7)?,
                    state,
                    error: if state == TaskState::Failed && !waiting_for_previous {
                        optional_json(row, 9)?
                    } else {
                        None
                    },
                    waiting_for_previous,
                })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    pub fn next_local_media_import(
        &self,
        identity: &TaskFence,
        now: i64,
    ) -> TaskResult<Option<LocalMediaImportItem>> {
        self.read(|db| {
            validate_fence(db, identity, now)?;
            import_progress(db, &identity.task_id)?;
            next_item(db, &identity.task_id)
        })
    }

    /// Commits the metadata before the immutable file is linked to the final name.
    pub fn prepare_local_media_import(
        &self,
        identity: &TaskFence,
        media_id: &str,
        evidence: &LocalMediaEvidence,
        now: i64,
    ) -> TaskResult<()> {
        if evidence.duration_ms == 0
            || evidence.duration_ms > 9_007_199_254_740_991
            || !evidence.streams.is_array()
        {
            return Err(invalid("invalid verified local media"));
        }
        if let Some(origin) = evidence.origin {
            origin.validate(&evidence.streams)?;
        }
        self.write(|tx| {
            validate_fence(tx, identity, now)?;
            if task(tx, &identity.task_id)?.cancel_requested {
                return Err(failure(ErrorCode::Cancelled, "local import cancelled"));
            }
            let item = next_item(tx, &identity.task_id)?
                .filter(|item| item.media_id == media_id).ok_or_else(unavailable)?;
            if let Some(prior) = item.evidence {
                return if prior == *evidence { Ok(()) } else {
                    Err(failure(ErrorCode::RequestConflict, "local media evidence changed"))
                };
            }
            tx.execute("UPDATE live_local_media_import SET evidence_json=?3 WHERE task_id=?1 AND media_id=?2",
                params![identity.task_id,media_id,json(evidence)?])?;
            Ok(())
        })
    }

    /// Called with both source and final handles held after same-file verification.
    pub fn publish_local_media_import(
        &self,
        identity: &TaskFence,
        media_id: &str,
        held_object_key: &str,
        now: i64,
    ) -> TaskResult<LocalMediaImportProgress> {
        self.write(|tx| {
            validate_fence(tx, identity, now)?;
            let item = next_item(tx, &identity.task_id)?
                .filter(|item| item.media_id == media_id && item.reference.object_key == held_object_key)
                .ok_or_else(unavailable)?;
            let evidence = item.evidence.ok_or_else(unavailable)?;
            let origin = evidence.origin.map(|origin| json(&origin)).transpose()?;
            let origin_fields = evidence.origin.map(|o| (o.pts,o.numerator,o.denominator));
            tx.execute(
                "INSERT INTO live_media(media_id,content_sha256,file_bytes,duration_ms,streams_json,
                  first_pts,timebase_num,timebase_den,container_origin_json,seal_state,managed_relative_path,sealed_at_ms,display_name)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,'sealed',?10,?11,?12)",
                params![media_id,item.reference.sha256,item.reference.file_bytes,evidence.duration_ms,
                    json(&evidence.streams)?,origin_fields.map(|o|o.0),origin_fields.map(|o|o.1),
                    origin_fields.map(|o|o.2),origin,local_media_path(&item.reference.reference,evidence.format),
                    now,item.reference.display_name],
            )?;
            tx.execute("UPDATE live_local_media_import SET published=1 WHERE task_id=?1 AND media_id=?2",
                (&identity.task_id,media_id))?;
            append_event(tx, &identity.task_id, "local_media_published", &json!({"media_id":media_id}), now)?;
            let progress = import_progress(tx, &identity.task_id)?;
            let completion = if task(tx, &identity.task_id)?.cancel_requested {
                Some(WorkCompletion::Cancelled)
            } else if progress.media_ids.len() == progress.total as usize {
                Some(WorkCompletion::Succeeded)
            } else { None };
            if let Some(completion) = completion {
                finish_task(tx, identity, completion, None, now)?;
            }
            Ok(progress)
        })
    }
}

pub fn local_media_path(reference: &str, format: LocalMediaFormat) -> String {
    format!("media/{reference}/{}", format.sealed_name())
}

pub(crate) fn video_size(raw: &str) -> Option<(u32, u32)> {
    let streams: serde_json::Value = serde_json::from_str(raw).ok()?;
    let video = streams
        .as_array()?
        .iter()
        .find(|s| s["codec_type"] == "video")?;
    let w = u32::try_from(video["width"].as_u64()?).ok()?;
    let h = u32::try_from(video["height"].as_u64()?).ok()?;
    (w > 0 && h > 0).then_some((w, h))
}

pub(crate) fn valid_display_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= 512
        && !name
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '/' | '\\' | ':'))
}

fn unavailable() -> TaskError {
    failure(
        ErrorCode::VerificationFailed,
        "liveclip_media_reference_unavailable",
    )
}

fn read_reference(row: &Row<'_>) -> rusqlite::Result<RegisteredMediaReference> {
    Ok(RegisteredMediaReference {
        reference: row.get(0)?,
        purpose: sql_enum(row, 1)?,
        object_key: row.get(2)?,
        sha256: row.get(3)?,
        file_bytes: row.get(4)?,
        display_name: row.get(5)?,
        expires_at_ms: row.get(6)?,
        consumed_task_id: row.get(7)?,
    })
}

fn registered(db: &Connection, reference: &str) -> TaskResult<RegisteredMediaReference> {
    if !valid_registered_media_ref(reference) {
        return Err(unavailable());
    }
    db.query_row(
        &format!("SELECT {REFERENCE_COLUMNS} FROM live_media_reference WHERE reference=?1"),
        [reference],
        read_reference,
    )
    .optional()?
    .ok_or_else(unavailable)
}

fn consume(
    db: &Connection,
    reference: &str,
    purpose: MediaReferencePurpose,
    task_id: &str,
    now: i64,
) -> TaskResult<()> {
    let changed = db.execute(
        "UPDATE live_media_reference SET consumed_task_id=?4
         WHERE reference=?1 AND purpose=?2 AND expires_at_ms>?3 AND consumed_task_id IS NULL
           AND NOT EXISTS(SELECT 1 FROM live_media_reference_cleanup c WHERE c.reference=live_media_reference.reference)",
        params![reference, enum_sql(purpose)?, now, task_id],
    )?;
    if changed != 1 {
        return Err(unavailable());
    }
    Ok(())
}

fn import_progress(db: &Connection, task_id: &str) -> TaskResult<LocalMediaImportProgress> {
    let mut stmt = db.prepare(
        "SELECT media_id,published FROM live_local_media_import WHERE task_id=?1 ORDER BY ordinal",
    )?;
    let rows = stmt
        .query_map([task_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    if rows.is_empty() {
        return Err(missing("local media import"));
    }
    Ok(LocalMediaImportProgress {
        task_id: task_id.into(),
        total: rows.len() as u32,
        media_ids: rows
            .into_iter()
            .filter(|(_, published)| *published)
            .map(|(media_id, _)| media_id)
            .collect(),
    })
}

fn next_item(db: &Connection, task_id: &str) -> TaskResult<Option<LocalMediaImportItem>> {
    let row = db
        .query_row(
            "SELECT media_id,reference,evidence_json FROM live_local_media_import
         WHERE task_id=?1 AND published=0 ORDER BY ordinal LIMIT 1",
            [task_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    optional_json(r, 2)?,
                ))
            },
        )
        .optional()?;
    row.map(|(media_id, reference, evidence)| {
        let reference = registered(db, &reference)?;
        if reference.purpose != MediaReferencePurpose::LocalImport
            || reference.consumed_task_id.as_deref() != Some(task_id)
        {
            return Err(unavailable());
        }
        Ok(LocalMediaImportItem {
            media_id,
            reference,
            evidence,
        })
    })
    .transpose()
}
