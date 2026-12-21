use crate::{
    db::*,
    management::{mutation, room},
    *,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const SOURCE_AUTHORIZATION_PREFIX: &str = "lc-source-";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceGrantMode {
    Provider,
    SessionOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceRevocationReason {
    Operator,
    Provider,
    Policy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceGrantChange {
    Grant(SourceGrantMode),
    Reauthorize(SourceGrantMode),
    Revoke(SourceRevocationReason),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceGrantRevision {
    pub authorization_id: String,
    pub reference: String,
    pub room_id: String,
    pub provider: String,
    pub room_key: String,
    pub revision: u64,
    pub mode: SourceGrantMode,
    pub enabled: bool,
    pub granted_at_ms: i64,
    pub revoked_at_ms: Option<i64>,
    pub revoked_revision: Option<u64>,
    pub revoked_reason: Option<SourceRevocationReason>,
}

pub struct ActiveSourceGrant {
    pub grant: SourceGrantRevision,
    pub armed: bool,
    pub room_revision: u64,
}

const OPERATION: &str = "native_source_authorization";
const COLUMNS: &str = "g.authorization_id,g.reference,g.room_id,g.provider,g.room_key,g.revision,
    g.mode,g.enabled,g.granted_at_ms,g.revoked_at_ms,g.revoked_revision,g.revoked_reason";

impl LiveclipStore {
    pub fn source_authorization_replay(
        &self,
        command: &RevisionRequest,
        room_id: &str,
        change: SourceGrantChange,
    ) -> TaskResult<Option<SourceGrantRevision>> {
        self.read(|db| {
            let row = db.query_row("SELECT parameters_sha256,state,checkpoint_json FROM live_task WHERE request_id=?1",
                [&command.request_id], |row| Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?,optional_json::<Checkpoint>(row,2)?))).optional()?;
            let Some((prior, state, checkpoint)) = row else { return Ok(None); };
            let input = json!({"operation":OPERATION,"expected_revision":command.expected_revision,"payload":[room_id,change]});
            let digest = canonical_hash(&(TaskKind::Monitor, 1_u64, &input, 1_u32))?;
            if digest != prior || state != "succeeded" {
                return Err(failure(ErrorCode::RequestConflict,"source authorization request already used"));
            }
            let result = checkpoint.ok_or_else(unavailable)?;
            Ok(Some(serde_json::from_value(result.position)?))
        })
    }

    /// Credentials cannot enter this transaction. Verification is made by the native provider.
    pub fn change_source_authorization(
        &self,
        command: &RevisionRequest,
        room_id: &str,
        change: SourceGrantChange,
        reference: &str,
        verified: Option<(&str, &str)>,
        now: i64,
    ) -> TaskResult<(SourceGrantRevision, bool)> {
        required_id(room_id)?;
        if !valid_reference(reference) {
            return Err(invalid("invalid native authorization reference"));
        }
        let mut applied = false;
        let result = self.write(|tx| mutation(tx, command, TaskKind::Monitor, OPERATION, &(room_id,change), now, || {
            let current = room(tx, room_id)?;
            let prior = current_grant(tx,room_id)?;
            let revision = prior.as_ref().map_or(0, |grant| grant.revision);
            if revision != command.expected_revision {
                return Err(failure(ErrorCode::RevisionConflict,"source authorization revision changed"));
            }
            let (mode, reason, granted_at_ms) = match change {
                SourceGrantChange::Grant(mode) if prior.is_none() => (mode, None, now),
                SourceGrantChange::Reauthorize(mode) if prior.is_some() => (mode, None, now),
                SourceGrantChange::Revoke(reason) => {
                    let grant = prior.as_ref().filter(|grant| grant.enabled).ok_or_else(unavailable)?;
                    (grant.mode, Some(reason), grant.granted_at_ms)
                }
                _ => return Err(failure(ErrorCode::RevisionConflict,"invalid source authorization transition")),
            };
            if reason.is_none() && (current.removed
                || verified != Some((current.settings.provider.as_str(), current.settings.room_key.as_str()))
                || !valid_identity(&current.settings.provider, &current.settings.room_key))
            {
                return Err(unavailable());
            }
            let authorization_id = match &prior {
                Some(grant) => grant.authorization_id.clone(),
                None => random_id(tx)?,
            };
            let revision = next_counter(revision)?;
            tx.execute("INSERT INTO live_source_authorization(room_id,authorization_id,provider,room_key,reference,
                revision,mode,enabled,granted_at_ms,revoked_at_ms,revoked_revision,revoked_reason)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                params![room_id,authorization_id,current.settings.provider,current.settings.room_key,reference,
                    revision,enum_sql(mode)?,reason.is_none(),granted_at_ms,reason.map(|_|now.max(granted_at_ms)),
                    reason.map(|_|revision),reason.map(enum_sql).transpose()?])?;
            tx.execute("UPDATE live_monitor SET source_ref=?2,revision=?3 WHERE room_id=?1",
                params![room_id,reference,next_counter(current.revision)?])?;
            applied = true;
            current_grant(tx,room_id)?.ok_or_else(unavailable)
        }))?;
        Ok((result, applied))
    }

    pub fn source_authorizations(&self) -> TaskResult<Vec<SourceGrantRevision>> {
        self.read(|db| {
            let mut stmt = db.prepare(&format!(
                "SELECT {COLUMNS} FROM live_source_authorization g WHERE revision=
                (SELECT max(revision) FROM live_source_authorization WHERE room_id=g.room_id)
                ORDER BY g.room_id"
            ))?;
            Ok(stmt.query_map([], grant_row)?.collect::<Result<_, _>>()?)
        })
    }

    pub fn active_source_grant(&self, reference: &str) -> TaskResult<ActiveSourceGrant> {
        self.read(|db| active_grant(db, reference))
    }
}

pub(crate) fn active_grant(db: &Connection, reference: &str) -> TaskResult<ActiveSourceGrant> {
    if !valid_reference(reference) {
        return Err(unavailable());
    }
    db.query_row(&format!(
        "SELECT {COLUMNS},m.armed,m.revision FROM live_source_authorization g JOIN live_monitor m
         ON m.room_id=g.room_id AND m.provider=g.provider AND m.room_key=g.room_key AND m.source_ref=g.reference
         WHERE g.reference=?1 AND g.enabled=1 AND COALESCE(json_extract(m.media_settings_json,'$.removed'),0)=0
           AND NOT EXISTS(SELECT 1 FROM live_source_authorization newer WHERE newer.room_id=g.room_id AND newer.revision>g.revision)"
    ), [reference], |r| Ok(ActiveSourceGrant { grant:grant_row(r)?, armed:r.get(12)?,room_revision:r.get(13)? }))
        .optional()?.ok_or_else(unavailable)
}

fn current_grant(db: &Connection, room_id: &str) -> TaskResult<Option<SourceGrantRevision>> {
    Ok(db.query_row(&format!("SELECT {COLUMNS} FROM live_source_authorization g WHERE room_id=?1 ORDER BY revision DESC LIMIT 1"),
        [room_id],grant_row).optional()?)
}

fn grant_row(r: &Row<'_>) -> rusqlite::Result<SourceGrantRevision> {
    let reason = r.get::<_, Option<String>>(11)?;
    Ok(SourceGrantRevision {
        authorization_id: r.get(0)?,
        reference: r.get(1)?,
        room_id: r.get(2)?,
        provider: r.get(3)?,
        room_key: r.get(4)?,
        revision: r.get(5)?,
        mode: sql_enum(r, 6)?,
        enabled: r.get(7)?,
        granted_at_ms: r.get(8)?,
        revoked_at_ms: r.get(9)?,
        revoked_revision: r.get(10)?,
        revoked_reason: if reason.is_some() {
            Some(sql_enum(r, 11)?)
        } else {
            None
        },
    })
}

fn valid_reference(reference: &str) -> bool {
    reference
        .strip_prefix(SOURCE_AUTHORIZATION_PREFIX)
        .is_some_and(|tail| {
            tail.len() == 32
                && tail
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

fn valid_identity(provider: &str, room_key: &str) -> bool {
    provider == "direct-hls"
        && (1..=256).contains(&room_key.len())
        && room_key
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.'))
}

fn unavailable() -> TaskError {
    failure(
        ErrorCode::SourceAuthorizationRequired,
        "liveclip_source_authorization_unavailable",
    )
}
