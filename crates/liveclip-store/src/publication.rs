use crate::{
    db::*,
    events::append_event,
    queue::{current_lease, missing, recording, submit, validate_fence},
    review::export_receipt,
    *,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Exact stream timestamp corresponding to the container's local zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerOrigin {
    pub stream_index: u32,
    pub pts: i64,
    pub numerator: u32,
    pub denominator: u32,
}

impl ContainerOrigin {
    /// Milliseconds truncated toward zero. Use the rational fields for exact comparisons.
    pub fn checked_milliseconds(self) -> Option<i64> {
        let scaled = i128::from(self.pts) * i128::from(self.numerator) * 1000;
        i64::try_from(scaled.checked_div(i128::from(self.denominator))?).ok()
    }

    pub(crate) fn validate(self, streams: &Value) -> TaskResult<()> {
        let matches_stream = streams.as_array().is_some_and(|streams| {
            streams
                .iter()
                .any(|stream| stream["index"].as_u64() == Some(self.stream_index.into()))
        });
        if !matches_stream || self.numerator == 0 || self.checked_milliseconds().is_none() {
            return Err(invalid("invalid container start time evidence"));
        }
        Ok(())
    }
}

pub(crate) fn require_offset_origin(
    db: &Connection,
    media_id: &str,
    offset_ms: Option<i64>,
) -> TaskResult<()> {
    if offset_ms.is_some() && !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM live_media WHERE media_id=?1 AND container_origin_json IS NOT NULL)",
        [media_id], |row| row.get::<_, bool>(0),
    )? {
        return Err(invalid("media offset requires a known container origin"));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SegmentMetadata {
    pub media_id: String,
    pub sha256: String,
    pub file_bytes: u64,
    pub duration_ms: u64,
    pub streams: Value,
    pub first_pts: Option<i64>,
    pub timebase: Option<(u32, u32)>,
    pub source_start_ms: Option<i64>,
    pub source_time_basis: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SegmentPublication {
    pub recording_id: String,
    pub attempt: u64,
    pub segment: u64,
    pub staging_relative_path: String,
    pub destination_relative_path: String,
    pub metadata: SegmentMetadata,
    pub dispatch: Vec<SegmentDispatch>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SegmentDispatch {
    pub lane: String,
    pub rule_version_id: Option<String>,
    pub route_parameters: Value,
    pub downstream: TaskSubmission,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSegmentReceipt {
    pub media_id: String,
    pub downstream: Vec<SubmissionReceipt>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordingWork {
    pub view: RecordingView,
    pub relative_dir: String,
    pub config_version: u64,
    pub route: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckedExportItem {
    pub relative_path: String,
    pub kind: String,
    pub sha256: String,
    pub file_bytes: u64,
    pub verification: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportPublication {
    pub destination_key: String,
    pub staging_key: String,
    pub sha256: String,
    pub file_bytes: u64,
    pub items: Vec<CheckedExportItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "publication", rename_all = "snake_case")]
pub enum Publication {
    Segment(Box<SegmentPublication>),
    Export(ExportPublication),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentState {
    Prepared,
    Published,
    Partial,
    Conflict,
}

#[derive(Clone)]
pub struct FileIntent {
    pub intent_id: String,
    pub identity: TaskFence,
    pub publication: Publication,
    pub state: IntentState,
    pub newly_reserved: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PublicationReceipt {
    Segment(StoredSegmentReceipt),
    Export(ExportReceipt),
    Partial,
    Conflict,
}

/// The scope and owner of a live capture writer, held by its caller.
#[derive(Clone, Copy)]
pub struct CaptureWriterBinding<'a> {
    pub owner: &'a TaskFence,
    pub room_id: &'a str,
    pub broadcast_id: &'a str,
}

pub(crate) fn check_capture_writer(
    tx: &Transaction<'_>,
    identity: &TaskFence,
    binding: CaptureWriterBinding<'_>,
    now: i64,
) -> TaskResult<()> {
    validate_fence(tx, identity, now)?;
    if binding.owner != identity
        || !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM live_broadcast_queue
         WHERE task_id=?1 AND room_id=?2 AND broadcast_id=?3)",
            params![identity.task_id, binding.room_id, binding.broadcast_id],
            |row| row.get::<_, bool>(0),
        )?
    {
        return Err(failure(
            ErrorCode::WriterUnverified,
            "capture writer does not own this scope",
        ));
    }
    Ok(())
}

impl LiveclipStore {
    pub fn recording_work(&self, identity: &TaskFence, now: i64) -> TaskResult<RecordingWork> {
        self.read(|tx| {
            validate_fence(tx, identity, now)?;
            recording_work(tx, &identity.task_id)
        })
    }

    pub fn mark_recording_write(&self, identity: &TaskFence, now: i64) -> TaskResult<()> {
        self.write(|tx|{
            validate_fence(tx,identity,now)?;
            let count=tx.execute("UPDATE live_recording SET last_write_at_ms=max(coalesce(last_write_at_ms,started_at_ms),?2)
                WHERE writer_task_id=?1",params![identity.task_id,now])?;
            if count!=1{return Err(missing("recording"));}
            Ok(())
        })
    }

    pub fn record_gap(&self, identity: &TaskFence, gap: &StoredGap, now: i64) -> TaskResult<()> {
        self.write(|tx| {
            validate_fence(tx, identity, now)?;
            let work = recording_work(tx, &identity.task_id)?;
            let id = random_id(tx)?;
            tx.execute(
                "INSERT INTO live_gap(gap_id,recording_id,observed_at_ms,end_ms,time_basis,reason)
                VALUES(?1,?2,?3,?4,?5,?6)",
                params![
                    id,
                    work.view.recording_id,
                    gap.observed_at_ms,
                    gap.end_ms,
                    gap.time_basis,
                    gap.reason
                ],
            )?;
            append_event(
                tx,
                &identity.task_id,
                "recording_gap",
                &json!({"recording_id":work.view.recording_id}),
                now,
            )
        })
    }

    /// Call with the matching writer guard. The adapter prepares and verifies bytes separately.
    pub fn prepare_intent(
        &self,
        identity: &TaskFence,
        publication: &Publication,
        now: i64,
    ) -> TaskResult<FileIntent> {
        self.prepare_intent_with_origin(identity, publication, None, now)
    }

    /// Returns None for a registered medium whose container origin is unknown.
    pub fn media_container_origin(&self, media_id: &str) -> TaskResult<Option<ContainerOrigin>> {
        self.read(|tx| {
            tx.query_row(
                "SELECT container_origin_json FROM live_media WHERE media_id=?1",
                [media_id],
                |row| optional_json(row, 0),
            )
            .optional()?
            .ok_or_else(|| missing("media"))
        })
    }

    /// Saves origin alongside the intent so successful recovery preserves the evidence.
    pub fn prepare_intent_with_origin(
        &self,
        identity: &TaskFence,
        publication: &Publication,
        origin: Option<ContainerOrigin>,
        now: i64,
    ) -> TaskResult<FileIntent> {
        self.prepare_file_intent(identity, publication, origin, false, now)
    }

    /// The service calls this at the last cancellation/drain boundary under its destination guard.
    pub fn prepare_export_intent(
        &self,
        identity: &TaskFence,
        publication: &ExportPublication,
        now: i64,
    ) -> TaskResult<FileIntent> {
        self.prepare_file_intent(
            identity,
            &Publication::Export(publication.clone()),
            None,
            true,
            now,
        )
    }

    pub fn validate_capture_writer(
        &self,
        identity: &TaskFence,
        writer: CaptureWriterBinding<'_>,
        now: i64,
    ) -> TaskResult<()> {
        self.read(|tx| check_capture_writer(tx, identity, writer, now))
    }

    pub fn prepare_capture_intent_guarded(
        &self,
        identity: &TaskFence,
        segment: &SegmentPublication,
        origin: Option<ContainerOrigin>,
        writer: CaptureWriterBinding<'_>,
        now: i64,
    ) -> TaskResult<FileIntent> {
        self.prepare_file_intent_bound(
            identity,
            &Publication::Segment(Box::new(segment.clone())),
            origin,
            false,
            now,
            (Some(writer), None),
        )
    }

    fn prepare_file_intent(
        &self,
        identity: &TaskFence,
        publication: &Publication,
        origin: Option<ContainerOrigin>,
        require_identity: bool,
        now: i64,
    ) -> TaskResult<FileIntent> {
        self.prepare_file_intent_bound(
            identity,
            publication,
            origin,
            require_identity,
            now,
            (None, None),
        )
    }

    pub fn prepare_capture_intent_projected(
        &self,
        identity: &TaskFence,
        segment: &SegmentPublication,
        origin: ContainerOrigin,
        source: CapturePieceSource,
        writer: Option<CaptureWriterBinding<'_>>,
        now: i64,
    ) -> TaskResult<FileIntent> {
        let projection = CaptureProjection::new(segment, origin, source)?;
        self.prepare_file_intent_bound(
            identity,
            &Publication::Segment(Box::new(segment.clone())),
            Some(origin),
            false,
            now,
            (writer, Some(json(&projection)?)),
        )
    }

    fn prepare_file_intent_bound(
        &self,
        identity: &TaskFence,
        publication: &Publication,
        origin: Option<ContainerOrigin>,
        require_identity: bool,
        now: i64,
        (writer, projection): (Option<CaptureWriterBinding<'_>>, Option<String>),
    ) -> TaskResult<FileIntent> {
        if let Some(origin) = origin {
            let Publication::Segment(segment) = publication else {
                return Err(invalid("container origin requires a segment"));
            };
            origin.validate(&segment.metadata.streams)?;
        }
        let names = intent_names(publication);
        require_hash(names.sha256)?;
        required_id(names.staging)?;
        required_id(names.destination)?;
        self.write(|tx|{
            if let Some(writer) = writer {
                check_capture_writer(tx, identity, writer, now)?;
            } else {
                validate_fence(tx,identity,now)?;
            }
            if require_identity {
                crate::export_execution::require_export_intent_admission(tx, identity)?;
            }
            let previous=tx.query_row(
                "SELECT intent_id,task_id,owner_id,generation,fence,publication_json,state FROM live_file_intent WHERE destination_key=?1",
                [names.destination],intent_row,
            ).optional()?;
            if let Some(previous)=previous{
                let prior_origin: Option<ContainerOrigin> = tx.query_row(
                    "SELECT container_origin_json FROM live_file_intent WHERE intent_id=?1",
                    [&previous.intent_id], |row| optional_json(row, 0),
                )?;
                let structured: bool = tx.query_row(
                    "SELECT export_identity_required FROM live_file_intent WHERE intent_id=?1",
                    [&previous.intent_id], |row| row.get(0),
                )?;
                let prior_projection: Option<String> = tx.query_row(
                    "SELECT capture_projection_json FROM live_file_intent WHERE intent_id=?1",
                    [&previous.intent_id], |row| row.get(0),
                )?;
                if prior_projection == projection && !require_identity && !structured && previous.identity==*identity
                    && previous.publication==*publication && prior_origin==origin
                {
                    return Ok(previous);
                }
                return Err(failure(ErrorCode::PublicationConflict,"publication destination already reserved"));
            }
            match publication{
                Publication::Segment(segment)=>{
                    let work=recording_work(tx,&identity.task_id)?;
                    if work.view.recording_id!=segment.recording_id || work.view.attempt!=segment.attempt
                        || work.view.next_segment!=segment.segment || segment.metadata.file_bytes==0
                    {return Err(invalid("segment does not match active recording position"));}
                    if segment.staging_relative_path==segment.destination_relative_path
                        || !segment.destination_relative_path.starts_with(&format!("{}/",work.relative_dir))
                        || !segment.staging_relative_path.starts_with(&format!("{}/",work.relative_dir))
                    {return Err(invalid("segment paths are outside the recording directory"));}
                }
                Publication::Export(export)=>{
                    let receipt=export_receipt(tx,&identity.task_id)?;
                    if receipt.destination_key!=export.destination_key || export.items.is_empty(){
                        return Err(invalid("export does not match reserved destination"));
                    }
                    tx.execute("UPDATE live_export SET state='generating' WHERE export_id=?1",[&receipt.export_id])?;
                    if require_identity {
                        if export.items.len() != 3 {
                            return Err(invalid("export requires three verified artifacts"));
                        }
                        let results: Vec<_> = export.items.iter().cloned().map(ExportFileResult::Verified).collect();
                        crate::export_execution::replace_export_items(tx, &receipt.export_id, &results)?;
                    } else {
                        tx.execute("DELETE FROM live_export_item WHERE export_id=?1", [&receipt.export_id])?;
                        for (item_no,item) in export.items.iter().enumerate(){
                        required_id(&item.relative_path)?;
                        require_hash(&item.sha256)?;
                        tx.execute("INSERT INTO live_export_item(export_id,item_no,relative_path,kind,state,content_sha256,
                            file_bytes,verification_json) VALUES(?1,?2,?3,?4,'verified',?5,?6,?7)",
                            params![receipt.export_id,item_no,item.relative_path,item.kind,item.sha256,item.file_bytes,json(&item.verification)?])?;
                        }
                    }
                }
            }
            let intent_id=random_id(tx)?;
            tx.execute("INSERT INTO live_file_intent(intent_id,task_id,owner_id,generation,fence,kind,state,staging_key,
                destination_key,expected_sha256,expected_bytes,publication_json,created_at_ms,container_origin_json,export_identity_required,capture_projection_json)
                VALUES(?1,?2,?3,?4,?5,?6,'prepared',?7,?8,?9,?10,?11,?12,?13,?14,?15)",
                params![intent_id,identity.task_id,identity.owner_id,identity.generation,identity.fence,names.kind,
                    names.staging,names.destination,names.sha256,names.bytes,json(publication)?,now,origin.as_ref().map(json).transpose()?,require_identity,projection])?;
            Ok(FileIntent{intent_id,identity:identity.clone(),publication:publication.clone(),state:IntentState::Prepared, newly_reserved: true})
        })
    }

    pub fn pending_intents(&self, identity: &TaskFence) -> TaskResult<Vec<FileIntent>> {
        self.read(|tx|{
            current_lease(tx,identity)?;
            let mut stmt=tx.prepare("SELECT intent_id,task_id,owner_id,generation,fence,publication_json,state FROM live_file_intent
                WHERE task_id=?1 AND owner_id=?2 AND generation=?3 AND fence=?4 AND state='prepared' ORDER BY created_at_ms,intent_id")?;
            Ok(stmt.query_map(params![identity.task_id,identity.owner_id,identity.generation,identity.fence],intent_row)?
                .collect::<Result<Vec<_>,_>>()?)
        })
    }

    /// Call while holding the same guard used to publish.
    pub fn finalize_intent(
        &self,
        identity: &TaskFence,
        intent_id: &str,
        state: IntentState,
        now: i64,
    ) -> TaskResult<PublicationReceipt> {
        self.write(|tx| {
            validate_fence(tx, identity, now)?;
            finalize(tx, identity, intent_id, state, now)
        })
    }

    pub fn finalize_capture_intent_guarded(
        &self,
        identity: &TaskFence,
        intent_id: &str,
        state: IntentState,
        writer: CaptureWriterBinding<'_>,
        now: i64,
    ) -> TaskResult<PublicationReceipt> {
        self.write(|tx| {
            check_capture_writer(tx, identity, writer, now)?;
            read_intent_origin(tx, identity, intent_id)?;
            finalize(tx, identity, intent_id, state, now)
        })
    }

    /// Recovery callers must hold the matching writer guard and have confirmed Reclaimed.
    pub fn recover_intent(
        &self,
        identity: &TaskFence,
        intent_id: &str,
        state: IntentState,
        now: i64,
    ) -> TaskResult<PublicationReceipt> {
        self.write(|tx| {
            let lease = current_lease(tx, identity)?;
            if lease.lease_until_ms > now {
                return Err(failure(
                    ErrorCode::WriterUnverified,
                    "worker lease is still active",
                ));
            }
            finalize_with_projection(tx, identity, intent_id, state, now, false)
        })
    }

    pub fn expired_recording_work(
        &self,
        identity: &TaskFence,
        now: i64,
    ) -> TaskResult<RecordingWork> {
        self.read(|tx| {
            check_expired_capture(tx, identity, now)?;
            recording_work(tx, &identity.task_id)
        })
    }

    /// Call under the recovered writer's guard. The reservation survives the crash.
    pub fn recover_capture_intent(
        &self,
        identity: &TaskFence,
        intent_id: &str,
        state: IntentState,
        now: i64,
    ) -> TaskResult<PublicationReceipt> {
        self.recover_capture_intent_checked(identity, intent_id, state, now, None)
    }

    /// Reads the original approved origin under the expired recording fence.
    pub fn expired_capture_intent_origin(
        &self,
        identity: &TaskFence,
        intent_id: &str,
        now: i64,
    ) -> TaskResult<Option<ContainerOrigin>> {
        self.read(|tx| {
            check_expired_capture(tx, identity, now)?;
            read_intent_origin(tx, identity, intent_id)
        })
    }

    /// Rechecks the original origin before committing a recovered publication.
    pub fn recover_capture_intent_with_origin(
        &self,
        identity: &TaskFence,
        intent_id: &str,
        state: IntentState,
        verified_origin: Option<ContainerOrigin>,
        now: i64,
    ) -> TaskResult<PublicationReceipt> {
        self.recover_capture_intent_checked(identity, intent_id, state, now, Some(verified_origin))
    }

    fn recover_capture_intent_checked(
        &self,
        identity: &TaskFence,
        intent_id: &str,
        state: IntentState,
        now: i64,
        verified_origin: Option<Option<ContainerOrigin>>,
    ) -> TaskResult<PublicationReceipt> {
        self.write(|tx| {
            check_expired_capture(tx, identity, now)?;
            if state == IntentState::Published
                && let Some(verified_origin) = verified_origin
                && read_intent_origin(tx, identity, intent_id)? != verified_origin
            {
                return Err(failure(
                    ErrorCode::VerificationFailed,
                    "container origin differs from reserved evidence",
                ));
            }
            let mut receipt = finalize_with_projection(
                tx,
                identity,
                intent_id,
                state,
                now,
                verified_origin.flatten().is_some(),
            )?;
            if let PublicationReceipt::Segment(segment) = &mut receipt
                && let Some(lanes) = stopped_lanes(tx, identity)?
            {
                let jobs = lanes
                    .iter()
                    .map(|lane| lane.dispatch(&segment.media_id))
                    .collect::<Vec<_>>();
                let downstream = dispatch(tx, &segment.media_id, &jobs, now)?;
                if !downstream.is_empty() {
                    segment.downstream = downstream;
                }
            }
            Ok(receipt)
        })
    }

    /// Dispatch any previously sealed pieces authorized by the durable stop decision, then release.
    pub fn release_recovered_capture(
        &self,
        identity: &TaskFence,
        now: i64,
    ) -> TaskResult<TaskView> {
        self.write(|tx| {
            check_expired_capture(tx, identity, now)?;
            dispatch_stopped_capture(tx, identity, now)?;
            crate::queue::release_expired_task(tx, identity, now)
        })
    }

    pub fn finish_recording(
        &self,
        identity: &TaskFence,
        completion: WorkCompletion,
        error: Option<&TaskError>,
        lanes: &[RouteLane],
        now: i64,
    ) -> TaskResult<TaskView> {
        self.write(|tx| {
            if !lanes.is_empty() {
                dispatch_sealed(tx, identity, lanes, now)?;
            }
            crate::queue::finish_task(tx, identity, completion, error, now)
        })
    }

    pub fn finish_recording_guarded(
        &self,
        identity: &TaskFence,
        completion: WorkCompletion,
        error: Option<&TaskError>,
        lanes: &[RouteLane],
        writer: CaptureWriterBinding<'_>,
        now: i64,
    ) -> TaskResult<TaskView> {
        self.write(|tx| {
            check_capture_writer(tx, identity, writer, now)?;
            if !lanes.is_empty() {
                dispatch_sealed(tx, identity, lanes, now)?;
            }
            crate::queue::finish_task(tx, identity, completion, error, now)
        })
    }
}

fn read_intent_origin(
    tx: &Transaction<'_>,
    identity: &TaskFence,
    intent_id: &str,
) -> TaskResult<Option<ContainerOrigin>> {
    tx.query_row(
        "SELECT container_origin_json FROM live_file_intent
         WHERE intent_id=?1 AND task_id=?2 AND owner_id=?3 AND generation=?4 AND fence=?5
           AND kind='recording_segment'",
        params![
            intent_id,
            identity.task_id,
            identity.owner_id,
            identity.generation,
            identity.fence
        ],
        |row| optional_json(row, 0),
    )
    .optional()?
    .ok_or_else(|| missing("segment intent"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredGap {
    pub observed_at_ms: u64,
    pub end_ms: Option<u64>,
    pub time_basis: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteLane {
    pub lane: String,
    pub rule_version_id: Option<String>,
    pub parameters: Value,
}

impl RouteLane {
    pub fn dispatch(&self, media_id: &str) -> SegmentDispatch {
        SegmentDispatch {
            lane: self.lane.clone(),
            rule_version_id: self.rule_version_id.clone(),
            route_parameters: self.parameters.clone(),
            downstream: TaskSubmission {
                request_id: format!("segment:{media_id}:{}", self.lane),
                kind: TaskKind::Transcribe,
                input_version: 1,
                max_attempts: 3,
                input: json!({"media_id":media_id,"lane":self.lane,
                    "rule_version_id":self.rule_version_id,"parameters":self.parameters}),
            },
        }
    }
}

struct IntentNames<'a> {
    kind: &'static str,
    staging: &'a str,
    destination: &'a str,
    sha256: &'a str,
    bytes: u64,
}

fn intent_names(publication: &Publication) -> IntentNames<'_> {
    match publication {
        Publication::Segment(segment) => IntentNames {
            kind: "recording_segment",
            staging: &segment.staging_relative_path,
            destination: &segment.destination_relative_path,
            sha256: &segment.metadata.sha256,
            bytes: segment.metadata.file_bytes,
        },
        Publication::Export(export) => IntentNames {
            kind: "export_directory",
            staging: &export.staging_key,
            destination: &export.destination_key,
            sha256: &export.sha256,
            bytes: export.file_bytes,
        },
    }
}

pub(crate) fn recording_work(db: &Connection, task_id: &str) -> TaskResult<RecordingWork> {
    let (id,relative_dir,config_version,route):(String,String,u64,Value)=db.query_row(
        "SELECT recording_id,relative_dir,config_version,frozen_route_json FROM live_recording WHERE writer_task_id=?1",
        [task_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,from_json(r,3)?))).optional()?.ok_or_else(||missing("owned recording"))?;
    Ok(RecordingWork {
        view: recording(db, &id)?,
        relative_dir,
        config_version,
        route,
    })
}

pub(crate) fn intent_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<FileIntent> {
    Ok(FileIntent {
        intent_id: r.get(0)?,
        identity: TaskFence {
            task_id: r.get(1)?,
            owner_id: r.get(2)?,
            generation: r.get(3)?,
            fence: r.get(4)?,
        },
        publication: from_json(r, 5)?,
        state: sql_enum(r, 6)?,
        newly_reserved: false,
    })
}

pub(crate) fn finalize(
    tx: &Transaction<'_>,
    identity: &TaskFence,
    id: &str,
    state: IntentState,
    now: i64,
) -> TaskResult<PublicationReceipt> {
    finalize_with_projection(tx, identity, id, state, now, true)
}

fn finalize_with_projection(
    tx: &Transaction<'_>,
    identity: &TaskFence,
    id: &str,
    state: IntentState,
    now: i64,
    retain_projection: bool,
) -> TaskResult<PublicationReceipt> {
    if state == IntentState::Prepared {
        return Err(invalid("expected a final intent state"));
    }
    let intent = tx
        .query_row(
            "SELECT intent_id,task_id,owner_id,generation,fence,publication_json,state
        FROM live_file_intent WHERE intent_id=?1",
            [id],
            intent_row,
        )
        .optional()?
        .ok_or_else(|| missing("file intent"))?;
    if intent.identity != *identity {
        return Err(failure(
            ErrorCode::StaleFence,
            "file intent belongs to another run",
        ));
    }
    if intent.state != IntentState::Prepared && intent.state != state {
        return Err(failure(
            ErrorCode::PublicationConflict,
            "file intent already finalized with another state",
        ));
    }
    let receipt = match &intent.publication {
        Publication::Segment(segment) if state == IntentState::Published => {
            if intent.state == IntentState::Prepared {
                publish_segment(tx, segment, id, now, retain_projection)?;
            }
            let downstream = dispatch(tx, &segment.metadata.media_id, &segment.dispatch, now)?;
            PublicationReceipt::Segment(StoredSegmentReceipt {
                media_id: segment.metadata.media_id.clone(),
                downstream,
            })
        }
        Publication::Segment(segment) if state == IntentState::Partial => {
            if intent.state == IntentState::Prepared {
                tx.execute("INSERT INTO live_media(media_id,recording_id,attempt,segment,seal_state,managed_relative_path)
                    VALUES(?1,?2,?3,?4,'partial',?5)",
                    params![segment.metadata.media_id,segment.recording_id,segment.attempt,segment.segment,segment.staging_relative_path])?;
            }
            PublicationReceipt::Partial
        }
        Publication::Segment(_) => PublicationReceipt::Conflict,
        Publication::Export(_) => {
            if intent.state == IntentState::Prepared {
                let (export_state, item_state) = match state {
                    IntentState::Published => ("published", "published"),
                    IntentState::Partial => ("partial", "failed"),
                    IntentState::Conflict => ("failed", "failed"),
                    IntentState::Prepared => unreachable!(),
                };
                tx.execute(
                    "UPDATE live_export SET state=?2 WHERE task_id=?1",
                    params![identity.task_id, export_state],
                )?;
                tx.execute("UPDATE live_export_item SET state=?2 WHERE export_id=(SELECT export_id FROM live_export WHERE task_id=?1)",
                    params![identity.task_id,item_state])?;
            }
            PublicationReceipt::Export(export_receipt(tx, &identity.task_id)?)
        }
    };
    if intent.state == IntentState::Prepared {
        tx.execute("UPDATE live_file_intent SET state=?2,finalized_at_ms=max(created_at_ms,?3) WHERE intent_id=?1",
            params![id,enum_sql(state)?,now])?;
        append_event(
            tx,
            &identity.task_id,
            "file_publication",
            &json!({"state":state}),
            now,
        )?;
    }
    Ok(receipt)
}

fn publish_segment(
    tx: &Transaction<'_>,
    segment: &SegmentPublication,
    intent_id: &str,
    now: i64,
    retain_projection: bool,
) -> TaskResult<()> {
    let m = &segment.metadata;
    let (num, den) = m.timebase.map_or((None, None), |(n, d)| (Some(n), Some(d)));
    tx.execute("INSERT INTO live_media(media_id,recording_id,attempt,segment,content_sha256,file_bytes,duration_ms,streams_json,
        first_pts,timebase_num,timebase_den,source_start_ms,source_time_basis,seal_state,managed_relative_path,sealed_at_ms,container_origin_json,capture_projection_json)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,'sealed',?14,?15,
            (SELECT container_origin_json FROM live_file_intent WHERE intent_id=?16),
            (SELECT capture_projection_json FROM live_file_intent WHERE intent_id=?16 AND ?17))",
        params![m.media_id,segment.recording_id,segment.attempt,segment.segment,m.sha256,m.file_bytes,m.duration_ms,
            json(&m.streams)?,m.first_pts,num,den,m.source_start_ms,m.source_time_basis,segment.destination_relative_path,now,intent_id,retain_projection])?;
    let count=tx.execute("UPDATE live_recording SET next_segment=?2,revision=revision+1 WHERE recording_id=?1 AND attempt=?3 AND next_segment=?4",
        params![segment.recording_id,next_counter(segment.segment)?,segment.attempt,segment.segment])?;
    if count != 1 {
        return Err(failure(ErrorCode::StaleFence, "recording position changed"));
    }
    Ok(())
}

fn dispatch(
    tx: &Transaction<'_>,
    media_id: &str,
    dispatches: &[SegmentDispatch],
    now: i64,
) -> TaskResult<Vec<SubmissionReceipt>> {
    let mut receipts = Vec::with_capacity(dispatches.len());
    for job in dispatches {
        let existing = tx
            .query_row(
                "SELECT task_id FROM live_dispatch WHERE media_id=?1 AND lane=?2",
                (media_id, &job.lane),
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        if let Some(task_id) = existing {
            let state = crate::queue::task(tx, &task_id)?.state;
            receipts.push(SubmissionReceipt {
                task_id,
                state,
                created: false,
            });
        } else {
            let receipt = submit(tx, &job.downstream, now)?;
            if !receipt.created {
                return Err(failure(
                    ErrorCode::RequestConflict,
                    "dispatch request already reserved",
                ));
            }
            tx.execute("INSERT INTO live_dispatch(media_id,lane,frozen_route_json,rule_version_id,task_id) VALUES(?1,?2,?3,?4,?5)",
                params![media_id,job.lane,json(&job.route_parameters)?,job.rule_version_id,receipt.task_id])?;
            receipts.push(receipt);
        }
    }
    Ok(receipts)
}

fn check_expired_capture(db: &Connection, identity: &TaskFence, now: i64) -> TaskResult<()> {
    let lease = current_lease(db, identity)?;
    if lease.lease_until_ms > now {
        return Err(failure(
            ErrorCode::WriterUnverified,
            "worker lease is still active",
        ));
    }
    Ok(())
}

fn stopped_lanes(tx: &Transaction<'_>, identity: &TaskFence) -> TaskResult<Option<Vec<RouteLane>>> {
    let route: Option<String> = tx.query_row(
        "SELECT frozen_route_json FROM live_recording WHERE writer_task_id=?1 AND stop_mode='save_and_dispatch'",
        [&identity.task_id],
        |row| row.get(0),
    ).optional()?;
    route
        .map(|route| serde_json::from_str(&route).map_err(Into::into))
        .transpose()
}

pub(crate) fn dispatch_stopped_capture(
    tx: &Transaction<'_>,
    identity: &TaskFence,
    now: i64,
) -> TaskResult<()> {
    if let Some(lanes) = stopped_lanes(tx, identity)? {
        let work = recording_work(tx, &identity.task_id)?;
        dispatch_sealed_media(tx, &work.view.recording_id, &lanes, now)?;
    }
    Ok(())
}

fn dispatch_sealed(
    tx: &Transaction<'_>,
    identity: &TaskFence,
    lanes: &[RouteLane],
    now: i64,
) -> TaskResult<()> {
    validate_fence(tx, identity, now)?;
    let work = recording_work(tx, &identity.task_id)?;
    dispatch_sealed_media(tx, &work.view.recording_id, lanes, now)
}

fn dispatch_sealed_media(
    tx: &Transaction<'_>,
    recording_id: &str,
    lanes: &[RouteLane],
    now: i64,
) -> TaskResult<()> {
    let mut stmt=tx.prepare("SELECT media_id FROM live_media WHERE recording_id=?1 AND seal_state='sealed' ORDER BY attempt,segment")?;
    let ids = stmt
        .query_map([recording_id], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for id in ids {
        let jobs = lanes
            .iter()
            .map(|lane| lane.dispatch(&id))
            .collect::<Vec<_>>();
        dispatch(tx, &id, &jobs, now)?;
    }
    Ok(())
}
