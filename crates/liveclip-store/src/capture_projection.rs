use crate::{db::*, *};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// Source position and exact packet evidence from a freshly sealed capture piece.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturePieceSource {
    pub attempt: u64,
    pub first_sequence: u64,
    pub last_sequence: u64,
    pub last_pts: i64,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct CaptureProjection {
    version: u8,
    recording_id: String,
    media_id: String,
    segment: u64,
    source: CapturePieceSource,
    origin: ContainerOrigin,
    metadata_revision: u64,
    sha256: String,
    end_ms: u64,
    evidence_sha256: String,
}

impl CaptureProjection {
    pub(crate) fn new(
        segment: &SegmentPublication,
        origin: ContainerOrigin,
        source: CapturePieceSource,
    ) -> TaskResult<Self> {
        if source.attempt != segment.attempt
            || source.first_sequence > source.last_sequence
            || source.last_pts < origin.pts
        {
            return Err(invalid("invalid capture piece source evidence"));
        }
        let mut projection = Self {
            version: 1,
            recording_id: segment.recording_id.clone(),
            media_id: segment.metadata.media_id.clone(),
            segment: segment.segment,
            source,
            origin,
            metadata_revision: 1,
            sha256: segment.metadata.sha256.clone(),
            end_ms: local_end(origin, source.last_pts, segment.metadata.duration_ms),
            evidence_sha256: String::new(),
        };
        projection.evidence_sha256 = projection.digest()?;
        Ok(projection)
    }

    fn digest(&self) -> TaskResult<String> {
        canonical_hash(&(
            self.version,
            &self.recording_id,
            &self.media_id,
            self.segment,
            self.source,
            self.origin,
            self.metadata_revision,
            &self.sha256,
            self.end_ms,
        ))
    }

    fn excludes(&self, gap: &CaptureGapView, attempt: u64, boundary: CaptureGapBoundary) -> bool {
        if self.source.attempt < attempt {
            return true;
        }
        if self.source.attempt == attempt && self.segment < boundary.first_segment_after {
            return boundary
                .next_source_sequence
                .is_some_and(|next| self.source.last_sequence < next);
        }
        gap.end_ms.is_some()
            && (self.source.attempt > attempt
                || boundary
                    .next_source_sequence
                    .is_some_and(|next| self.source.first_sequence >= next))
    }
}

fn local_end(origin: ContainerOrigin, last_pts: i64, duration: u64) -> u64 {
    if origin.denominator == 0 {
        return 0;
    }
    let elapsed =
        (i128::from(last_pts) - i128::from(origin.pts)) * i128::from(origin.numerator) * 1000
            / i128::from(origin.denominator);
    u64::try_from(elapsed).unwrap_or(0).min(duration)
}

