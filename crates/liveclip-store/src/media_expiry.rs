use crate::{db::*, *};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use std::time::Duration;

const BUSY_BOUND: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaExpiryCandidate {
    pub reference: String,
    pub object_key: String,
    pub directory_key: Option<String>,
    pub retired: bool,
    pub issue: Option<MediaExpiryIssue>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaExpiryIssue {
    Occupied,
    IdentityMismatch,
    Missing,
    StorageUnavailable,
}

const NO_BINDING: &str = "r.consumed_task_id IS NULL
     AND NOT EXISTS(SELECT 1 FROM live_local_media_import i WHERE i.reference=r.reference)
     AND NOT EXISTS(SELECT 1 FROM live_project_media p WHERE p.rebound_readonly_ref=r.reference)
     AND NOT EXISTS(SELECT 1 FROM live_media m WHERE m.external_readonly_ref=r.reference)";

const COLUMNS: &str = "r.reference,r.object_key,c.directory_key,coalesce(c.retired,0),c.issue";

impl LiveclipStore {
    pub fn due_media_expiries(
        &self,
        now: i64,
        limit: u32,
    ) -> TaskResult<Vec<MediaExpiryCandidate>> {
        if !(1..=32).contains(&limit) {
            return Err(invalid("invalid expiry batch size"));
        }
        self.read_with_timeout(BUSY_BOUND, |db| {
            let mut stmt=db.prepare(&format!(
                "SELECT {COLUMNS} FROM live_media_reference r LEFT JOIN live_media_reference_cleanup c USING(reference)
                 WHERE {NO_BINDING} AND r.expires_at_ms<=?1
                   AND COALESCE(c.next_check_ms,0)<=?1 ORDER BY r.expires_at_ms,r.reference LIMIT ?2"
            ))?;
            Ok(stmt.query_map((now,limit),candidate)?.collect::<Result<_,_>>()?)
        })
    }

    /// This transaction excludes a later consume even if the wall clock rolls back.
    pub fn reserve_media_expiry(
        &self,
        reference: &str,
        now: i64,
    ) -> TaskResult<Option<MediaExpiryCandidate>> {
        self.write_with_timeout(BUSY_BOUND, |tx| {
            let Some(item)=one(tx,reference,now)? else {return Ok(None);};
            tx.execute("INSERT INTO live_media_reference_cleanup(reference) VALUES(?1) ON CONFLICT DO NOTHING",[reference])?;
            Ok(Some(item))
        })
    }

    pub fn plan_media_expiry(&self, reference: &str, directory_key: &str) -> TaskResult<()> {
        require_hash(directory_key)?;
        self.write_with_timeout(BUSY_BOUND, |tx| {
            let rows = tx.execute(
                "UPDATE live_media_reference_cleanup SET directory_key=?2
             WHERE reference=?1 AND (directory_key IS NULL OR directory_key=?2)",
                (reference, directory_key),
            )?;
            owns(rows)
        })
    }

    pub fn mark_media_expiry_retired(
        &self,
        reference: &str,
        directory_key: &str,
    ) -> TaskResult<()> {
        self.write_with_timeout(BUSY_BOUND, |tx| {
            owns(tx.execute(
                "UPDATE live_media_reference_cleanup SET retired=1
             WHERE reference=?1 AND directory_key=?2",
                (reference, directory_key),
            )?)
        })
    }

    pub fn defer_media_expiry(
        &self,
        reference: &str,
        issue: MediaExpiryIssue,
        next_check_ms: i64,
    ) -> TaskResult<()> {
        self.write_with_timeout(BUSY_BOUND, |tx| {
            owns(tx.execute("UPDATE live_media_reference_cleanup SET issue=?2,next_check_ms=?3 WHERE reference=?1",
                params![reference,enum_sql(issue)?,next_check_ms])?)
        })
    }

    pub fn finish_media_expiry(&self, reference: &str, directory_key: &str) -> TaskResult<()> {
        self.write_with_timeout(BUSY_BOUND, |tx| {
            owns(tx.execute(&format!("DELETE FROM live_media_reference AS r WHERE reference=?1 AND {NO_BINDING}
             AND EXISTS(SELECT 1 FROM live_media_reference_cleanup c WHERE c.reference=r.reference AND c.retired=1 AND c.directory_key=?2)"),
                (reference,directory_key))?)
        })
    }
}

fn one(db: &Connection, reference: &str, now: i64) -> TaskResult<Option<MediaExpiryCandidate>> {
    Ok(db.query_row(&format!(
         "SELECT {COLUMNS} FROM live_media_reference r LEFT JOIN live_media_reference_cleanup c USING(reference)
          WHERE r.reference=?1 AND {NO_BINDING} AND (r.expires_at_ms<=?2 OR c.reference IS NOT NULL)"
    ),(reference,now),candidate).optional()?)
}

fn candidate(row: &Row<'_>) -> rusqlite::Result<MediaExpiryCandidate> {
    Ok(MediaExpiryCandidate {
        reference: row.get(0)?,
        object_key: row.get(1)?,
        directory_key: row.get(2)?,
        retired: row.get(3)?,
        issue: if row.get::<_, Option<String>>(4)?.is_some() {
            Some(sql_enum(row, 4)?)
        } else {
            None
        },
    })
}

fn owns(rows: usize) -> TaskResult<()> {
    if rows == 1 {
        Ok(())
    } else {
        Err(failure(
            ErrorCode::InsufficientEvidence,
            "liveclip_media_expiry_binding_changed",
        ))
    }
}
