use crate::{db::*, queue::missing, *};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskFilter {
    pub state: Option<TaskState>,
    pub kind: Option<TaskKind>,
    pub limit: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskListItem {
    pub task_id: String,
    pub kind: TaskKind,
    pub state: TaskState,
    pub revision: u64,
    pub retry_at_ms: Option<i64>,
    pub cancel_requested: bool,
    pub error: Option<TaskError>,
    pub recovery_blocked: Option<ErrorCode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskPage {
    pub items: Vec<TaskListItem>,
    pub next_after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewDetails {
    pub review_id: String,
    pub revision: u64,
    pub plan_version: u64,
    pub state: String,
    pub task_id: Option<String>,
    pub project_id: String,
    pub media_id: String,
    pub transcript_id: String,
    pub rule_version_id: String,
    pub plan: Value,
    pub evidence_segment_ids: Vec<String>,
    pub undo_revisions: Vec<u64>,
    pub history: Vec<ReviewHistoryItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewHistoryItem {
    pub revision: u64,
    pub plan_version: u64,
    pub plan_sha256: String,
    pub action: String,
    pub operator_id: String,
    pub decided_at_ms: i64,
    pub evidence_segment_ids: Vec<String>,
    pub reason: String,
    pub undo_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectWork {
    pub items: Vec<ProjectWorkItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectWorkItem {
    pub media_id: String,
    pub display_name: String,
    pub linked: bool,
    pub transcript_id: Option<String>,
    pub transcript_revision: Option<u64>,
    pub transcript_state: Option<String>,
    pub transcribe_task_id: Option<String>,
    pub transcribe_task_state: Option<TaskState>,
    pub rules_task_id: Option<String>,
    pub rules_task_state: Option<TaskState>,
    pub review_id: Option<String>,
    pub review_revision: Option<u64>,
    pub review_state: Option<String>,
    pub exports: Vec<ProjectExportStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectExportStatus {
    pub export_id: String,
    pub task_id: String,
    pub review_revision: u64,
    pub state: String,
    pub task_state: TaskState,
}

impl LiveclipStore {
    pub fn tasks(&self, filter: &TaskFilter, after: Option<&str>) -> TaskResult<TaskPage> {
        if !(1..=1000).contains(&filter.limit) {
            return Err(invalid("invalid task page limit"));
        }
        if let Some(after) = after {
            required_id(after)?;
        }
        let kind = filter.kind.map(enum_sql).transpose()?;
        let state = filter.state.map(enum_sql).transpose()?;
        self.read(|tx| {
            let mut stmt = tx.prepare(
                "SELECT task_id,kind,state,revision,retry_at_ms,cancel_requested,error_json,
                    kind='recording' AND NOT EXISTS (
                        SELECT 1 FROM live_broadcast_queue b JOIN live_recording r USING(room_id,broadcast_id)
                        WHERE b.task_id=t.task_id
                    )
                 FROM live_task t WHERE task_id>?1
                    AND (?2 IS NULL OR kind=?2) AND (?3 IS NULL OR state=?3)
                 ORDER BY task_id LIMIT ?4",
            )?;
            let mut items = stmt.query_map(
                params![after.unwrap_or(""),kind,state,filter.limit+1], task_list_row,
            )?.collect::<Result<Vec<_>,_>>()?;
            let next_after = if items.len() > filter.limit as usize {
                items.pop();
                items.last().map(|item| item.task_id.clone())
            } else {
                None
            };
            Ok(TaskPage { items, next_after })
        })
    }

    pub fn review_details(&self, review_id: &str) -> TaskResult<ReviewDetails> {
        self.read(|tx| {
            let mut details = tx.query_row(
                "SELECT r.revision,r.plan_version,r.state,r.source_task_id,r.project_id,r.media_id,
                        r.transcript_id,r.rule_version_id,h.plan_json,h.evidence_json
                 FROM live_review r JOIN live_review_event h USING(review_id,revision) WHERE r.review_id=?1",
                [review_id],
                |row| Ok(ReviewDetails {
                    review_id: review_id.into(), revision: row.get(0)?, plan_version: row.get(1)?,
                    state: row.get(2)?, task_id: row.get(3)?, project_id: row.get(4)?,
                    media_id: row.get(5)?, transcript_id: row.get(6)?, rule_version_id: row.get(7)?,
                    plan: from_json(row, 8)?, evidence_segment_ids: from_json(row, 9)?,
                    undo_revisions: Vec::new(), history: Vec::new(),
                }),
            ).optional()?.ok_or_else(|| missing("review"))?;
            details.plan = public_plan(&details.plan);
            let mut stmt = tx.prepare(
                "SELECT revision,plan_version,plan_sha256,action,operator_id,decided_at_ms,
                        evidence_json,reason,undo_revision
                 FROM live_review_event WHERE review_id=?1 ORDER BY revision",
            )?;
            details.history = stmt.query_map([review_id], |row| Ok(ReviewHistoryItem {
                revision: row.get(0)?, plan_version: row.get(1)?, plan_sha256: row.get(2)?,
                action: row.get(3)?, operator_id: row.get(4)?, decided_at_ms: row.get(5)?,
                evidence_segment_ids: from_json(row, 6)?, reason: row.get(7)?, undo_revision: row.get(8)?,
            }))?.collect::<Result<Vec<_>,_>>()?;
            details.undo_revisions = details.history.iter().map(|entry| entry.revision)
                .filter(|revision| *revision < details.revision).collect();
            Ok(details)
        })
    }

    pub fn project_work(&self, project_id: &str) -> TaskResult<ProjectWork> {
        self.read(|tx| {
            if !tx.query_row("SELECT EXISTS(SELECT 1 FROM live_project WHERE project_id=?1)",
                [project_id], |row| row.get::<_,bool>(0))? {
                return Err(missing("project"));
            }
            let mut stmt = tx.prepare(
                "SELECT p.media_id,m.display_name,p.state='linked',t.transcript_id,t.revision,t.state,
                        r.review_id,r.revision,r.state,r.source_task_id,r.rule_version_id
                 FROM live_project_media p JOIN live_media m USING(media_id)
                 LEFT JOIN live_review r USING(project_id,media_id)
                 LEFT JOIN live_transcript t ON t.transcript_id=coalesce(r.transcript_id, (
                     SELECT transcript_id FROM live_transcript WHERE media_id=p.media_id
                     ORDER BY (state='complete') DESC,revision DESC,transcript_id DESC LIMIT 1
                 ))
                 WHERE p.project_id=?1 ORDER BY p.media_id,r.review_id",
            )?;
            let mut rows = stmt.query([project_id])?;
            let mut items = Vec::new();
            while let Some(row) = rows.next()? {
                items.push(project_item(tx, row)?);
            }
            Ok(ProjectWork { items })
        })
    }
}

fn task_list_row(row: &Row<'_>) -> rusqlite::Result<TaskListItem> {
    let error: Option<TaskError> = optional_json(row, 6)?;
    Ok(TaskListItem {
        task_id: row.get(0)?,
        kind: sql_enum(row, 1)?,
        state: sql_enum(row, 2)?,
        revision: row.get(3)?,
        retry_at_ms: row.get(4)?,
        cancel_requested: row.get(5)?,
        error: error.map(|error| TaskError {
            message: "LiveClip task error".into(),
            ..error
        }),
        recovery_blocked: row
            .get::<_, bool>(7)?
            .then_some(ErrorCode::InsufficientEvidence),
    })
}

// Only the editable page contract crosses this boundary. The approved-plan API retains the
// original settings and canonical hash for the export adapter.
fn public_plan(plan: &Value) -> Value {
    let segments: Vec<_> = plan["segments"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|segment| {
            json!({
                "media_id": segment["media_id"].as_str(),
                "media_sha256": segment["media_sha256"].as_str(),
                "source": {
                    "start_ms": segment["source"]["start_ms"].as_u64(),
                    "end_ms": segment["source"]["end_ms"].as_u64()
                }
            })
        })
        .collect();
    let mut settings = Map::new();
    for (key, supported) in [
        ("aspect", ["original", "9:16", "16:9"].as_slice()),
        ("subtitles", ["srt", "basic"].as_slice()),
    ] {
        if let Some(value) = plan["settings"][key]
            .as_str()
            .filter(|value| supported.contains(value))
        {
            settings.insert(key.into(), json!(value));
        }
    }
    json!({"version":plan["version"].as_u64(), "segments":segments, "settings":settings})
}

fn project_item(db: &Connection, row: &Row<'_>) -> TaskResult<ProjectWorkItem> {
    let media_id: String = row.get(0)?;
    let transcript_id: Option<String> = row.get(3)?;
    let review_id: Option<String> = row.get(6)?;
    let source_task_id: Option<String> = row.get(9)?;
    let rule_version_id: Option<String> = row.get(10)?;
    let transcribe = db.query_row(
        "SELECT task_id,state FROM live_task WHERE kind='transcribe'
         AND json_extract(input_json,'$.media_id')=?1 ORDER BY created_at_ms DESC,task_id DESC LIMIT 1",
        [&media_id], work_task,
    ).optional()?;
    let rules = db
        .query_row(
            "SELECT task_id,state FROM live_task WHERE kind='rules' AND (
            (?1 IS NOT NULL AND task_id=?1) OR
            (?1 IS NULL AND json_extract(input_json,'$.media_id')=?2
             AND (?3 IS NULL OR json_extract(input_json,'$.transcript_id')=?3)
             AND (?4 IS NULL OR json_extract(input_json,'$.rule_version_id')=?4))
         ) ORDER BY created_at_ms DESC,task_id DESC LIMIT 1",
            params![source_task_id, media_id, transcript_id, rule_version_id],
            work_task,
        )
        .optional()?;
    let exports = match &review_id {
        Some(id) => project_exports(db, id)?,
        None => Vec::new(),
    };
    let (transcribe_task_id, transcribe_task_state) = transcribe.unzip();
    let (rules_task_id, rules_task_state) = rules.unzip();
    Ok(ProjectWorkItem {
        media_id,
        display_name: row.get(1)?,
        linked: row.get(2)?,
        transcript_id,
        transcript_revision: row.get(4)?,
        transcript_state: row.get(5)?,
        transcribe_task_id,
        transcribe_task_state,
        rules_task_id,
        rules_task_state,
        review_id,
        review_revision: row.get(7)?,
        review_state: row.get(8)?,
        exports,
    })
}

fn work_task(row: &Row<'_>) -> rusqlite::Result<(String, TaskState)> {
    Ok((row.get(0)?, sql_enum(row, 1)?))
}

fn project_exports(db: &Connection, review_id: &str) -> TaskResult<Vec<ProjectExportStatus>> {
    let mut stmt = db.prepare(
        "SELECT e.export_id,e.task_id,e.review_revision,e.state,t.state
         FROM live_export e JOIN live_task t USING(task_id) WHERE e.review_id=?1 ORDER BY e.export_id",
    )?;
    let exports = stmt
        .query_map([review_id], |row| {
            Ok(ProjectExportStatus {
                export_id: row.get(0)?,
                task_id: row.get(1)?,
                review_revision: row.get(2)?,
                state: row.get(3)?,
                task_state: sql_enum(row, 4)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(exports)
}
