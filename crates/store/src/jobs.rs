use super::{Error, ReadSnapshot, Result, Store, params};
use aixkom_contracts::{EventCursor, EventSnapshot, EventSource, TaskEvent};
use rusqlite::{OptionalExtension, Row, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_SEQUENCE: u64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct JobError {
    pub code: String,
    pub message: String,
    pub retryable: bool,
    pub diagnostic: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub job_id: String,
    pub generation: u64,
    pub owner: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalStatus {
    Succeeded,
    Failed,
    Cancelled,
}

impl TerminalStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Job {
    pub job_id: String,
    pub request_id: String,
    pub status: String,
    pub generation: u64,
    pub owner: Option<String>,
    pub heartbeat: Option<i64>,
    pub lease_until: Option<i64>,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub error: Option<JobError>,
}

#[derive(Debug)]
pub struct Enqueued {
    pub job: Job,
    pub inserted: bool,
}

fn job_row(row: &Row<'_>) -> rusqlite::Result<Job> {
    let error: Option<String> = row.get(9)?;
    Ok(Job {
        job_id: row.get(0)?,
        request_id: row.get(1)?,
        status: row.get(2)?,
        generation: row.get(3)?,
        owner: row.get(4)?,
        heartbeat: row.get(5)?,
        lease_until: row.get(6)?,
        started_at: row.get(7)?,
        finished_at: row.get(8)?,
        error: error
            .map(|v| serde_json::from_str(&v))
            .transpose()
            .map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    9,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?,
    })
}

impl Store {
    /// Duplicate request IDs return the original job. Only inserted requests are new work.
    pub fn enqueue(&self, job_id: &str, request_id: &str) -> Result<Enqueued> {
        if job_id.is_empty() || request_id.is_empty() {
            return Err(Error::Invalid("empty job or request id"));
        }
        self.write(|tx| {
            // Check request first so a replay is independent of its proposed job ID.
            let existing = tx
                .query_row(
                    "SELECT * FROM jobs WHERE request_id=?1",
                    [request_id],
                    job_row,
                )
                .optional()?;
            if let Some(job) = existing {
                return Ok(Enqueued {
                    job,
                    inserted: false,
                });
            }
            tx.execute(
                "INSERT INTO jobs(job_id,request_id,status) VALUES (?1,?2,'queued')",
                params![job_id, request_id],
            )?;
            Ok(Enqueued {
                job: tx.query_row("SELECT * FROM jobs WHERE job_id=?1", [job_id], job_row)?,
                inserted: true,
            })
        })
    }

    pub fn claim(&self, job_id: &str, owner: &str, now: i64, ttl_ms: i64) -> Result<Option<Lease>> {
        let until = deadline(now, ttl_ms)?;
        if owner.is_empty() {
            return Err(Error::Invalid("empty lease owner"));
        }
        self.write(|tx| {
            let generation = tx
                .query_row(
                    "UPDATE jobs SET status='running',generation=generation+1,
                owner=?2,heartbeat=?3,lease_until=?4,started_at=COALESCE(started_at,?3)
                WHERE job_id=?1 AND (status='queued' OR (status='running' AND lease_until<=?3))
                RETURNING generation",
                    params![job_id, owner, now, until],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(generation.map(|generation| Lease {
                job_id: job_id.into(),
                owner: owner.into(),
                generation,
            }))
        })
    }

    pub fn heartbeat(&self, lease: &Lease, now: i64, ttl_ms: i64) -> Result<()> {
        let until = deadline(now, ttl_ms)?;
        self.write(|tx| {
            let changed = tx.execute(
                "UPDATE jobs SET heartbeat=?4,lease_until=MAX(lease_until,?5)
                WHERE job_id=?1 AND owner=?2 AND generation=?3 AND status='running'
                    AND lease_until>?4 AND heartbeat<=?4",
                params![lease.job_id, lease.owner, lease.generation, now, until],
            )?;
            if changed != 1 {
                return Err(Error::LeaseLost);
            }
            Ok(())
        })
    }

    pub fn append_event(
        &self,
        lease: &Lease,
        kind: &str,
        payload: Value,
        ts: i64,
    ) -> Result<TaskEvent> {
        self.write(|tx| {
            require_lease(tx, lease, ts)?;
            append(tx, &lease.job_id, kind, payload, ts)
        })
    }

    /// Replay a logical event after an ambiguous commit using a stable per-job key.
    pub fn append_event_once(
        &self,
        lease: &Lease,
        event_key: &str,
        kind: &str,
        payload: Value,
        ts: i64,
    ) -> Result<TaskEvent> {
        if event_key.is_empty() {
            return Err(Error::Invalid("empty event key"));
        }
        self.write(|tx| {
            require_lease(tx, lease, ts)?;
            let prior: Option<u64> = tx
                .query_row(
                    "SELECT sequence FROM event_keys WHERE job_id=?1 AND event_key=?2",
                    params![lease.job_id, event_key],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(sequence) = prior {
                let previous: Option<(String, String, i64)> = tx
                    .query_row(
                        "SELECT kind,payload,ts FROM events WHERE sequence=?1",
                        [sequence],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .optional()?;
                let Some((prior_kind, prior_payload, prior_ts)) = previous else {
                    return Err(Error::CursorExpired {
                        oldest: bounds(tx)?.0,
                    });
                };
                if prior_kind != kind || serde_json::to_string(&payload)? != prior_payload {
                    return Err(Error::Invalid("event key reused with different data"));
                }
                return Ok(TaskEvent {
                    job_id: lease.job_id.clone(),
                    sequence,
                    kind: prior_kind,
                    payload,
                    ts: prior_ts,
                });
            }
            let event = append(tx, &lease.job_id, kind, payload, ts)?;
            tx.execute(
                "INSERT INTO event_keys VALUES (?1,?2,?3)",
                params![lease.job_id, event_key, event.sequence],
            )?;
            Ok(event)
        })
    }

    /// Finish the job and write its terminal event in the same commit.
    pub fn finish(
        &self,
        lease: &Lease,
        status: TerminalStatus,
        error: Option<&JobError>,
        ts: i64,
    ) -> Result<TaskEvent> {
        self.write(|tx| {
            let changed = tx.execute(
                "UPDATE jobs SET status=?5,finished_at=?4,error=?6,owner=NULL,lease_until=NULL
                WHERE job_id=?1 AND owner=?2 AND generation=?3 AND status='running'
                    AND lease_until>?4 AND heartbeat<=?4",
                params![
                    lease.job_id,
                    lease.owner,
                    lease.generation,
                    ts,
                    status.as_str(),
                    error.map(serde_json::to_string).transpose()?
                ],
            )?;
            if changed != 1 {
                return Err(Error::LeaseLost);
            }
            append(
                tx,
                &lease.job_id,
                status.as_str(),
                serde_json::json!({"error":error}),
                ts,
            )
        })
    }

    /// Advance the oldest valid cursor without reusing any committed sequence.
    pub fn prune_events(&self, through: EventCursor) -> Result<()> {
        self.write(|tx| {
            let (floor, high) = bounds(tx)?;
            if through > high {
                return Err(Error::CursorAhead { latest: high });
            }
            if through > floor {
                tx.execute("DELETE FROM events WHERE sequence<=?1", [through])?;
                tx.execute("UPDATE event_clock SET floor=?1 WHERE id=1", [through])?;
            }
            Ok(())
        })
    }
}

impl EventSource for Store {
    type Error = Error;
    fn snapshot(&self, cursor: Option<EventCursor>) -> Result<EventSnapshot> {
        self.read_snapshot(|snapshot| snapshot.events(cursor))
    }
}

impl ReadSnapshot<'_> {
    pub fn job(&self, job_id: &str) -> Result<Option<Job>> {
        Ok(self
            .0
            .query_row("SELECT * FROM jobs WHERE job_id=?1", [job_id], job_row)
            .optional()?)
    }

    pub fn events(&self, cursor: Option<EventCursor>) -> Result<EventSnapshot> {
        let (floor, high) = bounds(self.0)?;
        let cursor = cursor.unwrap_or(0);
        if cursor < floor {
            return Err(Error::CursorExpired { oldest: floor });
        }
        if cursor > high {
            return Err(Error::CursorAhead { latest: high });
        }
        let mut stmt = self.0.prepare("SELECT job_id,sequence,kind,payload,ts FROM events WHERE sequence>?1 ORDER BY sequence")?;
        let mut rows = stmt.query([cursor])?;
        let mut events = Vec::new();
        while let Some(row) = rows.next()? {
            events.push(TaskEvent {
                job_id: row.get(0)?,
                sequence: row.get(1)?,
                kind: row.get(2)?,
                payload: serde_json::from_str(&row.get::<_, String>(3)?)?,
                ts: row.get(4)?,
            });
        }
        Ok(EventSnapshot {
            cursor: high,
            events,
        })
    }
}

fn require_lease(tx: &Transaction<'_>, lease: &Lease, ts: i64) -> Result<()> {
    let valid: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM jobs
        WHERE job_id=?1 AND owner=?2 AND generation=?3 AND status='running'
            AND lease_until>?4 AND heartbeat<=?4)",
        params![lease.job_id, lease.owner, lease.generation, ts],
        |row| row.get(0),
    )?;
    if !valid {
        return Err(Error::LeaseLost);
    }
    Ok(())
}

fn deadline(now: i64, ttl_ms: i64) -> Result<i64> {
    now.checked_add(ttl_ms)
        .filter(|until| *until > now)
        .ok_or(Error::Invalid("invalid lease TTL"))
}

fn bounds(db: &rusqlite::Connection) -> Result<(u64, u64)> {
    Ok(
        db.query_row("SELECT floor,high FROM event_clock WHERE id=1", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?,
    )
}

fn append(
    tx: &Transaction<'_>,
    job_id: &str,
    kind: &str,
    payload: Value,
    ts: i64,
) -> Result<TaskEvent> {
    if kind.is_empty() {
        return Err(Error::Invalid("empty event kind"));
    }
    let (_, high) = bounds(tx)?;
    if high == MAX_SEQUENCE {
        return Err(Error::SequenceExhausted);
    }
    let sequence = high + 1;
    tx.execute("UPDATE event_clock SET high=?1 WHERE id=1", [sequence])?;
    tx.execute(
        "INSERT INTO events VALUES (?1,?2,?3,?4,?5)",
        params![sequence, job_id, kind, serde_json::to_string(&payload)?, ts],
    )?;
    Ok(TaskEvent {
        job_id: job_id.into(),
        sequence,
        kind: kind.into(),
        payload,
        ts,
    })
}
