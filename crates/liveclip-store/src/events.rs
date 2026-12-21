use crate::{
    db::*,
    queue::{active_tasks, recording_views},
    *,
};
use rusqlite::{Connection, Transaction, params};
use serde_json::Value;

pub(crate) fn snapshot_in(tx: &Connection) -> TaskResult<LiveclipSnapshot> {
    let (generation, high, floor) = event_clock(tx)?;
    let summary = tx.query_row(
        "SELECT count(CASE WHEN state='queued' THEN 1 END),
         count(CASE WHEN state IN ('running','stopping','recovering') THEN 1 END),
         count(CASE WHEN state='paused' THEN 1 END), count(CASE WHEN state='failed' THEN 1 END)
         FROM live_task",
        [],
        |r| {
            Ok(TaskSummary {
                queued: r.get(0)?,
                active: r.get(1)?,
                paused: r.get(2)?,
                failed: r.get(3)?,
            })
        },
    )?;
    Ok(LiveclipSnapshot {
        cursor: EventCursor {
            database_generation: generation,
            sequence: high,
        },
        floor,
        summary,
        recordings: recording_views(tx)?,
        active_tasks: active_tasks(tx)?,
    })
}

impl LiveclipStore {
    pub fn snapshot(&self) -> TaskResult<LiveclipSnapshot> {
        self.read(|tx| snapshot_in(tx))
    }

    pub fn events(&self, after: &EventCursor, limit: u32) -> TaskResult<EventRead> {
        if !(1..=1_000).contains(&limit) {
            return Err(invalid("event limit must be within 1..=1000"));
        }
        self.read(|tx| {
            let (generation, high, floor) = event_clock(tx)?;
            let reason = if after.database_generation != generation {
                Some(RebuildReason::DatabaseGenerationMismatch)
            } else if after.sequence < floor {
                Some(RebuildReason::Expired)
            } else if after.sequence > high {
                Some(RebuildReason::Future)
            } else {
                None
            };
            if let Some(reason) = reason {
                return Ok(EventRead::Rebuild(RebuildHint {
                    reason,
                    database_generation: generation,
                    high_watermark: high,
                    floor,
                }));
            }
            let mut stmt = tx.prepare(
                "SELECT task_id,sequence,kind,payload_json,ts FROM live_event
                WHERE sequence>?1 AND sequence<=?2 ORDER BY sequence LIMIT ?3",
            )?;
            let events = stmt
                .query_map(params![after.sequence, high, limit], |r| {
                    Ok(TaskEvent {
                        job_id: r.get(0)?,
                        sequence: r.get(1)?,
                        kind: r.get(2)?,
                        payload: from_json(r, 3)?,
                        ts: r.get(4)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let sequence = events.last().map_or(after.sequence, |event| event.sequence);
            Ok(EventRead::Page(EventPage {
                events,
                next_cursor: EventCursor {
                    database_generation: generation,
                    sequence,
                },
                high_watermark: high,
                floor,
            }))
        })
    }

    pub fn prune_events(&self, through: u64) -> TaskResult<u64> {
        self.write(|tx| {
            let (_, high, floor) = event_clock(tx)?;
            let floor = through.min(high).max(floor);
            tx.execute("DELETE FROM live_event WHERE sequence<=?1", [floor])?;
            tx.execute(
                "UPDATE live_event_clock SET floor=?1 WHERE singleton=1",
                [floor],
            )?;
            Ok(floor)
        })
    }
}

fn event_clock(db: &Connection) -> TaskResult<(String, u64, u64)> {
    Ok(db.query_row(
        "SELECT database_generation,high_watermark,floor FROM live_event_clock WHERE singleton=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?)
}

pub(crate) fn append_event(
    tx: &Transaction<'_>,
    task_id: &str,
    kind: &str,
    payload: &Value,
    now: i64,
) -> TaskResult<()> {
    let (_, high, _) = event_clock(tx)?;
    let sequence = next_counter(high)?;
    tx.execute(
        "INSERT INTO live_event(sequence,task_id,kind,payload_json,ts) VALUES(?1,?2,?3,?4,?5)",
        params![sequence, task_id, kind, json(payload)?, now],
    )?;
    tx.execute(
        "UPDATE live_event_clock SET high_watermark=?1 WHERE singleton=1",
        [sequence],
    )?;
    Ok(())
}