/// Returns the local half-open upper bound for which all persisted capture gaps are
/// outside the piece. Consumers still need their own PTS coverage check.
pub(crate) fn capture_projection_end(
    db: &Connection,
    media_id: &str,
    recording_id: &str,
    gaps: &[CaptureGapView],
) -> TaskResult<Option<u64>> {
    let row = db
        .query_row(
            "SELECT capture_projection_json,metadata_revision,content_sha256,duration_ms,
                container_origin_json,attempt,segment
         FROM live_media WHERE media_id=?1 AND recording_id=?2 AND seal_state='sealed'",
            (media_id, recording_id),
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, u64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, u64>(3)?,
                    optional_json::<ContainerOrigin>(row, 4)?,
                    row.get::<_, u64>(5)?,
                    row.get::<_, u64>(6)?,
                ))
            },
        )
        .optional()?;
    let Some((Some(encoded), revision, sha256, duration, Some(origin), attempt, segment)) = row
    else {
        return Ok(None);
    };
    let Ok(projection) = serde_json::from_str::<CaptureProjection>(&encoded) else {
        return Ok(None);
    };
    if projection.version != 1
        || projection.recording_id != recording_id
        || projection.media_id != media_id
        || projection.metadata_revision != revision
        || projection.sha256 != sha256
        || projection.end_ms != local_end(origin, projection.source.last_pts, duration)
        || projection.origin != origin
        || projection.source.attempt != attempt
        || projection.segment != segment
        || projection.digest()? != projection.evidence_sha256
    {
        return Ok(None);
    }
    let mut stmt = db.prepare(
        "SELECT capture_boundary_json FROM live_gap WHERE gap_id=?1 AND recording_id=?2",
    )?;
    for gap in gaps {
        let encoded: Option<String> =
            stmt.query_row((&gap.gap_id, recording_id), |row| row.get(0))?;
        let Some((attempt, boundary, digest)) = encoded.and_then(|value| {
            serde_json::from_str::<(u64, CaptureGapBoundary, String)>(&value).ok()
        }) else {
            return Ok(None);
        };
        if canonical_hash(&(&gap.gap_id, recording_id, attempt, boundary))? != digest
            || !projection.excludes(gap, attempt, boundary)
        {
            return Ok(None);
        }
    }
    Ok((projection.end_ms > 0).then_some(projection.end_ms))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn projection() -> CaptureProjection {
        CaptureProjection {
            version: 1,
            recording_id: "recording".into(),
            media_id: "piece".into(),
            segment: 3,
            source: CapturePieceSource {
                attempt: 2,
                first_sequence: 20,
                last_sequence: 25,
                last_pts: 45_000,
            },
            origin: ContainerOrigin {
                stream_index: 0,
                pts: -45_000,
                numerator: 1,
                denominator: 90_000,
            },
            metadata_revision: 1,
            sha256: "a".repeat(64),
            end_ms: 1000,
            evidence_sha256: String::new(),
        }
    }

    #[test]
    fn gap_boundary_uses_attempt_and_sequence_even_with_identical_wall_clock() {
        let piece = projection();
        let mut gap = CaptureGapView {
            gap_id: "gap".into(),
            recording_id: "recording".into(),
            observed_at_ms: 100,
            end_ms: Some(100),
            time_basis: "utc_unix".into(),
            reason: "playlist_discontinuity".into(),
        };
        let mut boundary = CaptureGapBoundary {
            first_segment_after: 4,
            next_source_sequence: Some(26),
            discontinuity: true,
        };
        assert!(piece.excludes(&gap, 2, boundary));
        boundary.next_source_sequence = Some(23);
        assert!(!piece.excludes(&gap, 2, boundary));
        boundary.first_segment_after = 3;
        assert!(!piece.excludes(&gap, 2, boundary));
        boundary.next_source_sequence = Some(19);
        assert!(piece.excludes(&gap, 2, boundary));
        assert!(piece.excludes(&gap, 1, boundary));
        gap.end_ms = None;
        assert!(!piece.excludes(&gap, 2, boundary));
        assert!(!piece.excludes(&gap, 1, boundary));
        assert!(piece.excludes(&gap, 3, boundary));
    }

    #[test]
    fn sqlite_projection_rejects_legacy_and_tampered_media_bindings() {
        let root = tempfile::Builder::new()
            .prefix("\u{8bc1}\u{636e} data ")
            .tempdir()
            .unwrap();
        let store = LiveclipStore::open(root.path()).unwrap();
        let db = Connection::open(store.database_path()).unwrap();
        db.pragma_update(None, "foreign_keys", false).unwrap();
        let mut piece = projection();
        piece.evidence_sha256 = piece.digest().unwrap();
        db.execute(
            "INSERT INTO live_media(media_id, recording_id, attempt, segment, content_sha256,
                 file_bytes, duration_ms, streams_json, seal_state, container_origin_json,managed_relative_path,sealed_at_ms)
             VALUES('piece','recording',2,3,?1,1,1100,'[]','sealed',?2,'sample.ts',1)",
            (&piece.sha256, json(&piece.origin).unwrap()),
        )
        .unwrap();
        let read = || capture_projection_end(&db, "piece", "recording", &[]).unwrap();
        assert_eq!(read(), None);
        let save = |value: &CaptureProjection| {
            db.execute(
                "UPDATE live_media SET capture_projection_json=?1",
                [json(value).unwrap()],
            )
            .unwrap()
        };
        save(&piece);
        assert_eq!(read(), Some(1000));
        piece.source.last_pts += 1;
        save(&piece);
        assert_eq!(read(), None);
        piece.source.last_pts -= 1;
        save(&piece);
        db.execute("UPDATE live_media SET metadata_revision=2", [])
            .unwrap();
        assert_eq!(read(), None);
        db.execute(
            "UPDATE live_media SET metadata_revision=1, content_sha256=?1",
            ["b".repeat(64)],
        )
        .unwrap();
        assert_eq!(read(), None);
        let positive_start = ContainerOrigin {
            pts: 180_000,
            ..piece.origin
        };
        assert_eq!(local_end(positive_start, 270_000, 1100), 1000);
    }
}
