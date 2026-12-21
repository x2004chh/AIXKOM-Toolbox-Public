use crate::{
    db::*,
    events::{append_event, snapshot_in},
    queue::{missing, validate_fence},
    *,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use serde_json::json;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecordingRoute {
    pub lane: String,
    pub rule_version_id: Option<String>,
}

/// A safe projection of the frozen route. Arbitrary route parameters and source input stay private.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecordingAssociation {
    pub recording_id: String,
    pub task_id: String,
    pub task_revision: u64,
    pub frozen_config_version: u64,
    pub route: Vec<RecordingRoute>,
    pub route_dispatch_available: bool,
    pub actual_quality: Option<String>,
}

pub struct SnapshotWithRecordingAssociations {
    pub snapshot: LiveclipSnapshot,
    pub recordings: Vec<RecordingAssociation>,
}

pub struct CaptureStatusWithAssociation {
    pub capture: CaptureReadView,
    pub association: RecordingAssociation,
}

impl LiveclipStore {
    pub fn recording_association(&self, recording_id: &str) -> TaskResult<RecordingAssociation> {
        required_id(recording_id)?;
        self.read(|db| association_in(db, recording_id))
    }

    pub fn snapshot_with_recording_associations(
        &self,
    ) -> TaskResult<SnapshotWithRecordingAssociations> {
        self.read(|db| {
            let snapshot = snapshot_in(db)?;
            let recordings = snapshot
                .recordings
                .iter()
                .map(|r| association_in(db, &r.recording_id))
                .collect::<TaskResult<_>>()?;
            Ok(SnapshotWithRecordingAssociations {
                snapshot,
                recordings,
            })
        })
    }

    pub fn capture_status_with_association(
        &self,
        recording_id: &str,
    ) -> TaskResult<CaptureStatusWithAssociation> {
        required_id(recording_id)?;
        self.read(|db| {
            Ok(CaptureStatusWithAssociation {
                capture: crate::capture_state::capture_read_view_in(db, recording_id)?,
                association: association_in(db, recording_id)?,
            })
        })
    }

    /// Records the resolved height for this fenced attempt. A new attempt stays unknown until observed.
    pub fn record_actual_quality(
        &self,
        identity: &TaskFence,
        quality: Option<&str>,
        now: i64,
    ) -> TaskResult<()> {
        if quality.is_some_and(|quality| !valid_capture_quality(quality)) {
            return Err(invalid("invalid capture picture height"));
        }
        self.write(|db| {
            validate_fence(db, identity, now)?;
            let (recording_id, attempt): (String, u64) = db.query_row(
                "SELECT recording_id,attempt FROM live_recording
                 WHERE writer_task_id=?1 AND writer_owner=?2 AND writer_generation=?3 AND writer_fence=?4",
                params![identity.task_id,identity.owner_id,identity.generation,identity.fence],
                |r| Ok((r.get(0)?,r.get(1)?)),
            ).optional()?.ok_or_else(|| missing("active recording attempt"))?;
            let changed = db.execute(
                "UPDATE live_recording SET actual_quality=?3,actual_quality_attempt=?2
                 WHERE recording_id=?1 AND (actual_quality_attempt IS NOT ?2 OR actual_quality IS NOT ?3)",
                params![recording_id,attempt,quality],
            )?;
            if changed != 0 {
                append_event(db, &identity.task_id, "recording_quality", &json!({
                    "recording_id":recording_id, "actual_quality":quality
                }), now)?;
            }
            Ok(())
        })
    }
}

const QUERY: &str =
    "SELECT r.recording_id,q.task_id,t.revision,r.config_version,r.frozen_route_json,
            CASE WHEN r.actual_quality_attempt=r.attempt THEN r.actual_quality END
     FROM live_recording r JOIN live_broadcast_queue q USING(room_id,broadcast_id)
     JOIN live_task t ON t.task_id=q.task_id WHERE r.recording_id=?1";

fn association_in(db: &Connection, recording_id: &str) -> TaskResult<RecordingAssociation> {
    db.query_row(QUERY, [recording_id], association_row)
        .optional()?
        .ok_or_else(|| missing("recording association"))
}

fn association_row(row: &Row<'_>) -> rusqlite::Result<RecordingAssociation> {
    let lanes: Vec<RouteLane> = from_json(row, 4)?;
    let route_dispatch_available = !lanes.is_empty();
    let route = lanes
        .into_iter()
        .filter(|lane| safe_identifier(&lane.lane))
        .map(|lane| RecordingRoute {
            lane: lane.lane,
            rule_version_id: lane.rule_version_id.filter(|id| safe_identifier(id)),
        })
        .collect();
    Ok(RecordingAssociation {
        recording_id: row.get(0)?,
        task_id: row.get(1)?,
        task_revision: row.get(2)?,
        frozen_config_version: row.get(3)?,
        route,
        route_dispatch_available,
        actual_quality: row
            .get::<_, Option<String>>(5)?
            .filter(|height| valid_capture_quality(height)),
    })
}

fn safe_identifier(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

pub fn valid_capture_quality(value: &str) -> bool {
    value.strip_suffix('p').is_some_and(|digits| {
        (1..=5).contains(&digits.len())
            && !digits.starts_with('0')
            && digits.bytes().all(|digit| digit.is_ascii_digit())
    })
}
