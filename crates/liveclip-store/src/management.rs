use crate::{
    db::*,
    events::append_event,
    queue::{missing, submit},
    *,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionRequest {
    pub request_id: String,
    pub expected_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoomSettings {
    pub provider: String,
    pub room_key: String,
    pub display_name: String,
    pub source_ref: String,
    pub media_settings: Value,
    pub route_settings: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorRoom {
    pub room_id: String,
    pub settings: RoomSettings,
    pub armed: bool,
    pub removed: bool,
    pub state: String,
    pub poll_at_ms: Option<i64>,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MonitorChange {
    Create(RoomSettings),
    Update {
        room_id: String,
        settings: RoomSettings,
    },
    SetArmed {
        room_id: String,
        armed: bool,
    },
    Remove {
        room_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectMedia {
    pub media_id: String,
    pub linked: bool,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectView {
    pub project_id: String,
    pub display_name: String,
    pub revision: u64,
    pub media: Vec<ProjectMedia>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaView {
    pub media_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_speech_task_id: Option<String>,
    pub recording_id: Option<String>,
    pub sha256: Option<String>,
    pub file_bytes: Option<u64>,
    pub duration_ms: Option<u64>,
    pub sealed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptView {
    pub transcript_id: String,
    pub media_id: String,
    pub base_transcript_id: Option<String>,
    pub parent_transcript_id: Option<String>,
    pub revision: u64,
    pub source: String,
    pub state: String,
    pub segments: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RulePackVersion {
    pub pack_id: String,
    pub display_name: String,
    pub rule_version_id: String,
    pub version: u64,
    pub sha256: String,
    pub source: String,
    pub canonical_rules: Value,
    pub restored_from_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RulePackChange {
    Create {
        display_name: String,
        rules: Value,
    },
    Import {
        display_name: String,
        rules: Value,
        source: String,
    },
    NewVersion {
        pack_id: String,
        rules: Value,
    },
    Restore {
        pack_id: String,
        rule_version_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportBatchView {
    pub batch_id: String,
    pub task_id: String,
    pub workspace_id: String,
    pub snapshot_sha256: String,
    pub state: String,
}

impl LiveclipStore {
    pub fn rooms(&self, include_removed: bool) -> TaskResult<Vec<MonitorRoom>> {
        self.read(|tx| {
            let mut stmt = tx.prepare(&format!(
                "SELECT {ROOM_COLUMNS} FROM live_monitor
                WHERE ?1 OR COALESCE(json_extract(media_settings_json,'$.removed'),0)=0
                ORDER BY display_name,room_id"
            ))?;
            Ok(stmt
                .query_map([include_removed], room_row)?
                .collect::<Result<Vec<_>, _>>()?)
        })
    }

    pub fn mutate_room(
        &self,
        command: &RevisionRequest,
        change: &MonitorChange,
        now: i64,
    ) -> TaskResult<MonitorRoom> {
        self.write(|tx| mutation(tx,command,TaskKind::Monitor,"room_change",change,now,|| {
            let id = match change {
                MonitorChange::Create(settings) => {
                    expect_revision(command, 0)?;
                    check_room_settings(settings)?;
                    let id=random_id(tx)?;
                    tx.execute("INSERT INTO live_monitor(room_id,provider,room_key,display_name,source_ref,armed,state,
                        media_settings_json,route_settings_json) VALUES(?1,?2,?3,?4,?5,0,'paused',?6,?7)",
                        params![id,settings.provider,settings.room_key,settings.display_name,settings.source_ref,
                            json(&json!({"settings":settings.media_settings,"removed":false}))?,json(&settings.route_settings)?])?;
                    id
                }
                MonitorChange::Update { room_id, settings } => {
                    check_room_settings(settings)?;
                    let previous=room(tx,room_id)?;
                    expect_revision(command,previous.revision)?;
                    if previous.settings.provider!=settings.provider || previous.settings.room_key!=settings.room_key {
                        return Err(invalid("room identity is stable; create a new room to change it"));
                    }
                    tx.execute("UPDATE live_monitor SET display_name=?2,source_ref=?3,
                        media_settings_json=json_set(media_settings_json,'$.settings',json(?4)),
                        route_settings_json=?5,revision=?6 WHERE room_id=?1",
                        params![room_id,settings.display_name,settings.source_ref,json(&settings.media_settings)?,
                            json(&settings.route_settings)?,next_counter(previous.revision)?])?;
                    room_id.clone()
                }
                MonitorChange::SetArmed { room_id, armed } => {
                    let previous=room(tx,room_id)?;
                    expect_revision(command,previous.revision)?;
                    if previous.removed { return Err(missing("room")); }
                    tx.execute("UPDATE live_monitor SET armed=?2,state=?3,poll_at_ms=?4,revision=?5 WHERE room_id=?1",
                        params![room_id,armed,if *armed {"monitoring"} else {"paused"},armed.then_some(now),next_counter(previous.revision)?])?;
                    room_id.clone()
                }
                MonitorChange::Remove { room_id } => {
                    let previous=room(tx,room_id)?;
                    expect_revision(command,previous.revision)?;
                    tx.execute("UPDATE live_monitor SET armed=0,state='paused',poll_at_ms=NULL,
                        media_settings_json=json_set(media_settings_json,'$.removed',1),revision=?2 WHERE room_id=?1",
                        params![room_id,next_counter(previous.revision)?])?;
                    room_id.clone()
                }
            };
            room(tx,&id)
        }))
    }

    pub fn media(&self, limit: u32, after_id: Option<&str>) -> TaskResult<Vec<MediaView>> {
        if !(1..=1000).contains(&limit) {
            return Err(invalid("invalid media page limit"));
        }
        self.read(|tx| {
            let mut stmt=tx.prepare("WITH active AS (
                    SELECT json_extract(input_json,'$.media_id') AS id, task_id,
                           row_number() OVER (PARTITION BY json_extract(input_json,'$.media_id')
                             ORDER BY CASE state WHEN 'running' THEN 0 WHEN 'queued' THEN 1 ELSE 2 END,
                                      created_at_ms DESC,task_id) AS ordinal
                    FROM live_task WHERE kind='transcribe' AND state IN ('queued','running','recovering','stopping'))
                SELECT media_id,recording_id,content_sha256,file_bytes,duration_ms,seal_state='sealed',display_name,streams_json,a.task_id
                FROM live_media LEFT JOIN active a ON a.id=media_id AND a.ordinal=1
                WHERE media_id>?1 ORDER BY media_id LIMIT ?2")?;
            Ok(stmt.query_map(params![after_id.unwrap_or(""),limit],|r| Ok(MediaView{
                media_id:r.get(0)?,recording_id:r.get(1)?,sha256:r.get(2)?,file_bytes:r.get(3)?,
                duration_ms:r.get(4)?,sealed:r.get(5)?,
                display_name:r.get::<_,Option<String>>(6)?.filter(|s| crate::host_media::valid_display_name(s)),
                resolution:r.get::<_,Option<String>>(7)?.as_deref().and_then(crate::host_media::video_size).map(|(w,h)|format!("{w}×{h}")),
                active_speech_task_id:r.get(8)?,
            }))?.collect::<Result<Vec<_>,_>>()?)
        })
    }

    pub fn open_project(&self, project_id: &str) -> TaskResult<ProjectView> {
        self.read(|tx| project(tx, project_id))
    }

    pub fn projects(&self) -> TaskResult<Vec<ProjectView>> {
        self.read(|tx| {
            let mut stmt = tx.prepare(
                "SELECT project_id FROM live_project ORDER BY updated_at_ms DESC,project_id",
            )?;
            let ids = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            ids.iter().map(|id| project(tx, id)).collect()
        })
    }

    pub fn create_project(
        &self,
        command: &RevisionRequest,
        name: &str,
        media_ids: &[String],
        now: i64,
    ) -> TaskResult<ProjectView> {
        self.write(|tx| mutation(tx,command,TaskKind::Import,"project_create",&(name,media_ids),now,||{
            expect_revision(command,0)?;
            let id=random_id(tx)?;
            tx.execute("INSERT INTO live_project(project_id,display_name,revision,updated_at_ms) VALUES(?1,?2,1,?3)",
                params![id,name,now])?;
            for media_id in media_ids {
                tx.execute("INSERT INTO live_project_media(project_id,media_id,state) VALUES(?1,?2,'linked')",
                    (&id,media_id))?;
            }
            project(tx,&id)
        }))
    }

    /// The adapter verifies the read-only reference and fingerprints it before calling.
    pub fn rebind_project_media(
        &self,
        command: &RevisionRequest,
        binding: &ProjectRebind,
        now: i64,
    ) -> TaskResult<ProjectView> {
        require_hash(&binding.sha256)?;
        required_id(&binding.readonly_ref)?;
        self.write(|tx| {
            mutation(
                tx,
                command,
                TaskKind::Import,
                "project_rebind",
                binding,
                now,
                || apply_project_rebind(tx, command, binding, now),
            )
        })
    }

    pub fn transcripts(&self, media_id: &str) -> TaskResult<Vec<TranscriptView>> {
        self.read(|tx| {
            let mut stmt = tx.prepare(&format!(
                "SELECT {TRANSCRIPT_COLUMNS} FROM live_transcript
                WHERE media_id=?1 ORDER BY COALESCE(base_transcript_id,transcript_id),revision"
            ))?;
            Ok(stmt
                .query_map([media_id], transcript_row)?
                .collect::<Result<Vec<_>, _>>()?)
        })
    }

    pub fn import_srt_track(
        &self,
        command: &RevisionRequest,
        media_id: &str,
        segments: &Value,
        now: i64,
    ) -> TaskResult<TranscriptView> {
        self.import_srt_track_with_offset(command, media_id, segments, None, now)
    }

    pub fn import_srt_track_with_offset(
        &self,
        command: &RevisionRequest,
        media_id: &str,
        segments: &Value,
        offset_ms: Option<i64>,
        now: i64,
    ) -> TaskResult<TranscriptView> {
        // Preserve the idempotency digest of pre-v3 commands without explicit offsets.
        let parameters = match offset_ms {
            Some(offset) => json!([media_id, segments, offset]),
            None => json!([media_id, segments]),
        };
        self.write(|tx| mutation(tx,command,TaskKind::Import,"srt_import",&parameters,now,||{
            crate::publication::require_offset_origin(tx, media_id, offset_ms)?;
            expect_revision(command,0)?;
            validate_transcript_cues(tx, media_id, segments, None)?;
            let id=random_id(tx)?;
            tx.execute("INSERT INTO live_transcript(transcript_id,media_id,kind,revision,source,state,input_json,segments_json,media_offset_ms,completed_order)
                VALUES(?1,?2,'raw',0,'srt','complete','{}',?3,?4,
                    (SELECT high_watermark+1 FROM live_event_clock WHERE singleton=1))",
                params![id,media_id,json(segments)?,offset_ms])?;
            transcript(tx,&id)
        }))
    }

    pub fn edit_transcript(
        &self,
        command: &RevisionRequest,
        base_id: &str,
        segments: &Value,
        now: i64,
    ) -> TaskResult<TranscriptView> {
        self.write(|tx| mutation(tx,command,TaskKind::Transcribe,"transcript_edit",&(base_id,segments),now,||{
            let base=transcript(tx,base_id)?;
            if base.base_transcript_id.is_some() || base.state!="complete" { return Err(invalid("expected completed original track")); }
            let parent = tx.query_row(&format!("SELECT {TRANSCRIPT_COLUMNS} FROM live_transcript
                WHERE transcript_id=?1 OR base_transcript_id=?1 ORDER BY revision DESC LIMIT 1"),
                [base_id],transcript_row)?;
            expect_revision(command,parent.revision)?;
            validate_transcript_cues(tx, &base.media_id, segments, base.segments.as_ref())?;
            let id=random_id(tx)?;
            tx.execute("INSERT INTO live_transcript(transcript_id,media_id,kind,base_transcript_id,parent_transcript_id,
                revision,source,state,input_json,segments_json,media_offset_ms,completed_order)
                VALUES(?1,?2,'revision',?3,?4,?5,'manual','complete','{}',?6,
                    (SELECT media_offset_ms FROM live_transcript WHERE transcript_id=?4),
                    (SELECT high_watermark+1 FROM live_event_clock WHERE singleton=1))",
                params![id,base.media_id,base_id,parent.transcript_id,next_counter(parent.revision)?,json(segments)?])?;
            transcript(tx,&id)
        }))
    }

    pub fn write_rule_version(
        &self,
        command: &RevisionRequest,
        change: &RulePackChange,
        now: i64,
    ) -> TaskResult<RulePackVersion> {
        self.write(|tx| mutation(tx,command,TaskKind::Rules,"rule_version",change,now,||{
            let (pack_id, version, mut rules, source, restored) = match change {
                RulePackChange::Create { display_name,rules } | RulePackChange::Import { display_name,rules,.. } => {
                    expect_revision(command,0)?;
                    let pack_id=random_id(tx)?;
                    tx.execute("INSERT INTO live_rule_pack(pack_id,display_name,revision) VALUES(?1,?2,1)",(&pack_id,display_name))?;
                    let source=match change { RulePackChange::Import { source,.. }=>format!("import:{source}"),_=>"local".into() };
                    (pack_id,1,rules.clone(),source,None)
                }
                RulePackChange::NewVersion { pack_id,rules } => {
                    let version=advance_rule_pack(tx,command,pack_id)?;
                    (pack_id.clone(),version,rules.clone(),"local".into(),None)
                }
                RulePackChange::Restore { pack_id,rule_version_id } => {
                    let restored=rule_version(tx,rule_version_id)?;
                    if restored.pack_id!=*pack_id {return Err(invalid("rule version belongs to a different pack"));}
                    let version=advance_rule_pack(tx,command,pack_id)?;
                    (pack_id.clone(),version,restored.canonical_rules,"restore".into(),Some(rule_version_id.clone()))
                }
            };
            if !rules.is_object() {return Err(invalid("rules must be a JSON object"));}
            rules.sort_all_objects();
            let id=random_id(tx)?;
            tx.execute("INSERT INTO live_rule_version(rule_version_id,pack_id,version,canonical_json,content_sha256,source,restored_from_id,created_at_ms)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![id,pack_id,version,json(&rules)?,canonical_hash(&rules)?,source,restored,now])?;
            rule_version(tx,&id)
        }))
    }

    pub fn rule_versions(&self, pack_id: Option<&str>) -> TaskResult<Vec<RulePackVersion>> {
        self.read(|tx| {
            let mut stmt = tx.prepare(&format!(
                "{RULE_SELECT} WHERE ?1 IS NULL OR v.pack_id=?1 ORDER BY v.pack_id,v.version DESC"
            ))?;
            Ok(stmt
                .query_map([pack_id], rule_row)?
                .collect::<Result<Vec<_>, _>>()?)
        })
    }

    pub fn confirm_import(
        &self,
        request: &TaskSubmission,
        workspace: &str,
        snapshot_sha256: &str,
        now: i64,
    ) -> TaskResult<SubmissionReceipt> {
        required_id(workspace)?;
        require_hash(snapshot_sha256)?;
        if request.kind != TaskKind::Import {
            return Err(invalid("expected import task"));
        }
        self.write(|tx|{
            let receipt=submit(tx,request,now)?;
            if receipt.created {
                tx.execute("INSERT INTO live_import_batch(batch_id,task_id,workspace_id,snapshot_sha256,state,created_at_ms)
                    VALUES(?1,?2,?3,?4,'confirmed',?5)",params![random_id(tx)?,receipt.task_id,workspace,snapshot_sha256,now])?;
            } else if !tx.query_row("SELECT EXISTS(SELECT 1 FROM live_import_batch WHERE task_id=?1 AND workspace_id=?2 AND snapshot_sha256=?3)",
                params![receipt.task_id,workspace,snapshot_sha256],|r|r.get::<_,bool>(0))? {
                return Err(failure(ErrorCode::RequestConflict,"import preview differs"));
            }
            Ok(receipt)
        })
    }

    pub fn import_batch(&self, task_id: &str) -> TaskResult<ImportBatchView> {
        self.read(|tx| tx.query_row("SELECT batch_id,task_id,workspace_id,snapshot_sha256,state FROM live_import_batch WHERE task_id=?1",
            [task_id],|r|Ok(ImportBatchView{batch_id:r.get(0)?,task_id:r.get(1)?,workspace_id:r.get(2)?,
                snapshot_sha256:r.get(3)?,state:r.get(4)?})).optional()?.ok_or_else(||missing("import batch")))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRebind {
    pub project_id: String,
    pub media_id: String,
    pub readonly_ref: String,
    pub sha256: String,
}

pub(crate) fn mutation<T: Serialize + DeserializeOwned, P: Serialize>(
    tx: &Transaction<'_>,
    command: &RevisionRequest,
    kind: TaskKind,
    operation: &str,
    payload: &P,
    now: i64,
    apply: impl FnOnce() -> TaskResult<T>,
) -> TaskResult<T> {
    if command.request_id.starts_with("segment:") {
        return Err(invalid("request ID uses the internal dispatch namespace"));
    }
    let request = TaskSubmission {
        request_id: command.request_id.clone(),
        kind,
        input_version: 1,
        max_attempts: 1,
        input: json!({"operation":operation,"expected_revision":command.expected_revision,"payload":payload}),
    };
    let receipt = submit(tx, &request, now)?;
    if !receipt.created {
        let checkpoint: Option<Checkpoint> = tx
            .query_row(
                "SELECT checkpoint_json FROM live_task WHERE task_id=?1 AND state='succeeded'",
                [&receipt.task_id],
                |r| optional_json(r, 0),
            )
            .optional()?
            .flatten();
        let checkpoint = checkpoint.ok_or_else(|| {
            failure(
                ErrorCode::RequestConflict,
                "command request already occupied",
            )
        })?;
        return Ok(serde_json::from_value(checkpoint.position)?);
    }
    let result = apply()?;
    let checkpoint = Checkpoint {
        version: 1,
        position: serde_json::to_value(&result)?,
    };
    tx.execute("UPDATE live_task SET state='succeeded',checkpoint_json=?2,revision=revision+1 WHERE task_id=?1",
        params![receipt.task_id,json(&checkpoint)?])?;
    append_event(tx, &receipt.task_id, operation, &Value::Null, now)?;
    Ok(result)
}

pub(crate) fn expect_revision(command: &RevisionRequest, current: u64) -> TaskResult<()> {
    if command.expected_revision != current {
        return Err(failure(
            ErrorCode::RevisionConflict,
            "revision changed; reload the current record",
        ));
    }
    Ok(())
}

fn check_room_settings(settings: &RoomSettings) -> TaskResult<()> {
    required_id(&settings.provider)?;
    required_id(&settings.room_key)?;
    required_id(&settings.source_ref)
}

const ROOM_COLUMNS: &str = "room_id,provider,room_key,display_name,source_ref,armed,state,poll_at_ms,revision,media_settings_json,route_settings_json";

pub(crate) fn room(db: &Connection, id: &str) -> TaskResult<MonitorRoom> {
    db.query_row(
        &format!("SELECT {ROOM_COLUMNS} FROM live_monitor WHERE room_id=?1"),
        [id],
        room_row,
    )
    .optional()?
    .ok_or_else(|| missing("room"))
}

fn room_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MonitorRoom> {
    let metadata: Value = from_json(r, 9)?;
    Ok(MonitorRoom {
        room_id: r.get(0)?,
        settings: RoomSettings {
            provider: r.get(1)?,
            room_key: r.get(2)?,
            display_name: r.get(3)?,
            source_ref: r.get(4)?,
            media_settings: metadata
                .get("settings")
                .cloned()
                .unwrap_or(metadata.clone()),
            route_settings: from_json(r, 10)?,
        },
        armed: r.get(5)?,
        state: r.get(6)?,
        poll_at_ms: r.get(7)?,
        revision: r.get(8)?,
        removed: matches!(metadata.get("removed").and_then(Value::as_u64), Some(1)),
    })
}

pub(crate) fn apply_project_rebind(
    tx: &Transaction<'_>,
    command: &RevisionRequest,
    binding: &ProjectRebind,
    now: i64,
) -> TaskResult<ProjectView> {
    let current = project(tx, &binding.project_id)?;
    expect_revision(command, current.revision)?;
    let item = current
        .media
        .iter()
        .find(|item| item.media_id == binding.media_id)
        .ok_or_else(|| missing("project media"))?;
    if item.sha256.as_deref() != Some(&binding.sha256) {
        return Err(failure(
            ErrorCode::VerificationFailed,
            "media fingerprint does not match",
        ));
    }
    tx.execute("UPDATE live_project_media SET state='linked',rebound_readonly_ref=?3 WHERE project_id=?1 AND media_id=?2",
        params![binding.project_id,binding.media_id,binding.readonly_ref])?;
    tx.execute("UPDATE live_project SET revision=?2,updated_at_ms=max(updated_at_ms,?3) WHERE project_id=?1",
        params![binding.project_id,next_counter(current.revision)?,now])?;
    project(tx, &binding.project_id)
}

pub(crate) fn project(db: &Connection, id: &str) -> TaskResult<ProjectView> {
    let (display_name, revision) = db
        .query_row(
            "SELECT display_name,revision FROM live_project WHERE project_id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| missing("project"))?;
    let mut stmt = db.prepare(
        "SELECT p.media_id,p.state='linked',m.content_sha256 FROM live_project_media p
        JOIN live_media m USING(media_id) WHERE p.project_id=?1 ORDER BY p.media_id",
    )?;
    let media = stmt
        .query_map([id], |r| {
            Ok(ProjectMedia {
                media_id: r.get(0)?,
                linked: r.get(1)?,
                sha256: r.get(2)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ProjectView {
        project_id: id.into(),
        display_name,
        revision,
        media,
    })
}

const TRANSCRIPT_COLUMNS: &str = "transcript_id,media_id,base_transcript_id,parent_transcript_id,revision,source,state,segments_json";

fn transcript(db: &Connection, id: &str) -> TaskResult<TranscriptView> {
    db.query_row(
        &format!("SELECT {TRANSCRIPT_COLUMNS} FROM live_transcript WHERE transcript_id=?1"),
        [id],
        transcript_row,
    )
    .optional()?
    .ok_or_else(|| missing("transcript"))
}

fn transcript_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TranscriptView> {
    Ok(TranscriptView {
        transcript_id: r.get(0)?,
        media_id: r.get(1)?,
        base_transcript_id: r.get(2)?,
        parent_transcript_id: r.get(3)?,
        revision: r.get(4)?,
        source: r.get(5)?,
        state: r.get(6)?,
        segments: optional_json(r, 7)?,
    })
}

const RULE_SELECT:&str="SELECT v.pack_id,p.display_name,v.rule_version_id,v.version,v.content_sha256,v.source,
    v.canonical_json,v.restored_from_id FROM live_rule_version v JOIN live_rule_pack p USING(pack_id)";

fn rule_version(db: &Connection, id: &str) -> TaskResult<RulePackVersion> {
    db.query_row(
        &format!("{RULE_SELECT} WHERE rule_version_id=?1"),
        [id],
        rule_row,
    )
    .optional()?
    .ok_or_else(|| missing("rule version"))
}

fn rule_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RulePackVersion> {
    Ok(RulePackVersion {
        pack_id: r.get(0)?,
        display_name: r.get(1)?,
        rule_version_id: r.get(2)?,
        version: r.get(3)?,
        sha256: r.get(4)?,
        source: r.get(5)?,
        canonical_rules: from_json(r, 6)?,
        restored_from_id: r.get(7)?,
    })
}

fn advance_rule_pack(tx: &Transaction<'_>, command: &RevisionRequest, id: &str) -> TaskResult<u64> {
    let current = tx
        .query_row(
            "SELECT revision FROM live_rule_pack WHERE pack_id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| missing("rule pack"))?;
    expect_revision(command, current)?;
    let version = next_counter(current)?;
    tx.execute(
        "UPDATE live_rule_pack SET revision=?2 WHERE pack_id=?1",
        (id, version),
    )?;
    Ok(version)
}

fn validate_transcript_cues(
    db: &Connection,
    media_id: &str,
    segments: &Value,
    original: Option<&Value>,
) -> TaskResult<()> {
    let duration: u64 = db
        .query_row(
            "SELECT duration_ms FROM live_media WHERE media_id=?1 AND seal_state='sealed'",
            [media_id],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| missing("sealed media"))?;
    let segments = segments
        .as_array()
        .ok_or_else(|| invalid("expected transcript segments"))?;
    let original_ids = original
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|cue| cue["segment_id"].as_str())
        .collect::<std::collections::BTreeSet<_>>();
    let mut ids = std::collections::BTreeSet::new();
    for cue in segments {
        let id = cue["segment_id"]
            .as_str()
            .ok_or_else(|| invalid("missing cue ID"))?;
        required_id(id)?;
        let start = cue["time"]["start_ms"]
            .as_u64()
            .ok_or_else(|| invalid("missing cue start"))?;
        let end = cue["time"]["end_ms"]
            .as_u64()
            .ok_or_else(|| invalid("missing cue end"))?;
        let references = cue["raw_segment_ids"]
            .as_array()
            .ok_or_else(|| invalid("invalid original cue references"))?;
        if !ids.insert(id)
            || start >= end
            || end > duration
            || cue["text"].as_str().is_none()
            || references
                .iter()
                .any(|value| value.as_str().is_none_or(|id| !original_ids.contains(id)))
        {
            return Err(invalid(
                "invalid cue bounds, duplicate identifier or unknown original cue",
            ));
        }
    }
    Ok(())
}
