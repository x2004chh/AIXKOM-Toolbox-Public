use crate::{
    db::*,
    events::append_event,
    management::{expect_revision, mutation},
    queue::{missing, submit, task},
    *,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// None for a media entry denotes no completed track at approval.
pub type ApprovedTranscriptIds = BTreeMap<String, Option<String>>;
const LEGACY_PLAN_HASH: u32 = 1;
const FROZEN_PLAN_HASH: u32 = 2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredReviewDraft {
    pub task_id: String,
    pub project_id: String,
    pub media_id: String,
    pub transcript_id: String,
    pub rule_version_id: String,
    pub plan: Value,
    pub operator_id: String,
    pub evidence_segment_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum StoredReviewChange {
    Edit(Value),
    Approve,
    Reject,
    Undo(u64),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredReviewUpdate {
    pub task_id: String,
    pub review_id: String,
    pub expected_revision: u64,
    pub operator_id: String,
    pub change: StoredReviewChange,
    pub evidence_segment_ids: Vec<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredReviewReceipt {
    pub review_id: String,
    pub revision: u64,
    pub plan_version: u64,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredApprovedPlan {
    pub review_id: String,
    pub review_revision: u64,
    pub transcript_id: String,
    pub rule_version_id: String,
    pub plan_sha256: String,
    pub plan: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportSubmission {
    pub review_id: String,
    pub review_revision: u64,
    /// A host-issued key representing a normalized and approved final directory.
    pub destination_key: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportReceipt {
    pub export_id: String,
    pub task_id: String,
    pub request_id: String,
    pub review_id: String,
    pub review_revision: u64,
    pub plan_sha256: String,
    pub destination_key: String,
    pub state: String,
    pub items: Vec<ExportItemReceipt>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportItemReceipt {
    pub item_no: u64,
    pub relative_path: String,
    pub kind: String,
    pub state: String,
    pub sha256: Option<String>,
    pub file_bytes: Option<u64>,
    pub verification: Option<Value>,
    pub error: Option<TaskError>,
}

impl LiveclipStore {
    pub fn create_review(
        &self,
        request: Option<&RevisionRequest>,
        draft: &StoredReviewDraft,
        now: i64,
    ) -> TaskResult<StoredReviewReceipt> {
        self.write(|tx|{
            let apply=||{
                task(tx,&draft.task_id)?;
                validate_review_inputs(tx,&draft.media_id,&draft.transcript_id,&draft.rule_version_id)?;
                let review_id=random_id(tx)?;
                tx.execute("INSERT INTO live_review(review_id,project_id,media_id,transcript_id,rule_version_id,
                    revision,plan_version,state,source_task_id) VALUES(?1,?2,?3,?4,?5,1,1,'draft',?6)",
                    params![review_id,draft.project_id,draft.media_id,draft.transcript_id,draft.rule_version_id,draft.task_id])?;
                let mut plan=draft.plan.clone();
                validate_plan(tx,&mut plan,1)?;
                let receipt=StoredReviewReceipt{review_id,revision:1,plan_version:1,state:"draft".into()};
                insert_history(tx,&receipt,&ReviewHistory{plan,transcript_id:draft.transcript_id.clone(),
                    rule_version_id:draft.rule_version_id.clone(),action:"created".into()},
                    &DecisionMeta{operator_id:&draft.operator_id,evidence:&draft.evidence_segment_ids,reason:"",undo:None,now})?;
                append_event(tx,&draft.task_id,"review_created",&json!({"review_id":receipt.review_id,"revision":1}),now)?;
                Ok(receipt)
            };
            if let Some(request)=request{
                expect_revision(request,0)?;
                mutation(tx,request,TaskKind::Rules,"review_create",draft,now,apply)
            }else{apply()}
        })
    }

    pub fn revise_review(
        &self,
        request: Option<&RevisionRequest>,
        update: &StoredReviewUpdate,
        now: i64,
    ) -> TaskResult<StoredReviewReceipt> {
        self.write(|tx| {
            let apply = || revise(tx, update, now);
            if let Some(request) = request {
                if request.expected_revision != update.expected_revision {
                    return Err(invalid("inconsistent expected revision"));
                }
                mutation(
                    tx,
                    request,
                    TaskKind::Rules,
                    "review_update",
                    update,
                    now,
                    apply,
                )
            } else {
                apply()
            }
        })
    }

    pub fn approved_plan(&self, review_id: &str, revision: u64) -> TaskResult<StoredApprovedPlan> {
        self.read(|tx| approved(tx, review_id, revision))
    }

    /// None denotes a legacy approval. Read its primary transcript from the approval row.
    pub fn approved_transcript_ids(
        &self,
        review_id: &str,
        revision: u64,
    ) -> TaskResult<Option<ApprovedTranscriptIds>> {
        self.read(|tx| {
            let (plan, version) = approved_record(tx, review_id, revision)?;
            verify_approved_hash(&plan, version)?;
            selected_ids(&plan.plan, version)
        })
    }

    pub fn review(&self, review_id: &str) -> TaskResult<StoredReviewReceipt> {
        self.read(|tx| review(tx, review_id))
    }

    pub fn submit_export(
        &self,
        command: &RevisionRequest,
        export: &ExportSubmission,
        now: i64,
    ) -> TaskResult<SubmissionReceipt> {
        required_id(&export.destination_key)?;
        if command.expected_revision != export.review_revision {
            return Err(invalid("inconsistent expected revision"));
        }
        let request = TaskSubmission {
            request_id: command.request_id.clone(),
            kind: TaskKind::Export,
            input_version: 1,
            max_attempts: 3,
            input: serde_json::to_value(export)?,
        };
        self.write(|tx|{
            let receipt=submit(tx,&request,now)?;
            if !receipt.created {
                export_receipt(tx,&receipt.task_id)?;
                return Ok(receipt);
            }
            let current=review(tx,&export.review_id)?;
            expect_revision(command,current.revision)?;
            let plan=approved(tx,&export.review_id,export.review_revision)?;
            if tx.query_row("SELECT EXISTS(SELECT 1 FROM live_export WHERE destination_key=?1)",[&export.destination_key],|r|r.get::<_,bool>(0))? {
                return Err(failure(ErrorCode::PublicationConflict,"export destination already reserved"));
            }
            tx.execute("INSERT INTO live_export(export_id,task_id,request_id,review_id,review_revision,plan_sha256,
                destination_key,state) VALUES(?1,?2,?3,?4,?5,?6,?7,'reserved')",
                params![random_id(tx)?,receipt.task_id,command.request_id,export.review_id,
                    export.review_revision,plan.plan_sha256,export.destination_key])?;
            Ok(receipt)
        })
    }

    pub fn export_receipt(&self, task_id: &str) -> TaskResult<ExportReceipt> {
        self.read(|tx| export_receipt(tx, task_id))
    }

    pub fn exports(&self) -> TaskResult<Vec<ExportReceipt>> {
        self.read(|tx| {
            let mut stmt = tx.prepare(
                "SELECT e.task_id FROM live_export e JOIN live_task t USING(task_id)
                ORDER BY t.created_at_ms DESC,e.task_id",
            )?;
            let ids = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            ids.iter().map(|id| export_receipt(tx, id)).collect()
        })
    }
}

fn revise(
    tx: &Transaction<'_>,
    update: &StoredReviewUpdate,
    now: i64,
) -> TaskResult<StoredReviewReceipt> {
    task(tx, &update.task_id)?;
    let current = review(tx, &update.review_id)?;
    if update.expected_revision != current.revision {
        return Err(failure(
            ErrorCode::RevisionConflict,
            "review revision changed",
        ));
    }
    let mut history = history(tx, &update.review_id, current.revision)?;
    let revision = next_counter(current.revision)?;
    let (state, version, undo) = match &update.change {
        StoredReviewChange::Edit(plan) => {
            let version = next_counter(current.plan_version)?;
            history.plan = plan.clone();
            validate_plan(tx, &mut history.plan, version)?;
            history.action = "edited".into();
            ("draft", version, None)
        }
        StoredReviewChange::Approve => {
            if current.state != "draft" {
                return Err(invalid("review must be a draft before approval"));
            }
            freeze_transcript_ids(tx, &update.review_id, &mut history)?;
            history.action = "approved".into();
            ("approved", current.plan_version, None)
        }
        StoredReviewChange::Reject => {
            if current.state != "draft" {
                return Err(invalid("review must be a draft before rejection"));
            }
            history.action = "rejected".into();
            ("rejected", current.plan_version, None)
        }
        StoredReviewChange::Undo(target) => {
            if *target >= current.revision {
                return Err(invalid("undo target must precede the current revision"));
            }
            history = self::history(tx, &update.review_id, *target)?;
            let version = next_counter(current.plan_version)?;
            validate_plan(tx, &mut history.plan, version)?;
            history.action = "undone".into();
            ("draft", version, Some(*target))
        }
    };
    let receipt = StoredReviewReceipt {
        review_id: update.review_id.clone(),
        revision,
        plan_version: version,
        state: state.into(),
    };
    let count=tx.execute("UPDATE live_review SET revision=?2,plan_version=?3,state=?4,transcript_id=?5,rule_version_id=?6
        WHERE review_id=?1 AND revision=?7",
        params![update.review_id,revision,version,state,history.transcript_id,history.rule_version_id,update.expected_revision])?;
    if count != 1 {
        return Err(failure(
            ErrorCode::RevisionConflict,
            "review revision changed",
        ));
    }
    insert_history(
        tx,
        &receipt,
        &history,
        &DecisionMeta {
            operator_id: &update.operator_id,
            evidence: &update.evidence_segment_ids,
            reason: &update.reason,
            undo,
            now,
        },
    )?;
    append_event(
        tx,
        &update.task_id,
        "review_revision",
        &json!({"review_id":update.review_id,"revision":revision,"state":state}),
        now,
    )?;
    Ok(receipt)
}

struct DecisionMeta<'a> {
    operator_id: &'a str,
    evidence: &'a [String],
    reason: &'a str,
    undo: Option<u64>,
    now: i64,
}

struct ReviewHistory {
    plan: Value,
    transcript_id: String,
    rule_version_id: String,
    action: String,
}

fn review(db: &Connection, id: &str) -> TaskResult<StoredReviewReceipt> {
    db.query_row(
        "SELECT revision,plan_version,state FROM live_review WHERE review_id=?1",
        [id],
        |r| {
            Ok(StoredReviewReceipt {
                review_id: id.into(),
                revision: r.get(0)?,
                plan_version: r.get(1)?,
                state: r.get(2)?,
            })
        },
    )
    .optional()?
    .ok_or_else(|| missing("review"))
}

fn history(db: &Connection, id: &str, revision: u64) -> TaskResult<ReviewHistory> {
    db.query_row("SELECT plan_json,transcript_id,rule_version_id,action FROM live_review_event WHERE review_id=?1 AND revision=?2",
        params![id,revision],|r|Ok(ReviewHistory{plan:from_json(r,0)?,transcript_id:r.get(1)?,rule_version_id:r.get(2)?,action:r.get(3)?}))
        .optional()?.ok_or_else(||missing("review revision"))
}

fn insert_history(
    tx: &Transaction<'_>,
    receipt: &StoredReviewReceipt,
    history: &ReviewHistory,
    decision: &DecisionMeta<'_>,
) -> TaskResult<()> {
    required_id(decision.operator_id)?;
    let hash_version = if history.action == "approved" {
        FROZEN_PLAN_HASH
    } else {
        LEGACY_PLAN_HASH
    };
    let hash = plan_hash(&history.plan, hash_version)?;
    tx.execute("INSERT INTO live_review_event(review_id,revision,plan_version,plan_sha256,plan_json,transcript_id,
        rule_version_id,action,operator_id,decided_at_ms,evidence_json,reason,undo_revision,plan_hash_version)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
        params![receipt.review_id,receipt.revision,receipt.plan_version,hash,json(&history.plan)?,
            history.transcript_id,history.rule_version_id,history.action,decision.operator_id,decision.now,
            json(&decision.evidence)?,decision.reason,decision.undo,hash_version])?;
    Ok(())
}

fn validate_review_inputs(
    tx: &Transaction<'_>,
    media_id: &str,
    transcript_id: &str,
    rule_version_id: &str,
) -> TaskResult<()> {
    if !tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM live_media m JOIN live_transcript t USING(media_id)
        JOIN live_rule_version r ON r.rule_version_id=?3 WHERE m.media_id=?1 AND t.transcript_id=?2
        AND m.seal_state='sealed' AND t.state='complete')",
        params![media_id, transcript_id, rule_version_id],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(invalid(
            "review requires sealed media, complete transcript and a rule version",
        ));
    }
    Ok(())
}

fn validate_plan(tx: &Transaction<'_>, plan: &mut Value, version: u64) -> TaskResult<()> {
    let object = plan
        .as_object_mut()
        .ok_or_else(|| invalid("invalid review plan"))?;
    object.insert("version".into(), json!(version));
    let segments = object
        .get("segments")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
        .ok_or_else(|| invalid("review plan requires segments"))?;
    for segment in segments {
        let id = segment["media_id"]
            .as_str()
            .ok_or_else(|| invalid("missing media ID"))?;
        let sha = segment["media_sha256"]
            .as_str()
            .ok_or_else(|| invalid("missing media hash"))?;
        let start = segment["source"]["start_ms"]
            .as_u64()
            .ok_or_else(|| invalid("missing segment start"))?;
        let end = segment["source"]["end_ms"]
            .as_u64()
            .ok_or_else(|| invalid("missing segment end"))?;
        let duration=tx.query_row("SELECT duration_ms FROM live_media WHERE media_id=?1 AND content_sha256=?2 AND seal_state='sealed'",
            (id,sha),|r|r.get::<_,u64>(0)).optional()?.ok_or_else(||missing("verified plan media"))?;
        if start >= end || end > duration {
            return Err(invalid("segment lies outside sealed media"));
        }
    }
    Ok(())
}

pub(crate) fn plan_media_ids(plan: &Value) -> TaskResult<BTreeSet<&str>> {
    plan["segments"]
        .as_array()
        .filter(|segments| !segments.is_empty())
        .ok_or_else(|| invalid("review plan requires segments"))?
        .iter()
        .map(|segment| {
            segment["media_id"]
                .as_str()
                .ok_or_else(|| invalid("missing media ID"))
        })
        .collect()
}

fn freeze_transcript_ids(
    tx: &Transaction<'_>,
    review_id: &str,
    history: &mut ReviewHistory,
) -> TaskResult<()> {
    let (project, primary): (String, String) = tx.query_row(
        "SELECT project_id,media_id FROM live_review WHERE review_id=?1",
        [review_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if let Some(ids) = history.plan["settings"].get("transcript_ids") {
        let ids: ApprovedTranscriptIds = serde_json::from_value(ids.clone())?;
        if ids
            .get(&primary)
            .is_some_and(|id| id.as_deref() != Some(&history.transcript_id))
        {
            return Err(invalid(
                "primary transcript conflicts with the approval row",
            ));
        }
    }
    validate_review_inputs(
        tx,
        &primary,
        &history.transcript_id,
        &history.rule_version_id,
    )?;
    let mut frozen = ApprovedTranscriptIds::new();
    for media_id in plan_media_ids(&history.plan)?
        .into_iter()
        .chain([primary.as_str()])
    {
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM live_project_media WHERE project_id=?1 AND media_id=?2)",
            (&project, media_id),
            |row| row.get::<_, bool>(0),
        )? {
            return Err(invalid("plan medium does not belong to the review project"));
        }
        let id =
            if media_id == primary {
                Some(history.transcript_id.clone())
            } else {
                tx.query_row(
                "SELECT transcript_id FROM live_transcript WHERE media_id=?1 AND state='complete'
                 ORDER BY completed_order DESC,rowid DESC LIMIT 1",
                [media_id], |row| row.get(0),
            ).optional()?
            };
        frozen.insert(media_id.to_owned(), id);
    }
    let settings = &mut history.plan["settings"];
    if settings.is_null() {
        *settings = json!({});
    }
    settings
        .as_object_mut()
        .ok_or_else(|| invalid("invalid review settings"))?
        .insert("transcript_ids".into(), serde_json::to_value(frozen)?);
    Ok(())
}

fn plan_hash(plan: &Value, version: u32) -> TaskResult<String> {
    match version {
        LEGACY_PLAN_HASH => canonical_hash(plan),
        FROZEN_PLAN_HASH => canonical_hash(&("liveclip-approved-plan", version, plan)),
        _ => Err(invalid("unknown plan hash version")),
    }
}

pub(crate) fn verify_approved_hash(plan: &StoredApprovedPlan, version: u32) -> TaskResult<()> {
    if plan_hash(&plan.plan, version)? != plan.plan_sha256 {
        return Err(failure(
            ErrorCode::VerificationFailed,
            "approved plan hash does not match",
        ));
    }
    Ok(())
}

pub(crate) fn selected_ids(
    plan: &Value,
    version: u32,
) -> TaskResult<Option<ApprovedTranscriptIds>> {
    match version {
        LEGACY_PLAN_HASH => Ok(None),
        FROZEN_PLAN_HASH => Ok(Some(serde_json::from_value(
            plan["settings"]["transcript_ids"].clone(),
        )?)),
        _ => Err(invalid("unknown plan hash version")),
    }
}

fn approved(db: &Connection, id: &str, revision: u64) -> TaskResult<StoredApprovedPlan> {
    let (plan, version) = approved_record(db, id, revision)?;
    verify_approved_hash(&plan, version)?;
    Ok(plan)
}

pub(crate) fn approved_record(
    db: &Connection,
    id: &str,
    revision: u64,
) -> TaskResult<(StoredApprovedPlan, u32)> {
    let (plan, version, action) = db
        .query_row(
            "SELECT transcript_id,rule_version_id,plan_sha256,plan_json,plan_hash_version,action
         FROM live_review_event WHERE review_id=?1 AND revision=?2",
            (id, revision),
            |row| {
                Ok((
                    StoredApprovedPlan {
                        review_id: id.into(),
                        review_revision: revision,
                        transcript_id: row.get(0)?,
                        rule_version_id: row.get(1)?,
                        plan_sha256: row.get(2)?,
                        plan: from_json(row, 3)?,
                    },
                    row.get(4)?,
                    row.get::<_, String>(5)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| missing("review revision"))?;
    if action != "approved" {
        return Err(invalid("review revision is not approved"));
    }
    Ok((plan, version))
}

pub(crate) fn export_receipt(db: &Connection, task_id: &str) -> TaskResult<ExportReceipt> {
    let mut receipt=db.query_row("SELECT export_id,request_id,review_id,review_revision,plan_sha256,destination_key,state
        FROM live_export WHERE task_id=?1",[task_id],|r|Ok(ExportReceipt{export_id:r.get(0)?,task_id:task_id.into(),
        request_id:r.get(1)?,review_id:r.get(2)?,review_revision:r.get(3)?,plan_sha256:r.get(4)?,
        destination_key:r.get(5)?,state:r.get(6)?,items:Vec::new()})).optional()?.ok_or_else(||missing("export"))?;
    let mut stmt=db.prepare("SELECT item_no,relative_path,kind,state,content_sha256,file_bytes,verification_json,error_json
        FROM live_export_item WHERE export_id=?1 ORDER BY item_no")?;
    receipt.items = stmt
        .query_map([&receipt.export_id], |r| {
            Ok(ExportItemReceipt {
                item_no: r.get(0)?,
                relative_path: r.get(1)?,
                kind: r.get(2)?,
                state: r.get(3)?,
                sha256: r.get(4)?,
                file_bytes: r.get(5)?,
                verification: optional_json(r, 6)?,
                error: optional_json(r, 7)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(receipt)
}
