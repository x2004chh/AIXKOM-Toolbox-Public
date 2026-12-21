use crate::{
    capture_state::gap_row,
    db::*,
    queue::{missing, validate_fence},
    review::{approved_record, plan_media_ids, selected_ids, verify_approved_hash},
    *,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

/// Private data needed to resolve one export reservation. The type has no wire representation.
pub struct StoredExportSnapshot {
    pub approved: StoredApprovedPlan,
    pub transcript_ids: Option<ApprovedTranscriptIds>,
    pub primary_media_id: String,
    pub media: Vec<StoredExportMedium>,
}

pub struct StoredExportMedium {
    pub media: SegmentMetadata,
    pub container_origin: Option<ContainerOrigin>,
    pub managed_relative_path: Option<String>,
    pub external_readonly_ref: Option<String>,
    pub rebound_readonly_ref: Option<String>,
    /// None for a medium with no recording association, Some even if no gaps were recorded.
    pub recording_gaps: Option<Vec<CaptureGapView>>,
    pub capture_projection_end_ms: Option<u64>,
    pub transcript: Option<StoredExportTrack>,
}

pub struct StoredExportTrack {
    pub transcript_id: String,
    pub revision: u64,
    pub state: String,
    pub segments: Value,
    pub media_offset_ms: Option<i64>,
}

impl LiveclipStore {
    /// ASR must independently verify local PTS continuity inside this bound.
    /// Legacy capture, unlocated gaps, and media outside capture return unknown.
    pub fn capture_projection_prefix_ms(&self, media_id: &str) -> TaskResult<Option<u64>> {
        self.read(|db| {
            let recording_id: Option<String> = db
                .query_row(
                    "SELECT recording_id FROM live_media WHERE media_id=?1 AND seal_state='sealed'",
                    [media_id],
                    |row| row.get(0),
                )
                .optional()?
                .flatten();
            let Some(recording_id) = recording_id else {
                return Ok(None);
            };
            let gaps = read_recording_gaps(db, &recording_id)?;
            capture_projection::capture_projection_end(db, media_id, &recording_id, &gaps)
        })
    }

    pub fn frozen_export_snapshot(
        &self,
        identity: &TaskFence,
        project_id: &str,
        now: i64,
    ) -> TaskResult<StoredExportSnapshot> {
        let (snapshot, version) = self.read(|tx| {
            validate_fence(tx, identity, now)?;
            let (review_id, revision, reserved_hash, primary_media_id): (
                String,
                u64,
                String,
                String,
            ) = tx
                .query_row(
                    "SELECT e.review_id,e.review_revision,e.plan_sha256,r.media_id
                     FROM live_export e JOIN live_review r USING(review_id)
                     WHERE e.task_id=?1 AND r.project_id=?2",
                    (&identity.task_id, project_id),
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()?
                .ok_or_else(|| missing("project export reservation"))?;
            let (approved, version) = approved_record(tx, &review_id, revision)?;
            if approved.plan_sha256 != reserved_hash {
                return Err(failure(
                    ErrorCode::VerificationFailed,
                    "export reservation hash does not match",
                ));
            }
            let transcript_ids = selected_ids(&approved.plan, version)?;
            let mut media_ids = plan_media_ids(&approved.plan)?;
            media_ids.insert(&primary_media_id);
            if let Some(ids) = &transcript_ids {
                if ids.get(&primary_media_id).and_then(Option::as_deref)
                    != Some(&approved.transcript_id)
                {
                    return Err(invalid(
                        "primary transcript conflicts with the approval row",
                    ));
                }
                if !ids.keys().map(String::as_str).eq(media_ids.iter().copied()) {
                    return Err(invalid(
                        "frozen transcript mapping does not match plan media",
                    ));
                }
            }
            let mut media = Vec::with_capacity(media_ids.len());
            for media_id in media_ids {
                let transcript_id = if media_id == primary_media_id {
                    Some(approved.transcript_id.as_str())
                } else {
                    transcript_ids
                        .as_ref()
                        .and_then(|ids| ids[media_id].as_deref())
                };
                media.push(read_medium(tx, project_id, media_id, transcript_id)?);
            }
            Ok((
                StoredExportSnapshot {
                    approved,
                    transcript_ids,
                    primary_media_id,
                    media,
                },
                version,
            ))
        })?;
        verify_approved_hash(&snapshot.approved, version)?;
        Ok(snapshot)
    }
}

fn read_medium(
    db: &Connection,
    project_id: &str,
    media_id: &str,
    transcript_id: Option<&str>,
) -> TaskResult<StoredExportMedium> {
    let (mut medium, recording_id) = db
        .query_row(
            "SELECT m.content_sha256,m.file_bytes,m.duration_ms,m.streams_json,m.first_pts,
                m.timebase_num,m.timebase_den,m.source_start_ms,m.source_time_basis,
                m.container_origin_json,m.managed_relative_path,m.external_readonly_ref,
                p.rebound_readonly_ref,m.recording_id
         FROM live_project_media p JOIN live_media m USING(media_id)
         WHERE p.project_id=?1 AND p.media_id=?2 AND m.seal_state='sealed'",
            (project_id, media_id),
            |row| {
                Ok((
                    StoredExportMedium {
                        media: SegmentMetadata {
                            media_id: media_id.to_owned(),
                            sha256: row.get(0)?,
                            file_bytes: row.get(1)?,
                            duration_ms: row.get(2)?,
                            streams: from_json(row, 3)?,
                            first_pts: row.get(4)?,
                            timebase: row
                                .get::<_, Option<u32>>(5)?
                                .zip(row.get::<_, Option<u32>>(6)?),
                            source_start_ms: row.get(7)?,
                            source_time_basis: row.get(8)?,
                        },
                        container_origin: optional_json(row, 9)?,
                        managed_relative_path: row.get(10)?,
                        external_readonly_ref: row.get(11)?,
                        rebound_readonly_ref: row.get(12)?,
                        recording_gaps: None,
                        capture_projection_end_ms: None,
                        transcript: None,
                    },
                    row.get::<_, Option<String>>(13)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| missing("verified project media"))?;
    if let Some(recording_id) = recording_id {
        let gaps = read_recording_gaps(db, &recording_id)?;
        medium.capture_projection_end_ms =
            capture_projection::capture_projection_end(db, media_id, &recording_id, &gaps)?;
        medium.recording_gaps = Some(gaps);
    }
    if let Some(id) = transcript_id {
        medium.transcript = Some(
            db.query_row(
                "SELECT revision,state,segments_json,media_offset_ms FROM live_transcript
             WHERE media_id=?1 AND transcript_id=?2 AND state='complete'",
                params![media_id, id],
                |row| {
                    Ok(StoredExportTrack {
                        transcript_id: id.to_owned(),
                        revision: row.get(0)?,
                        state: row.get(1)?,
                        segments: from_json(row, 2)?,
                        media_offset_ms: row.get(3)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(|| invalid("selected transcript is not complete for the project medium"))?,
        );
    }
    Ok(medium)
}

fn read_recording_gaps(db: &Connection, recording_id: &str) -> TaskResult<Vec<CaptureGapView>> {
    let mut stmt = db.prepare(
        "SELECT gap_id,recording_id,observed_at_ms,end_ms,time_basis,reason
             FROM live_gap WHERE recording_id=?1 ORDER BY observed_at_ms,gap_id",
    )?;
    let gaps = stmt
        .query_map([recording_id], gap_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(gaps)
}
