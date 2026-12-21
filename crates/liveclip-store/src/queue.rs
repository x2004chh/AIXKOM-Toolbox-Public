use crate::{
    db::*,
    events::append_event,
    management::{expect_revision, mutation},
    *,
};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde_json::{Value, json};

const TASK_COLUMNS: &str =
    "task_id,kind,state,revision,retry_at_ms,cancel_requested,checkpoint_json,error_json";
const RECORDING_COLUMNS: &str = "recording_id,room_id,broadcast_id,revision,state,attempt,next_segment,last_write_at_ms,error_json";

#[derive(Clone)]
pub struct StoredClaim {
    pub lease: TaskLease,
    pub request: TaskSubmission,
    pub checkpoint: Option<Checkpoint>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WorkCompletion {
    Succeeded,
    Failed,
    Cancelled,
    Yielded,
    Paused,
}

pub struct BroadcastRegistration<'a> {
    pub room_id: &'a str,
    pub broadcast_id: &'a str,
    pub identity_source: &'a str,
    pub request: &'a TaskSubmission,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpiredLeaseScope {
    Capture,
    NonCapture,
    Export,
    Other,
}

#[derive(Clone)]
pub struct ExpiredLeaseCursor {
    scope: ExpiredLeaseScope,
    deadline: i64,
    task_id: String,
}

pub struct ExpiredLeasePage {
    pub leases: Vec<TaskLease>,
    pub next: Option<ExpiredLeaseCursor>,
}

impl LiveclipStore {
    pub fn submit(&self, request: &TaskSubmission, now: i64) -> TaskResult<SubmissionReceipt> {
        self.write(|tx| submit(tx, request, now))
    }

    pub fn task(&self, task_id: &str) -> TaskResult<TaskView> {
        self.read(|tx| task(tx, task_id))
    }

