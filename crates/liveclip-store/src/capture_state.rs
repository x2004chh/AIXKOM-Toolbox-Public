use crate::{
    db::*,
    events::append_event,
    queue::{finish_task, missing, recording, validate_fence},
    *,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureGapView {
    pub gap_id: String,
    pub recording_id: String,
    pub observed_at_ms: u64,
    pub end_ms: Option<u64>,
    pub time_basis: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureReadView {
    pub recording: RecordingView,
    pub gaps: Vec<CaptureGapView>,
    pub disk_state: CaptureDiskState,
    pub terminal: Option<CaptureTerminalReason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureDiskState {
    Unknown,
    DiskLow,
    DbNoSpace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureTerminalReason {
    DiskLow,
    DbNoSpace,
    SourceEnded,
    Interrupted,
}

/// Capture must seal its active piece before consuming the source after this boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureGapBoundary {
    pub first_segment_after: u64,
    pub next_source_sequence: Option<u64>,
    pub discontinuity: bool,
}

pub(crate) fn capture_read_view_in(
    tx: &Connection,
    recording_id: &str,
) -> TaskResult<CaptureReadView> {
    let recording = recording(tx, recording_id)?;
    let mut stmt = tx.prepare(
        "SELECT gap_id,recording_id,observed_at_ms,end_ms,time_basis,reason
         FROM live_gap WHERE recording_id=?1 ORDER BY observed_at_ms,gap_id",
    )?;
    let gaps = stmt
        .query_map([recording_id], gap_row)?
        .collect::<Result<Vec<_>, _>>()?;
    let disk_state = match recording.error.as_ref().map(|error| error.code) {
        Some(ErrorCode::DiskLow) => CaptureDiskState::DiskLow,
        Some(ErrorCode::DbNoSpace) => CaptureDiskState::DbNoSpace,
        _ => CaptureDiskState::Unknown,
    };
    let terminal = match (
        recording.state,
        recording.error.as_ref().map(|error| error.code),
    ) {
        (_, Some(ErrorCode::DiskLow)) => Some(CaptureTerminalReason::DiskLow),
        (_, Some(ErrorCode::DbNoSpace)) => Some(CaptureTerminalReason::DbNoSpace),
        (RecordingState::Complete, _) => Some(CaptureTerminalReason::SourceEnded),
        (RecordingState::Interrupted, _) | (_, Some(ErrorCode::Interrupted)) => {
            Some(CaptureTerminalReason::Interrupted)
        }
        _ => None,
    };
    Ok(CaptureReadView {
        recording,
        gaps,
        disk_state,
        terminal,
    })
}

impl LiveclipStore {
    pub fn begin_capture_gap(
        &self,
        identity: &TaskFence,
        key: &str,
        gap: &StoredGap,
        now: i64,
    ) -> TaskResult<String> {
        self.begin_capture_gap_bound(identity, key, gap, None, now)
    }

    pub fn begin_capture_gap_bound(
        &self,
        identity: &TaskFence,
        key: &str,
        gap: &StoredGap,
        boundary: Option<CaptureGapBoundary>,
        now: i64,
    ) -> TaskResult<String> {
        required_id(key)?;
        required_id(&gap.reason)?;
        if gap.end_ms.is_some() {
            return Err(invalid("a new capture gap must be open"));
        }
        self.write(|tx| {
            validate_fence(tx, identity, now)?;
            let recording_id = owned_recording_id(tx, &identity.task_id)?;
            let gap_id = format!("capture:{}", canonical_hash(&(&recording_id, key))?);
            let boundary = if let Some(boundary) = boundary {
                let work = crate::publication::recording_work(tx, &identity.task_id)?;
                if boundary.first_segment_after < work.view.next_segment
                    || boundary.first_segment_after > work.view.next_segment.saturating_add(1)
                {
                    return Err(invalid("capture gap boundary is outside active position"));
                }
                let digest = canonical_hash(&(&gap_id, &recording_id, work.view.attempt, boundary))?;
                Some(json(&(work.view.attempt, boundary, digest))?)
            } else {
                None
            };
            if let Some(current) = read_gap(tx, &gap_id)? {
                let previous: Option<String> = tx.query_row(
                    "SELECT capture_boundary_json FROM live_gap WHERE gap_id=?1",
                    [&gap_id],
                    |row| row.get(0),
                )?;
                if previous != boundary || current.observed_at_ms != gap.observed_at_ms
                    || current.time_basis != gap.time_basis
                    || current.reason != gap.reason
                {
                    return Err(failure(
                        ErrorCode::RequestConflict,
                        "gap key already used for another observation",
                    ));
                }
                return Ok(gap_id);
            }
            tx.execute(
                "INSERT INTO live_gap(gap_id,recording_id,observed_at_ms,time_basis,reason,capture_boundary_json)
                 VALUES(?1,?2,?3,?4,?5,?6)",
                params![
                    gap_id,
                    recording_id,
                    gap.observed_at_ms,
                    gap.time_basis,
                    gap.reason,
                    boundary
                ],
            )?;
            append_event(
                tx,
                &identity.task_id,
                "recording_gap_started",
                &json!({"gap_id": gap_id, "recording_id": recording_id}),
                now,
            )?;
            Ok(gap_id)
        })
    }

    pub fn end_capture_gap(
        &self,
        identity: &TaskFence,
        gap_id: &str,
        end_ms: u64,
        now: i64,
    ) -> TaskResult<()> {
        self.write(|tx| {
            validate_fence(tx, identity, now)?;
            let recording_id = owned_recording_id(tx, &identity.task_id)?;
            let current = read_gap(tx, gap_id)?
                .filter(|gap| gap.recording_id == recording_id)
                .ok_or_else(|| missing("capture gap"))?;
            if let Some(prior) = current.end_ms {
                if prior != end_ms {
                    return Err(failure(
                        ErrorCode::RequestConflict,
                        "gap already closed at a different end",
                    ));
                }
                return Ok(());
            }
            if end_ms < current.observed_at_ms {
                return Err(invalid("gap end precedes its observation"));
            }
            tx.execute(
                "UPDATE live_gap SET end_ms=?2 WHERE gap_id=?1",
                params![gap_id, end_ms],
            )?;
            append_event(
                tx,
                &identity.task_id,
                "recording_gap_ended",
                &json!({"gap_id": gap_id, "recording_id": recording_id}),
                now,
            )
        })
    }

    pub fn capture_read_view(&self, recording_id: &str) -> TaskResult<CaptureReadView> {
        self.read(|tx| capture_read_view_in(tx, recording_id))
    }

    pub fn finish_capture_failure(
        &self,
        identity: &TaskFence,
        error: &TaskError,
        now: i64,
    ) -> TaskResult<TaskView> {
        self.finish_capture_failure_bound(identity, error, now, None)
    }

    pub fn finish_capture_failure_guarded(
        &self,
        identity: &TaskFence,
        error: &TaskError,
        writer: CaptureWriterBinding<'_>,
        now: i64,
    ) -> TaskResult<TaskView> {
        self.finish_capture_failure_bound(identity, error, now, Some(writer))
    }

    fn finish_capture_failure_bound(
        &self,
        identity: &TaskFence,
        error: &TaskError,
        now: i64,
        writer: Option<CaptureWriterBinding<'_>>,
    ) -> TaskResult<TaskView> {
        self.write(|tx| {
            if let Some(writer) = writer {
                crate::publication::check_capture_writer(tx, identity, writer, now)?;
            } else {
                validate_fence(tx, identity, now)?;
            }
            let recording_id = owned_recording_id(tx, &identity.task_id)?;
            crate::publication::dispatch_stopped_capture(tx, identity, now)?;
            let task = finish_task(tx, identity, WorkCompletion::Failed, Some(error), now)?;
            if matches!(error.code, ErrorCode::DiskLow | ErrorCode::DbNoSpace) {
                tx.execute(
                    "UPDATE live_recording SET state='disk_full'
                     WHERE recording_id=?1 AND state IN ('interrupted','backoff')",
                    [&recording_id],
                )?;
            }
            Ok(task)
        })
    }
}

fn owned_recording_id(db: &Connection, task_id: &str) -> TaskResult<String> {
    db.query_row(
        "SELECT recording_id FROM live_recording WHERE writer_task_id=?1",
        [task_id],
        |row| row.get(0),
    )
    .optional()?
    .ok_or_else(|| missing("owned recording"))
}

fn read_gap(db: &Connection, gap_id: &str) -> TaskResult<Option<CaptureGapView>> {
    Ok(db.query_row(
        "SELECT gap_id,recording_id,observed_at_ms,end_ms,time_basis,reason FROM live_gap WHERE gap_id=?1",
        [gap_id],
        gap_row,
    ).optional()?)
}

pub(crate) fn gap_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<CaptureGapView> {
    Ok(CaptureGapView {
        gap_id: row.get(0)?,
        recording_id: row.get(1)?,
        observed_at_ms: row.get(2)?,
        end_ms: row.get(3)?,
        time_basis: row.get(4)?,
        reason: row.get(5)?,
    })
}