    /// Verify the saved batch before restarting a paused task. A stale ID must
    /// never be enough to resume another recording or a different rule pack.
    pub fn matches_submission(&self, id: &str, request: &TaskSubmission) -> TaskResult<bool> {
        let hash = submission_hash(request)?;
        self.read(|tx| {
            Ok(tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM live_task WHERE task_id=?1 AND request_id=?2 AND parameters_sha256=?3)",
                params![id,request.request_id,hash], |r| r.get(0),
            )?)
        })
    }

    pub fn claim_broadcast(
        &self,
        claim: &BroadcastRegistration<'_>,
        now: i64,
    ) -> TaskResult<SubmissionReceipt> {
        self.claim_broadcast_bound(claim, None, now)
    }

    pub fn claim_authorized_broadcast(
        &self,
        claim: &BroadcastRegistration<'_>,
        reference: &str,
        room_revision: u64,
        now: i64,
    ) -> TaskResult<SubmissionReceipt> {
        self.claim_broadcast_bound(claim, Some((reference, room_revision, None)), now)
    }

    pub fn claim_authorized_confirmed_session(
        &self,
        claim: &BroadcastRegistration<'_>,
        reference: &str,
        authorization_revision: u64,
        room_revision: u64,
        now: i64,
    ) -> TaskResult<SubmissionReceipt> {
        if claim.identity_source != "confirmed_session"
            || claim.request.input_version != 2
            || claim.request.max_attempts != 1
            || claim.request.input["manual"]["session_id"].as_str() != Some(claim.broadcast_id)
        {
            return Err(invalid("invalid confirmed session claim"));
        }
        require_hash(
            claim.request.input["manual"]["confirmation_hash"]
                .as_str()
                .unwrap_or_default(),
        )?;
        self.claim_broadcast_bound(
            claim,
            Some((reference, room_revision, Some(authorization_revision))),
            now,
        )
    }

    pub fn confirmed_session_receipt(
        &self,
        room: &str,
        request_id: &str,
        confirmation_hash: &str,
    ) -> TaskResult<Option<SubmissionReceipt>> {
        require_hash(confirmation_hash)?;
        self.read(|tx| replay_confirmed_session(tx, room, request_id, confirmation_hash))
    }

    fn claim_broadcast_bound(
        &self,
        claim: &BroadcastRegistration<'_>,
        authorization: Option<(&str, u64, Option<u64>)>,
        now: i64,
    ) -> TaskResult<SubmissionReceipt> {
        required_id(claim.room_id)?;
        required_id(claim.broadcast_id)?;
        if claim.broadcast_id.trim() != claim.broadcast_id
            || !matches!(
                claim.identity_source,
                "provider_stable" | "confirmed_session"
            )
            || claim.request.kind != TaskKind::Recording
        {
            return Err(invalid("invalid broadcast claim"));
        }
        self.write(|tx| {
            if let Some((reference,room_revision,manual_revision)) = authorization {
                if manual_revision.is_some()
                    && let Some(existing) = replay_confirmed_session(tx, claim.room_id, &claim.request.request_id,
                        claim.request.input["manual"]["confirmation_hash"].as_str().unwrap_or_default())?
                { return Ok(existing); }
                let active = crate::source_authorization::active_grant(tx, reference)?;
                let allowed = match manual_revision {
                    Some(revision) => active.grant.revision == revision && active.grant.mode == SourceGrantMode::SessionOnly,
                    None => active.armed,
                };
                if active.grant.room_id != claim.room_id || active.room_revision != room_revision || !allowed {
                    return Err(failure(ErrorCode::SourceAuthorizationRequired,"liveclip_source_authorization_unavailable"));
                }
            }
            let existing: Option<String> = tx.query_row(
                "SELECT task_id FROM live_broadcast_queue WHERE room_id=?1 AND broadcast_id=?2",
                (claim.room_id, claim.broadcast_id), |row| row.get(0),
            ).optional()?;
            if let Some(task_id) = existing {
                if authorization.is_some_and(|(_,_,manual)| manual.is_some()) {
                    return Err(failure(ErrorCode::RequestConflict,"confirmed session identity already used"));
                }
                return Ok(SubmissionReceipt { state: task(tx, &task_id)?.state, task_id, created: false });
            }

            if let Some((_, _, manual_revision)) = authorization {
                let busy: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM live_broadcast_queue q JOIN live_task t USING(task_id)
                     JOIN live_recording r USING(room_id,broadcast_id) WHERE q.room_id=?1
                     AND (?2 OR (q.identity_source='confirmed_session' AND t.input_version=2))
                     AND (t.state IN ('queued','running','stopping','recovering') OR r.writer_fence IS NOT NULL))",
                    (claim.room_id,manual_revision.is_some()), |row| row.get(0),
                )?;
                if busy { return Err(failure(ErrorCode::StorageBusy,"liveclip_source_room_recording_busy")); }
            }
            let settings: Option<(bool, String, u64)> = tx.query_row(
                "SELECT armed,route_settings_json,revision FROM live_monitor
                 WHERE room_id=?1 AND COALESCE(json_extract(media_settings_json,'$.removed'),0)=0",
                [claim.room_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            ).optional()?;
            let (armed, route, config_version) = settings.ok_or_else(|| missing("room"))?;
            if !armed && claim.identity_source == "provider_stable" {
                return Err(invalid("monitor is disabled"));
            }
            let receipt = submit(tx, claim.request, now)?;
            if !receipt.created {
                return Err(failure(ErrorCode::RequestConflict, "recording request belongs to another broadcast"));
            }
            tx.execute(
                "INSERT INTO live_broadcast_queue(room_id,broadcast_id,identity_source,task_id,queued_at_ms,state)
                 VALUES(?1,?2,?3,?4,?5,'queued')",
                params![claim.room_id, claim.broadcast_id, claim.identity_source, receipt.task_id, now],
            )?;
            let id = random_id(tx)?;
            tx.execute(
                "INSERT INTO live_recording(recording_id,room_id,broadcast_id,relative_dir,state,config_version,frozen_route_json)
                 VALUES(?1,?2,?3,?4,'waiting',?5,?6)",
                params![id, claim.room_id, claim.broadcast_id, format!("recordings/{id}"), config_version, route],
            )?;
            Ok(receipt)
        })
    }

    pub fn claim(&self, owner: &str, now: i64, deadline: i64) -> TaskResult<Option<StoredClaim>> {
        self.claim_matching(owner, now, deadline, None)
    }

    /// An empty set means every caller-owned execution slot is occupied.
    pub fn claim_kinds(
        &self,
        owner: &str,
        now: i64,
        deadline: i64,
        kinds: &[TaskKind],
    ) -> TaskResult<Option<StoredClaim>> {
        if kinds.is_empty() {
            return Ok(None);
        }
        self.claim_matching(owner, now, deadline, Some(json(&kinds)?))
    }

    fn claim_matching(
        &self,
        owner: &str,
        now: i64,
        deadline: i64,
        kinds: Option<String>,
    ) -> TaskResult<Option<StoredClaim>> {
        required_id(owner)?;
        if deadline <= now || now < 0 {
            return Err(invalid("invalid lease deadline"));
        }
        self.write(|tx| {
            let row: Option<(String, u64)> = tx.query_row(
                "SELECT t.task_id,t.generation FROM live_task t
                 WHERE t.state='queued' AND t.cancel_requested=0
                   AND (?2 IS NULL OR t.kind IN (SELECT value FROM json_each(?2)))
                   AND (t.retry_at_ms IS NULL OR t.retry_at_ms<=?1)
                   AND t.attempt_count<t.max_attempts
                   AND (t.kind NOT IN ('transcribe','export') OR NOT EXISTS (
                     SELECT 1 FROM live_task a WHERE
                       (a.kind=t.kind OR a.kind='recording')
                       AND a.state IN ('running','stopping','recovering')
                   ))
                 ORDER BY t.priority DESC,t.created_at_ms,t.task_id LIMIT 1",
                params![now, kinds], |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional()?;
            let Some((task_id, prior_generation)) = row else { return Ok(None); };
            let generation = next_counter(prior_generation)?;
            let fence = random_id(tx)?;
            tx.execute(
                "UPDATE live_task SET state='running',owner_id=?2,generation=?3,fence=?4,
                 heartbeat_at_ms=?5,lease_until_ms=?6,retry_at_ms=NULL,attempt_count=attempt_count+1,
                 updated_at_ms=max(updated_at_ms,?5),revision=revision+1 WHERE task_id=?1",
                params![task_id, owner, generation, fence, now, deadline],
            )?;
            let recording = tx.execute(
                "UPDATE live_recording SET state='recording',writer_task_id=?1,writer_owner=?2,writer_generation=?3,
                    writer_fence=?4,attempt=attempt+1,next_segment=0,started_at_ms=coalesce(started_at_ms,?5),
                    stop_mode=NULL,revision=revision+1
                 WHERE (room_id,broadcast_id)=(SELECT room_id,broadcast_id FROM live_broadcast_queue WHERE task_id=?1)
                 AND state NOT IN ('stopped','complete')",
                params![task_id, owner, generation, fence, now],
            )?;
            if recording != 0 {
                tx.execute("UPDATE live_broadcast_queue SET state='recording' WHERE task_id=?1", [&task_id])?;
            }
            let (request, checkpoint) = tx.query_row(
                "SELECT request_id,kind,input_version,input_json,max_attempts,checkpoint_json
                 FROM live_task WHERE task_id=?1", [&task_id],
                |row| Ok((TaskSubmission {
                    request_id: row.get(0)?, kind: sql_enum(row,1)?, input_version: row.get(2)?,
                    input: from_json(row,3)?, max_attempts: row.get(4)?,
                }, optional_json(row,5)?)),
            )?;
            let identity = TaskFence { task_id, owner_id: owner.into(), generation, fence };
            append_event(tx, &identity.task_id, "started", &json!({ "state": "running" }), now)?;
            Ok(Some(StoredClaim { lease: TaskLease { identity, heartbeat_at_ms: now, lease_until_ms: deadline }, request, checkpoint }))
        })
    }

    pub fn heartbeat(
        &self,
        identity: &TaskFence,
        now: i64,
        deadline: i64,
    ) -> TaskResult<TaskLease> {
        if deadline <= now || now < 0 {
            return Err(invalid("invalid lease deadline"));
        }
        self.write(|tx| {
            let prior = validate_fence(tx, identity, now)?;
            let heartbeat_at_ms = prior.heartbeat_at_ms.max(now);
            let lease_until_ms = prior.lease_until_ms.max(deadline);
            tx.execute(
                "UPDATE live_task SET heartbeat_at_ms=?2,lease_until_ms=?3 WHERE task_id=?1",
                params![identity.task_id, heartbeat_at_ms, lease_until_ms],
            )?;
            Ok(TaskLease {
                identity: identity.clone(),
                heartbeat_at_ms,
                lease_until_ms,
            })
        })
    }

    pub fn validate_worker(&self, identity: &TaskFence, now: i64) -> TaskResult<()> {
        self.read(|tx| validate_fence(tx, identity, now).map(|_| ()))
    }

    pub fn checkpoint(
        &self,
        identity: &TaskFence,
        checkpoint: &Checkpoint,
        draining: bool,
        now: i64,
    ) -> TaskResult<CheckpointDecision> {
        self.write(|tx| checkpoint_task(tx, identity, checkpoint, draining, now))
    }

    /// Version 1 rules checkpoints hold the legacy candidate list.
    pub const RULES_REPORT_CHECKPOINT_VERSION: u64 = 2;

    /// Records evidence and finishes the task atomically. The review ledger is independent.
    pub fn finish_rules_report(
        &self,
        identity: &TaskFence,
        report: &Value,
        draining: bool,
        now: i64,
    ) -> TaskResult<TaskView> {
        self.write(|tx| {
            validate_fence(tx, identity, now)?;
            let view = task(tx, &identity.task_id)?;
            if view.kind != TaskKind::Rules {
                return Err(invalid("expected a rules task"));
            }
            if view.cancel_requested {
                return finish_task(tx, identity, WorkCompletion::Cancelled, None, now);
            }
            if draining {
                return finish_task(tx, identity, WorkCompletion::Paused, None, now);
            }

            let checkpoint = Checkpoint {
                version: Self::RULES_REPORT_CHECKPOINT_VERSION,
                position: report.clone(),
            };
            tx.execute(
                "UPDATE live_task SET checkpoint_json=?2 WHERE task_id=?1",
                params![identity.task_id, json(&checkpoint)?],
            )?;
            finish_task(tx, identity, WorkCompletion::Succeeded, None, now)
        })
    }

    pub fn finish(
        &self,
        identity: &TaskFence,
        completion: WorkCompletion,
        error: Option<&TaskError>,
        now: i64,
    ) -> TaskResult<TaskView> {
        self.write(|tx| finish_task(tx, identity, completion, error, now))
    }

    pub fn cancel(&self, task_id: &str, now: i64) -> TaskResult<TaskView> {
        self.write(|tx| cancel_task(tx, task_id, now))
    }

    pub fn cancel_checked(
        &self,
        command: &RevisionRequest,
        task_id: &str,
        now: i64,
    ) -> TaskResult<TaskView> {
        self.write(|tx| {
            let kind = task(tx, task_id)?.kind;
            mutation(tx, command, kind, "cancel_task", &task_id, now, || {
                expect_revision(command, task(tx, task_id)?.revision)?;
                cancel_task(tx, task_id, now)
            })
        })
    }

    pub fn stop_recording(
        &self,
        recording_id: &str,
        mode: &str,
        now: i64,
    ) -> TaskResult<RecordingView> {
        self.write(|tx| stop_recording(tx, recording_id, mode, now))
    }

    pub fn stop_recording_checked(
        &self,
        command: &RevisionRequest,
        recording_id: &str,
        mode: &str,
        now: i64,
    ) -> TaskResult<RecordingView> {
        self.write(|tx| {
            mutation(
                tx,
                command,
                TaskKind::Recording,
                "stop_recording",
                &(recording_id, mode),
                now,
                || {
                    expect_revision(command, recording(tx, recording_id)?.revision)?;
                    stop_recording(tx, recording_id, mode, now)
                },
            )
        })
    }

    pub fn retry_task(
        &self,
        command: &RevisionRequest,
        task_id: &str,
        now: i64,
    ) -> TaskResult<TaskView> {
        self.write(|tx| {
            let kind = task(tx, task_id)?.kind;
            mutation(tx, command, kind, "retry_task", &task_id, now, || {
                let view = task(tx, task_id)?;
                expect_revision(command, view.revision)?;
                if !matches!(view.state, TaskState::Paused | TaskState::Failed) {
                    return Err(invalid("task cannot be retried in its current state"));
                }
                let manual: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM live_broadcast_queue q JOIN live_task t USING(task_id)
                     WHERE q.task_id=?1 AND q.identity_source='confirmed_session' AND t.input_version=2)",
                    [task_id], |row| row.get(0),
                )?;
                if manual { return Err(failure(ErrorCode::InsufficientEvidence,"liveclip_recording_observation_stale")); }
                let stopped = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM live_recording r JOIN live_broadcast_queue q
                    USING(room_id,broadcast_id) WHERE q.task_id=?1 AND r.state IN ('stopped','complete'))",
                    [task_id], |row| row.get::<_,bool>(0),
                )?;
                let reserved = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM live_file_intent WHERE task_id=?1 AND kind='export_directory')",
                    [task_id], |row| row.get::<_,bool>(0),
                )?;
                if stopped || reserved {
                    return Err(invalid("a new session or export destination is required"));
                }
                tx.execute(
                    "UPDATE live_task SET state='queued',attempt_count=0,cancel_requested=0,retry_at_ms=NULL,
                     error_json=NULL,updated_at_ms=max(updated_at_ms,?2),revision=revision+1 WHERE task_id=?1",
                    params![task_id,now],
                )?;
                tx.execute("UPDATE live_export SET state='reserved' WHERE task_id=?1 AND state='failed'", [task_id])?;
                append_event(tx, task_id, "task_retry", &Value::Null, now)?;
                task(tx, task_id)
            })
        })
    }

    pub fn recording_stop_mode(
        &self,
        identity: &TaskFence,
        now: i64,
    ) -> TaskResult<Option<String>> {
        self.read(|tx| {
            validate_fence(tx, identity, now)?;
            Ok(tx
                .query_row(
                    "SELECT stop_mode FROM live_recording WHERE writer_task_id=?1",
                    [&identity.task_id],
                    |row| row.get(0),
                )
                .optional()?
                .flatten())
        })
    }

    pub fn begin_drain(&self, now: i64) -> TaskResult<()> {
        self.write(|tx| {
            let mut stmt = tx.prepare("SELECT task_id,kind FROM live_task WHERE state IN ('running','stopping','recovering') ORDER BY task_id")?;
            let active = stmt.query_map([], |r| Ok((r.get::<_,String>(0)?,sql_enum::<TaskKind>(r,1)?)))?
                .collect::<Result<Vec<_>,_>>()?;
            for (id, kind) in active {
                if kind == TaskKind::Recording {
                    tx.execute("UPDATE live_recording SET stop_mode=coalesce(stop_mode,'save_only'),revision=revision+1 WHERE writer_task_id=?1 AND stop_mode IS NULL", [&id])?;
                }
                tx.execute("UPDATE live_task SET state=CASE WHEN state='recovering' THEN state ELSE 'stopping' END,
                    updated_at_ms=max(updated_at_ms,?2),revision=revision+1 WHERE task_id=?1", params![id,now])?;
                append_event(tx,&id,"draining",&Value::Null,now)?;
            }
            Ok(())
        })
    }

    pub fn expired_leases(&self, now: i64) -> TaskResult<Vec<TaskLease>> {
        self.expired_leases_matching(now, None)
    }

    pub fn expired_non_capture_leases(&self, now: i64) -> TaskResult<Vec<TaskLease>> {
        self.expired_leases_matching(now, Some(false))
    }

    pub fn expired_capture_leases(&self, now: i64) -> TaskResult<Vec<TaskLease>> {
        self.expired_leases_matching(now, Some(true))
    }

    /// Keyset traversal lets a sweep move past a lease blocked on owner or file evidence.
    pub fn expired_lease_page(
        &self,
        now: i64,
        scope: ExpiredLeaseScope,
        after: Option<&ExpiredLeaseCursor>,
        limit: u32,
    ) -> TaskResult<ExpiredLeasePage> {
        if !(1..=128).contains(&limit) {
            return Err(invalid("recovery batch size must be between 1 and 128"));
        }
        if after.is_some_and(|cursor| cursor.scope != scope) {
            return Err(invalid("recovery cursor belongs to another scope"));
        }
        let predicate = match scope {
            ExpiredLeaseScope::Capture => "kind='recording'",
            ExpiredLeaseScope::NonCapture => "kind<>'recording'",
            ExpiredLeaseScope::Export => "kind='export'",
            ExpiredLeaseScope::Other => "kind NOT IN ('recording','export')",
        };
        self.read(|tx| {
            let mut stmt = tx.prepare(&format!(
                "SELECT task_id,owner_id,generation,fence,heartbeat_at_ms,lease_until_ms
                 FROM live_task WHERE owner_id IS NOT NULL
                   AND ({predicate})
                   AND (lease_until_ms<=?1 OR (kind='export' AND state='recovering'))
                   AND (?2 IS NULL OR (lease_until_ms,task_id)>(?2,?3))
                 ORDER BY lease_until_ms,task_id LIMIT ?4",
            ))?;
            let mut leases = stmt
                .query_map(
                    params![
                        now,
                        after.map(|cursor| cursor.deadline),
                        after.map(|cursor| cursor.task_id.as_str()),
                        limit + 1
                    ],
                    lease_row,
                )?
                .collect::<Result<Vec<_>, _>>()?;
            let next = if leases.len() > limit as usize {
                leases.pop();
                leases.last().map(|lease| ExpiredLeaseCursor {
                    scope,
                    deadline: lease.lease_until_ms,
                    task_id: lease.identity.task_id.clone(),
                })
            } else {
                None
            };
            Ok(ExpiredLeasePage { leases, next })
        })
    }

    fn expired_leases_matching(
        &self,
        now: i64,
        recording: Option<bool>,
    ) -> TaskResult<Vec<TaskLease>> {
        self.read(|tx| {
            let mut stmt = tx.prepare(
                "SELECT task_id,owner_id,generation,fence,heartbeat_at_ms,lease_until_ms
                FROM live_task WHERE owner_id IS NOT NULL
                AND (lease_until_ms<=?1 OR (kind='export' AND state='recovering'))
                AND (?2 IS NULL OR (kind='recording')=?2) ORDER BY lease_until_ms,task_id",
            )?;
            let rows = stmt.query_map(params![now, recording], lease_row)?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
    }

    pub fn recording_scope(&self, task_id: &str) -> TaskResult<Option<(String, String)>> {
        self.read(|tx| {
            Ok(tx
                .query_row(
                    "SELECT room_id,broadcast_id FROM live_broadcast_queue WHERE task_id=?1",
                    [task_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?)
        })
    }

    /// Call only while holding the matching writer guard and after a Reclaimed verdict.
    pub fn release_expired(&self, identity: &TaskFence, now: i64) -> TaskResult<TaskView> {
        self.write(|tx| release_expired_task(tx, identity, now))
    }
}

pub(crate) fn release_expired_task(
    tx: &Transaction<'_>,
    identity: &TaskFence,
    now: i64,
) -> TaskResult<TaskView> {
    let prior = current_lease(tx, identity)?;
    if prior.lease_until_ms > now {
        return Err(failure(
            ErrorCode::WriterUnverified,
            "the prior lease is still active",
        ));
    }
    if tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM live_file_intent WHERE task_id=?1 AND state='prepared')",
        [&identity.task_id],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(failure(
            ErrorCode::WriterUnverified,
            "file intents must be recovered before requeue",
        ));
    }
    let (cancelled, attempts_left): (bool, bool) = tx.query_row(
        "SELECT cancel_requested,attempt_count<max_attempts FROM live_task WHERE task_id=?1",
        [&identity.task_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let export_state: Option<String> = tx
        .query_row(
            "SELECT state FROM live_export WHERE task_id=?1",
            [&identity.task_id],
            |row| row.get(0),
        )
        .optional()?;
    let stop_mode: Option<String> = tx
        .query_row(
            "SELECT stop_mode FROM live_recording WHERE writer_task_id=?1",
            [&identity.task_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let state = match (export_state.as_deref(), stop_mode.as_deref()) {
        (Some("published"), _) => TaskState::Succeeded,
        (Some("partial" | "failed"), _) => TaskState::Failed,
        (_, Some("pause")) => TaskState::Paused,
        (_, Some("save_only" | "save_and_dispatch")) => TaskState::Cancelled,
        _ if cancelled => TaskState::Cancelled,
        _ if attempts_left => TaskState::Queued,
        _ => TaskState::Failed,
    };
    let interruption = failure(ErrorCode::LeaseExpired, "previous worker was interrupted");
    write_completion(
        tx,
        &identity.task_id,
        state,
        Some(&interruption),
        None,
        false,
        now,
    )?;
    task(tx, &identity.task_id)
}

pub(crate) fn checkpoint_task(
    tx: &Transaction<'_>,
    identity: &TaskFence,
    checkpoint: &Checkpoint,
    draining: bool,
    now: i64,
) -> TaskResult<CheckpointDecision> {
    require_revision(checkpoint.version)?;
    validate_fence(tx, identity, now)?;
    let view = task(tx, &identity.task_id)?;
    let decision = if view.cancel_requested {
        CheckpointDecision::Cancel
    } else if draining {
        CheckpointDecision::Drain
    } else if matches!(view.kind, TaskKind::Transcribe | TaskKind::Export)
        && tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM live_task WHERE kind='recording' AND (
                       state IN ('running','stopping','recovering') OR
                       (state='queued' AND (retry_at_ms IS NULL OR retry_at_ms<=?1))))",
            [now],
            |row| row.get(0),
        )?
    {
        CheckpointDecision::Yield
    } else {
        CheckpointDecision::Continue
    };
    tx.execute("UPDATE live_task SET checkpoint_json=?2,updated_at_ms=max(updated_at_ms,?3),revision=revision+1
                        WHERE task_id=?1", params![identity.task_id, json(checkpoint)?, now])?;
    append_event(
        tx,
        &identity.task_id,
        "checkpoint",
        &json!({ "version": checkpoint.version }),
        now,
    )?;
    Ok(decision)
}

pub(crate) fn finish_task(
    tx: &Transaction<'_>,
    identity: &TaskFence,
    completion: WorkCompletion,
    error: Option<&TaskError>,
    now: i64,
) -> TaskResult<TaskView> {
    validate_fence(tx, identity, now)?;
    if tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM live_file_intent WHERE task_id=?1 AND state='prepared')",
        [&identity.task_id],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(failure(
            ErrorCode::PublicationConflict,
            "prepared files must be reconciled before worker finish",
        ));
    }
    let view = task(tx, &identity.task_id)?;
    let (attempts, max_attempts): (u32, u32) = tx.query_row(
        "SELECT attempt_count,max_attempts FROM live_task WHERE task_id=?1",
        [&identity.task_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let state = match completion {
        WorkCompletion::Succeeded => TaskState::Succeeded,
        WorkCompletion::Failed
            if error.is_some_and(|e| e.retryable)
                && attempts < max_attempts
                && !view.cancel_requested =>
        {
            TaskState::Queued
        }
        WorkCompletion::Failed => TaskState::Failed,
        WorkCompletion::Cancelled => TaskState::Cancelled,
        WorkCompletion::Yielded => TaskState::Queued,
        WorkCompletion::Paused => TaskState::Paused,
    };
    let retry = error.and_then(|value| value.retry_at_ms);
    let refund = matches!(completion, WorkCompletion::Yielded | WorkCompletion::Paused);
    write_completion(tx, &identity.task_id, state, error, retry, refund, now)?;
    task(tx, &identity.task_id)
}

fn cancel_task(tx: &Transaction<'_>, task_id: &str, now: i64) -> TaskResult<TaskView> {
    let view = task(tx, task_id)?;
    match view.state {
        TaskState::Running | TaskState::Stopping | TaskState::Recovering => {
            if !view.cancel_requested {
                tx.execute(
                            "UPDATE live_task SET cancel_requested=1,state=CASE WHEN state='recovering' THEN state ELSE 'stopping' END,
                              updated_at_ms=max(updated_at_ms,?2),revision=revision+1 WHERE task_id=?1",
                            params![task_id, now],
                        )?;
                append_event(tx, task_id, "cancel_requested", &Value::Null, now)?;
            }
        }
        TaskState::Queued | TaskState::Paused => {
            write_completion(tx, task_id, TaskState::Cancelled, None, None, false, now)?;
        }
        TaskState::Succeeded | TaskState::Failed | TaskState::Cancelled => {}
    }
    task(tx, task_id)
}

fn stop_recording(
    tx: &Transaction<'_>,
    recording_id: &str,
    mode: &str,
    now: i64,
) -> TaskResult<RecordingView> {
    if !matches!(mode, "pause" | "save_only" | "save_and_dispatch") {
        return Err(invalid("invalid stop mode"));
    }
    let current = recording(tx, recording_id)?;
    let task_id: String = tx.query_row(
        "SELECT task_id FROM live_broadcast_queue WHERE room_id=?1 AND broadcast_id=?2",
        (&current.room_id, &current.broadcast_id),
        |row| row.get(0),
    )?;
    let task_state = task(tx, &task_id)?.state;
    match task_state {
        TaskState::Running
        | TaskState::Stopping
        | TaskState::Recovering
        | TaskState::Queued
        | TaskState::Paused => {
            let changed = tx.execute(
                        "UPDATE live_recording SET stop_mode=?2,revision=revision+1 WHERE recording_id=?1 AND stop_mode IS NULL",
                        (recording_id,mode),
                    )?;
            if changed != 0 {
                if matches!(task_state, TaskState::Queued | TaskState::Paused) {
                    let state = if mode == "pause" {
                        TaskState::Paused
                    } else {
                        TaskState::Cancelled
                    };
                    write_completion(tx, &task_id, state, None, None, false, now)?;
                } else {
                    tx.execute("UPDATE live_task SET cancel_requested=1,state=CASE WHEN state='recovering' THEN state ELSE 'stopping' END,
                                updated_at_ms=max(updated_at_ms,?2),revision=revision+1 WHERE task_id=?1",
                                params![task_id,now])?;
                    append_event(
                        tx,
                        &task_id,
                        "recording_stop_requested",
                        &json!({ "recording_id": recording_id }),
                        now,
                    )?;
                }
            }
        }
        TaskState::Succeeded | TaskState::Failed | TaskState::Cancelled => {}
    }
    recording(tx, recording_id)
}

fn submission_hash(request: &TaskSubmission) -> TaskResult<String> {
    canonical_hash(&(
        request.kind,
        request.input_version,
        &request.input,
        request.max_attempts,
    ))
}

pub(crate) fn submit(
    tx: &Transaction<'_>,
    request: &TaskSubmission,
    now: i64,
) -> TaskResult<SubmissionReceipt> {
    required_id(&request.request_id)?;
    require_revision(request.input_version)?;
    if request.max_attempts == 0 || now < 0 {
        return Err(invalid("invalid task attempts or time"));
    }
    let hash = submission_hash(request)?;
    let prior: Option<(String, String, TaskState)> = tx
        .query_row(
            "SELECT task_id,parameters_sha256,state FROM live_task WHERE request_id=?1",
            [&request.request_id],
            |row| Ok((row.get(0)?, row.get(1)?, sql_enum(row, 2)?)),
        )
        .optional()?;
    if let Some((task_id, prior_hash, state)) = prior {
        if prior_hash != hash {
            return Err(failure(
                ErrorCode::RequestConflict,
                "request ID already used with different parameters",
            ));
        }
        return Ok(SubmissionReceipt {
            task_id,
            state,
            created: false,
        });
    }
    let task_id = random_id(tx)?;
    tx.execute(
        "INSERT INTO live_task(task_id,request_id,parameters_sha256,kind,priority,state,input_json,input_version,
            max_attempts,created_at_ms,updated_at_ms) VALUES(?1,?2,?3,?4,?5,'queued',?6,?7,?8,?9,?9)",
        params![task_id,request.request_id,hash,enum_sql(request.kind)?,request.kind.priority(),
            json(&request.input)?,request.input_version,request.max_attempts,now],
    )?;
    append_event(
        tx,
        &task_id,
        "queued",
        &json!({ "kind": request.kind }),
        now,
    )?;
    Ok(SubmissionReceipt {
        task_id,
        state: TaskState::Queued,
        created: true,
    })
}

pub(crate) fn missing(subject: &str) -> TaskError {
    failure(ErrorCode::NotFound, &format!("{subject} not found"))
}

pub(crate) fn task(db: &Connection, task_id: &str) -> TaskResult<TaskView> {
    db.query_row(
        &format!("SELECT {TASK_COLUMNS} FROM live_task WHERE task_id=?1"),
        [task_id],
        task_row,
    )
    .optional()?
    .ok_or_else(|| missing("task"))
}

pub(crate) fn active_tasks(db: &Connection) -> TaskResult<Vec<TaskView>> {
    let mut stmt = db.prepare(&format!("SELECT {TASK_COLUMNS} FROM live_task
        WHERE state IN ('queued','running','stopping','recovering','paused') ORDER BY priority DESC,created_at_ms,task_id"))?;
    Ok(stmt
        .query_map([], task_row)?
        .collect::<Result<Vec<_>, _>>()?)
}

pub(crate) fn task_row(row: &Row<'_>) -> rusqlite::Result<TaskView> {
    Ok(TaskView {
        task_id: row.get(0)?,
        kind: sql_enum(row, 1)?,
        state: sql_enum(row, 2)?,
        revision: row.get(3)?,
        retry_at_ms: row.get(4)?,
        cancel_requested: row.get(5)?,
        checkpoint: optional_json(row, 6)?,
        error: optional_json(row, 7)?,
    })
}

pub(crate) fn recording(db: &Connection, recording_id: &str) -> TaskResult<RecordingView> {
    db.query_row(
        &format!("SELECT {RECORDING_COLUMNS} FROM live_recording WHERE recording_id=?1"),
        [recording_id],
        recording_row,
    )
    .optional()?
    .ok_or_else(|| missing("recording"))
}

pub(crate) fn recording_views(db: &Connection) -> TaskResult<Vec<RecordingView>> {
    let mut stmt = db.prepare(&format!(
        "SELECT {RECORDING_COLUMNS} FROM live_recording ORDER BY recording_id"
    ))?;
    Ok(stmt
        .query_map([], recording_row)?
        .collect::<Result<Vec<_>, _>>()?)
}

fn recording_row(row: &Row<'_>) -> rusqlite::Result<RecordingView> {
    Ok(RecordingView {
        recording_id: row.get(0)?,
        room_id: row.get(1)?,
        broadcast_id: row.get(2)?,
        revision: row.get(3)?,
        state: sql_enum(row, 4)?,
        attempt: row.get(5)?,
        next_segment: row.get(6)?,
        last_write_at_ms: row.get(7)?,
        error: optional_json(row, 8)?,
    })
}

fn lease_row(row: &Row<'_>) -> rusqlite::Result<TaskLease> {
    Ok(TaskLease {
        identity: TaskFence {
            task_id: row.get(0)?,
            owner_id: row.get(1)?,
            generation: row.get(2)?,
            fence: row.get(3)?,
        },
        heartbeat_at_ms: row.get(4)?,
        lease_until_ms: row.get(5)?,
    })
}

pub(crate) fn current_lease(db: &Connection, identity: &TaskFence) -> TaskResult<TaskLease> {
    lease_status(db, identity).map(|(lease, _)| lease)
}

fn lease_status(db: &Connection, identity: &TaskFence) -> TaskResult<(TaskLease, bool)> {
    db.query_row(
        "SELECT task_id,owner_id,generation,fence,heartbeat_at_ms,lease_until_ms,
            kind='export' AND state='recovering' FROM live_task
         WHERE task_id=?1 AND owner_id=?2 AND generation=?3 AND fence=?4",
        params![
            identity.task_id,
            identity.owner_id,
            identity.generation,
            identity.fence
        ],
        |row| Ok((lease_row(row)?, row.get(6)?)),
    )
    .optional()?
    .ok_or_else(|| failure(ErrorCode::StaleFence, "task fence is no longer current"))
}

pub(crate) fn validate_fence(
    db: &Connection,
    identity: &TaskFence,
    now: i64,
) -> TaskResult<TaskLease> {
    let (lease, export_recovering) = lease_status(db, identity)?;
    if export_recovering {
        return Err(failure(
            ErrorCode::StaleFence,
            "export fence handed off to recovery",
        ));
    }
    if lease.lease_until_ms <= now {
        return Err(failure(ErrorCode::LeaseExpired, "task lease expired"));
    }
    Ok(lease)
}

pub(crate) fn write_completion(
    tx: &Transaction<'_>,
    task_id: &str,
    state: TaskState,
    error: Option<&TaskError>,
    retry: Option<i64>,
    refund: bool,
    now: i64,
) -> TaskResult<()> {
    let error = error.map(json).transpose()?;
    tx.execute(
        "UPDATE live_task SET state=?2,error_json=?3,retry_at_ms=?4,revision=revision+1,updated_at_ms=max(updated_at_ms,?5),
         attempt_count=attempt_count-CASE WHEN ?6 AND attempt_count>0 THEN 1 ELSE 0 END,
         owner_id=NULL,fence=NULL,heartbeat_at_ms=NULL,lease_until_ms=NULL WHERE task_id=?1",
        params![task_id,enum_sql(state)?,error,retry,now,refund],
    )?;
    tx.execute(
        "UPDATE live_recording SET writer_task_id=NULL,writer_owner=NULL,writer_generation=NULL,writer_fence=NULL,
         state=CASE
           WHEN stop_mode IN ('save_only','save_and_dispatch') THEN 'stopped'
           WHEN stop_mode='pause' OR ?2='paused' THEN 'paused'
           WHEN ?2='succeeded' THEN 'complete' WHEN ?2='cancelled' THEN 'stopped'
           WHEN ?2='queued' AND ?3 IS NOT NULL THEN 'backoff' ELSE 'interrupted' END,
         retry_at_ms=?3,error_json=?4,revision=revision+1
         WHERE (room_id,broadcast_id)=(SELECT room_id,broadcast_id FROM live_broadcast_queue WHERE task_id=?1)",
        params![task_id,enum_sql(state)?,retry,error],
    )?;
    tx.execute(
        "UPDATE live_broadcast_queue SET state=CASE
        WHEN ?2='succeeded' THEN 'finished' WHEN ?2='cancelled' THEN 'stopped' ELSE 'queued' END
        WHERE task_id=?1",
        params![task_id, enum_sql(state)?],
    )?;
    let export_state = match state {
        TaskState::Failed => Some("failed"),
        TaskState::Cancelled => Some("cancelled"),
        TaskState::Queued | TaskState::Paused => Some("reserved"),
        _ => None,
    };
    if let Some(export_state) = export_state {
        tx.execute(
            "UPDATE live_export SET state=?2 WHERE task_id=?1 AND state IN ('reserved','generating')",
            params![task_id, export_state],
        )?;
    }
    append_event(tx, task_id, "task_state", &json!({ "state": state }), now)?;
    Ok(())
}

fn replay_confirmed_session(
    tx: &Connection,
    room: &str,
    request_id: &str,
    confirmation_hash: &str,
) -> TaskResult<Option<SubmissionReceipt>> {
    let prior = tx
        .query_row(
            "SELECT t.task_id,t.state,q.room_id,q.identity_source,t.input_version,
         json_extract(t.input_json,'$.manual.confirmation_hash')
         FROM live_task t LEFT JOIN live_broadcast_queue q USING(task_id) WHERE t.request_id=?1",
            [request_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    sql_enum::<TaskState>(row, 1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, u64>(4)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            },
        )
        .optional()?;
    let Some((task_id, state, stored_room, identity, version, hash)) = prior else {
        return Ok(None);
    };
    if identity.as_deref() != Some("confirmed_session")
        || version != 2
        || stored_room.as_deref() != Some(room)
        || hash.as_deref() != Some(confirmation_hash)
    {
        return Err(failure(
            ErrorCode::RequestConflict,
            "recording request already used",
        ));
    }
    Ok(Some(SubmissionReceipt {
        task_id,
        state,
        created: false,
    }))
}
