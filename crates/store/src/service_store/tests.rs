use super::*;
use crate::Store;
use std::sync::{Arc, Barrier};
mod probe;
mod round2;
use serde_json::{Value as Json, json};
fn batch_stage(value: &Json) -> BatchItemStage {
    match value.as_str().unwrap() {
        "skipped" => BatchItemStage::Skipped,
        "needs_draft" => BatchItemStage::NeedsDraft,
        "product_failed" => BatchItemStage::ProductFailed,
        "product_unavailable" => BatchItemStage::ProductUnavailable,
        "product_no_match" => BatchItemStage::ProductNoMatch,
        "submitted" => BatchItemStage::Submitted,
        "published_pause_pending" => BatchItemStage::PublishedPausePending,
        "published" => BatchItemStage::Published,
        _ => panic!("unknown fixture stage"),
    }
}
pub(super) trait Evidence {
    fn evidence(&self) -> Json;
}
pub(super) fn cell_json(cell: &SqlCell) -> Json {
    match cell {
        SqlCell::Null => json!({"type":"null","value":null}),
        SqlCell::Integer(v) => json!({"type":"integer","value":v}),
        SqlCell::Real(v) => json!({"type":"real","value":v}),
        SqlCell::Text(v) => json!({"type":"text","value":v}),
        SqlCell::Blob(v) => json!({"type":"blob","value":v}),
    }
}
impl<T: Evidence> Evidence for Vec<T> {
    fn evidence(&self) -> Json {
        Json::Array(self.iter().map(Evidence::evidence).collect())
    }
}
impl<T: Evidence> Evidence for Option<T> {
    fn evidence(&self) -> Json {
        self.as_ref().map(Evidence::evidence).unwrap_or(Json::Null)
    }
}
impl Evidence for SqlCell {
    fn evidence(&self) -> Json {
        cell_json(self)
    }
}
impl Evidence for usize {
    fn evidence(&self) -> Json {
        json!(self)
    }
}
impl Evidence for bool {
    fn evidence(&self) -> Json {
        json!(self)
    }
}
macro_rules! evidence_fields {($ty:ty,$($field:ident),+)=>{impl Evidence for $ty {fn evidence(&self)->Json {json!({$(stringify!($field):self.$field.evidence()),+})}}};}
evidence_fields!(ApiDeleteCounts, creations, groups);
evidence_fields!(ApiArchiveCounts, archived, deleted);
evidence_fields!(ApiScopeCounts, replaced, removed_pending);
evidence_fields!(ApiReleaseCounts, released, scopes, restored);
evidence_fields!(WorkbenchCreationEvidence, items, loose_authors);
evidence_fields!(RememberCounts, relation, edits);
evidence_fields!(EditCandidates, uncertain, prepared);
evidence_fields!(RoiLocal, manual, api);
evidence_fields!(RoiFinishCounts, manual, api, ticket);
evidence_fields!(
    WorkbenchReleaseCounts,
    released,
    receipts,
    names,
    preflight,
    items
);
impl Evidence for UnresolvedRow {
    fn evidence(&self) -> Json {
        json!({"product":cell_json(&self.product)})
    }
}

fn text(s: &str) -> SqlCell {
    SqlCell::Text(s.into())
}
fn fixture() -> (tempfile::TempDir, Store) {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(d.path()).unwrap();
    (d, s)
}
fn key() -> RoiKey<'static> {
    RoiKey {
        account: Some("1"),
        plan: Some("2"),
    }
}
fn ticket(id: &str) -> RoiTicketRow {
    RoiTicketRow {
        ticket: text(id),
        account: text("1"),
        plan: text("2"),
        before_value: text("1.00"),
        target: text("2.00"),
        state: text("preview"),
        message: text(""),
    }
}
fn fresh() -> RoiFresh {
    RoiFresh {
        account: "1".into(),
        old: "1.00".into(),
        action_change: true,
        reason: String::new(),
        old_seen: 1.0,
    }
}
fn edit(id: &str, stage: &str) -> ExistingEditRow {
    ExistingEditRow {
        ticket: text(id),
        advertiser: text("1"),
        product: text("2"),
        target: text("A"),
        request: text(r#"{"plan_id":"3"}"#),
        proof: text("{}"),
        stage: text(stage),
        message: text(""),
    }
}
fn group() -> GroupKey<'static> {
    GroupKey {
        advertiser: "1",
        product: "2",
        target: "A",
    }
}

#[test]
fn v6_schema_upgrade_repeat_conflicts_and_failure_are_atomic() {
    for conflict in V6_NAMES {
        let d = tempfile::tempdir().unwrap();
        let db = Connection::open(d.path().join(crate::DB)).unwrap();
        for sql in &crate::MIGRATIONS[..5] {
            db.execute_batch(sql).unwrap();
        }
        db.pragma_update(None, "application_id", crate::APP_ID)
            .unwrap();
        db.pragma_update(None, "user_version", 5).unwrap();
        db.execute_batch(&format!("CREATE TABLE {conflict}(sentinel TEXT)"))
            .unwrap();
        assert!(Store::open(d.path()).is_err());
        assert_eq!(
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .unwrap(),
            5
        );
        assert_eq!(db.query_row("SELECT count(*) FROM sqlite_schema WHERE type='table' AND name IN ('qc_creations','qc_workbench_preflight')",[],|r|r.get::<_,i64>(0)).unwrap(),i64::from(*conflict=="qc_creations"||*conflict=="qc_workbench_preflight"));
        db.execute_batch(&format!("DROP TABLE {conflict}")).unwrap();
        Store::open(d.path()).unwrap();
        Store::open(d.path()).unwrap();
    }
    let (d, s) = fixture();
    drop(s);
    let db = Connection::open(d.path().join(crate::DB)).unwrap();
    db.pragma_update(None, "user_version", 7).unwrap();
    assert!(matches!(Store::open(d.path()), Err(Error::Schema(7))));
    let d = tempfile::tempdir().unwrap();
    let mut db = Connection::open(d.path().join(crate::DB)).unwrap();
    for sql in &crate::MIGRATIONS[..5] {
        db.execute_batch(sql).unwrap();
    }
    db.pragma_update(None, "user_version", 5).unwrap();
    {
        let tx = db.transaction().unwrap();
        tx.execute_batch(crate::MIGRATIONS[5]).unwrap();
        assert!(
            tx.execute_batch("INSERT INTO qc_existing_edits(ticket) VALUES('failure')")
                .is_err()
        );
    }
    assert!(!exists(&db, "SELECT 1 FROM sqlite_schema WHERE name='qc_roi'", []).unwrap());
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        5
    );
}

#[test]
fn roi_claim_concurrency_replay_and_unknown_do_not_resubmit() {
    let (_d, s) = fixture();
    s.batch_transaction(|tx| {
        tx.insert_roi_ticket(&ticket("a"))?;
        tx.insert_roi_ticket(&ticket("b"))?;
        Ok(())
    })
    .unwrap();
    let barrier = Arc::new(Barrier::new(8));
    let threads = (0..8)
        .map(|_| {
            let s = s.clone();
            let b = barrier.clone();
            std::thread::spawn(move || {
                b.wait();
                s.batch_transaction(|tx| tx.claim_workbench_roi("a", &fresh(), 10000.0))
                    .unwrap()
            })
        })
        .collect::<Vec<_>>();
    let mut claims = threads
        .into_iter()
        .map(|t| t.join().unwrap())
        .filter_map(|r| {
            if let RoiClaimResult::Claimed(c) = r {
                Some(c)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(claims.len(), 1);
    let c = claims.pop().unwrap();
    assert!(matches!(
        s.batch_transaction(|tx| tx.claim_workbench_roi("b", &fresh(), 10000.0))
            .unwrap(),
        RoiClaimResult::Skipped(_)
    ));
    s.batch_transaction(|tx| {
        tx.finish_workbench_roi(
            &c,
            &RoiEnd::Unknown {
                message: "unknown".into(),
            },
        )
    })
    .unwrap();
    assert!(matches!(
        s.batch_transaction(|tx| tx.claim_workbench_roi("a", &fresh(), 20000.0))
            .unwrap(),
        RoiClaimResult::Existing(_)
    ));
    s.read_snapshot(|r| {
        assert_eq!(
            r.roi_local(key())?.api.unwrap().changed,
            SqlCell::Real(10000.0)
        );
        Ok(())
    })
    .unwrap();
}

#[test]
fn roi_not_submitted_restores_rows_and_cas_fences_other_writes() {
    let (_d, s) = fixture();
    s.batch_transaction(|tx| tx.insert_roi_ticket(&ticket("a")))
        .unwrap();
    let RoiClaimResult::Claimed(c) = s
        .batch_transaction(|tx| tx.claim_workbench_roi("a", &fresh(), 10000.0))
        .unwrap()
    else {
        panic!()
    };
    s.batch_transaction(|tx| {
        tx.finish_workbench_roi(
            &c,
            &RoiEnd::NotSubmitted {
                message: "no".into(),
            },
        )
    })
    .unwrap();
    s.read_snapshot(|r| {
        assert_eq!(
            r.manual_roi(Some("2"))?.unwrap().changed,
            SqlCell::Real(0.0)
        );
        assert_eq!(r.api_roi(key())?.unwrap().seen, SqlCell::Real(1.0));
        Ok(())
    })
    .unwrap();
    s.batch_transaction(|tx| {
        tx.insert_roi_ticket(&ticket("b"))?;
        Ok(())
    })
    .unwrap();
    let RoiClaimResult::Claimed(c) = s
        .batch_transaction(|tx| tx.claim_workbench_roi("b", &fresh(), 10000.0))
        .unwrap()
    else {
        panic!()
    };
    s.batch_transaction(|tx| {
        tx.replace_manual_roi(&WorkbenchRoiRow {
            plan: text("2"),
            changed: SqlCell::Real(11000.0),
        })?;
        tx.finish_api_roi(key(), 11000.0, 9.0)?;
        Ok(())
    })
    .unwrap();
    let counts = s
        .batch_transaction(|tx| {
            tx.finish_workbench_roi(
                &c,
                &RoiEnd::Updated {
                    finished: 12000.0,
                    target_seen: 2.0,
                    message: "ok".into(),
                },
            )
        })
        .unwrap();
    assert_eq!((counts.manual, counts.api, counts.ticket), (0, 0, 1));
}

#[test]
fn relation_ordering_exact_empty_array_and_edit_primitives_rollback() {
    let (_d, s) = fixture();
    let mut row = RelationCheckRow {
        advertiser: text("1"),
        product: text("2"),
        target: text("A"),
        captured: SqlCell::Real(10.0),
        options: text("[\"3\"]"),
        reason: text("reason"),
    };
    s.batch_transaction(|tx| {
        tx.insert_existing_edit(&edit("a", "prepared"))?;
        tx.remember_relation(&row, false)?;
        Ok(())
    })
    .unwrap();
    row.options = text("[ ]");
    assert_eq!(
        s.batch_transaction(|tx| tx.remember_relation(&row, true))
            .unwrap()
            .relation,
        0
    );
    row.options = text("[]");
    assert_eq!(
        s.batch_transaction(|tx| tx.remember_relation(&row, true))
            .unwrap()
            .edits,
        1
    );
    assert_eq!(
        s.read_snapshot(|r| r.existing_edit(Some("a")))
            .unwrap()
            .unwrap()
            .stage,
        text("review")
    );
    s.batch_transaction(|tx| {
        assert_eq!(tx.record_positive_relation(group(), 10.0, "positive")?, 1);
        assert_eq!(tx.record_positive_relation(group(), 9.0, "old")?, 0);
        Ok(())
    })
    .unwrap();
    let result: Result<()> = s.batch_transaction(|tx| {
        tx.set_existing_edit_stage("a", "updated", "ok")?;
        Err(Error::Invalid("synthetic JSON failure"))
    });
    assert!(result.is_err());
    s.read_snapshot(|r| {
        assert_eq!(r.latest_existing_edit()?.unwrap().stage, text("review"));
        assert_eq!(r.existing_edit_candidates(group())?.prepared, None);
        assert_eq!(r.relation_check(group())?.unwrap().reason, text("positive"));
        Ok(())
    })
    .unwrap();
}

#[test]
fn edit_partial_unique_and_concurrent_claims() {
    let (_d, s) = fixture();
    s.batch_transaction(|tx| {
        tx.insert_existing_edit(&edit("a", "prepared"))?;
        tx.insert_existing_edit(&edit("b", "prepared"))?;
        Ok(())
    })
    .unwrap();
    let b = Arc::new(Barrier::new(2));
    let workers = ["a", "b"]
        .into_iter()
        .map(|id| {
            let b = b.clone();
            let s = s.clone();
            std::thread::spawn(move || {
                b.wait();
                s.batch_transaction(|tx| tx.claim_existing_edit(id, "sending"))
            })
        })
        .collect::<Vec<_>>();
    let result = workers
        .into_iter()
        .map(|w| w.join().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(result.iter().filter(|r| r.is_ok()).count(), 1);
    assert!(
        s.read_snapshot(|r| r.existing_edit_candidates(GroupKey {
            target: "a",
            ..group()
        }))
        .unwrap()
        .uncertain
        .is_some()
    );
}

#[test]
fn api_roi_affinity_nulls_and_original_unconditional_success() {
    let (_d, s) = fixture();
    for seen in [
        text("1.00"),
        text("nonnumeric"),
        SqlCell::Null,
        SqlCell::Blob(vec![0, 1]),
        SqlCell::Integer(1),
    ] {
        s.batch_transaction(|tx| {
            tx.replace_api_roi(&RoiRow {
                account: text("1"),
                plan: text("2"),
                changed: SqlCell::Real(0.0),
                seen: seen.clone(),
            })?;
            Ok(())
        })
        .unwrap();
        let count = s
            .batch_transaction(|tx| tx.claim_api_roi(key(), 10000.0, 1.0))
            .unwrap();
        assert_eq!(
            count,
            usize::from(seen == text("1.00") || seen == SqlCell::Integer(1))
        );
        s.batch_transaction(|tx| {
            tx.release_api_roi(key(), 10000.0)?;
            tx.finish_api_roi(key(), 20000.0, 2.0)?;
            Ok(())
        })
        .unwrap();
        assert_eq!(
            s.read_snapshot(|r| r.api_roi(key())).unwrap().unwrap().seen,
            SqlCell::Real(2.0)
        );
    }
}

#[test]
fn api_ledgers_history_scope_and_group_ports() {
    let (_d, s) = fixture();
    let k = ApiKey::Legacy {
        account: Some("1"),
        product: Some("2"),
        name: "n",
    };
    let mut creation = CreationRow {
        account: text("1"),
        product: text("2"),
        name: text("n"),
        plan: SqlCell::Null,
        stage: text("pending_named"),
        pause: SqlCell::Integer(1),
    };
    s.batch_transaction(|tx| {
        assert_eq!(tx.insert_api_creation(&creation)?, 1);
        assert_eq!(tx.insert_api_creation(&creation)?, 0);
        let scope = ApiScopeRow {
            account: text("1"),
            product: text("2"),
            actors: text(""),
            name: text("n"),
            plan: text(""),
            handles: text("[\"A\"]"),
        };
        tx.replace_api_scope(&scope)?;
        assert_eq!(tx.confirm_api_creation(k, "3", true)?, 0);
        assert_eq!(tx.confirm_api_creation(k, "3", false)?, 1);
        let mut scope = tx.read().api_scope(k, "")?.unwrap();
        scope.plan = text("3");
        assert_eq!(tx.replace_api_scope(&scope)?.removed_pending, 1);
        assert!(tx.read().api_creation_matches(k, "3")?);
        assert!(!tx.read().api_creation_matches(k, "4")?);
        assert!(tx.read().pending_api_pause("1", "3")?.is_some());
        assert_eq!(tx.pause_api_plan("1", "3")?.creations, 1);
        assert_eq!(tx.archive_api_creation("1", "2", "3")?.archived, 1);
        creation.plan = SqlCell::Null;
        tx.insert_api_creation(&creation)?;
        assert_eq!(tx.release_api_creation(k, Some("3"))?.restored, 1);
        assert_eq!(tx.read().creation_history(Some("1"), Some("2"))?.len(), 1);
        assert_eq!(tx.read().creations(Some("1"))?.len(), 1);
        assert!(tx.read().api_creation(Some("1"), Some("2"))?.is_some());
        let g = ApiPlanGroupRow {
            account: text("1"),
            product: text("4"),
            actors: text("[\"5\"]"),
            name: text("g"),
            plan: SqlCell::Null,
            stage: text("pending"),
            pause: SqlCell::Integer(0),
        };
        tx.insert_api_group(&g)?;
        let k = ApiKey::Group {
            account: "1",
            product: "4",
            actors: "[\"5\"]",
            name: "g",
        };
        assert_eq!(tx.read().api_group_actors("1", "4")?.len(), 1);
        assert_eq!(tx.confirm_api_creation(k, "6", true)?, 1);
        assert!(tx.read().api_creation_matches(k, "6")?);
        assert_eq!(tx.read().api_plan_groups(Some("1"))?.len(), 1);
        assert_eq!(tx.read().api_creation_evidence("1", "4")?.len(), 1);
        assert!(tx.read().unresolved_creation_rows("1")?.is_empty());
        assert_eq!(tx.delete_api_plan(Some("1"), Some("6"))?.groups, 1);
        Ok(())
    })
    .unwrap();
}

fn seed_batch(s: &Store) {
    s.connect().unwrap().execute_batch("INSERT INTO qc_workbench_batches VALUES('b','1','{}',10,1); INSERT INTO qc_workbench_batch_items VALUES('b',0,'1','2','i','ready','','ready');").unwrap();
}

#[test]
fn receipts_preflight_and_batch_ports_are_composable() {
    let (_d, s) = fixture();
    seed_batch(&s);
    s.batch_transaction(|tx| {
        assert_eq!(tx.insert_plan_name_if_absent("i", "display")?, 1);
        assert_eq!(tx.insert_plan_name_if_absent("i", "another")?, 0);
        assert_eq!(
            tx.claim_workbench_creation("b", "i", "ready", "sending")?,
            1
        );
        tx.set_plan_submitted("i", Some(100.0))?;
        tx.insert_preflight(Some("i"), "{ raw }")?;
        let rec = ReceiptInsert {
            account: text("1"),
            product: text("2"),
            name: text("i"),
            authors: text("[\"A\"]"),
            created: SqlCell::Real(100.0),
            stage: text("waiting"),
            message: text("msg"),
        };
        assert_eq!(tx.insert_receipt(&rec)?, 1);
        assert_eq!(tx.insert_receipt(&rec)?, 0);
        assert!(tx.read().receipt_matches(&ReceiptIdentity {
            account: "1",
            product: "2",
            name: "i",
            authors: "[\"A\"]"
        })?);
        assert!(tx.read().has_pending_receipt(None)?);
        assert!(tx.read().receipt_by_name("i")?.is_some());
        assert_eq!(tx.read().receipt_status()?.len(), 1);
        assert_eq!(tx.read().pending_receipts("1")?.len(), 1);
        assert_eq!(
            tx.read().batch_receipt_ref("b", "2", "i")?.unwrap().proof,
            text("{ raw }")
        );
        assert!(tx.read().preflight(Some("i"))?.is_some());
        assert_eq!(tx.read().journal_draft_products("b")?.len(), 1);
        assert_eq!(tx.read().batch_receipt_items("b")?.len(), 1);
        assert!(
            tx.read()
                .recheckable_batch_items("b", "1", "i", "ready", "%")?
                .is_empty()
        );
        assert_eq!(
            tx.read()
                .workbench_creation_evidence("1", "2", None)?
                .items
                .len(),
            1
        );
        assert_eq!(
            tx.read()
                .workbench_duplicate_rows("1", "2", Some("i"))?
                .items
                .len(),
            0
        );
        assert!(
            !tx.release_workbench_creation("b", "i", Some(99.0), "release")?
                .released
        );
        assert!(
            tx.release_workbench_creation("b", "i", Some(100.0), "release")?
                .released
        );
        assert!(tx.read().preflight(Some("i"))?.is_none());
        assert!(!tx.read().has_pending_receipt(None)?);
        assert_eq!(
            tx.batch_conflict_transition(
                "b",
                "1",
                "i",
                ConflictTransition::Skip {
                    cancelled_message: "old"
                }
            )?,
            1
        );
        Ok(())
    })
    .unwrap();
}

#[test]
fn receipt_pause_never_regresses_and_loose_reuse_is_scoped() {
    let (_d, s) = fixture();
    s.batch_transaction(|tx| {
        tx.insert_plan_name_if_absent("loose", "name")?;
        tx.insert_receipt(&ReceiptInsert {
            account: text("1"),
            product: text("2"),
            name: text("loose"),
            authors: text("[]"),
            created: SqlCell::Real(1.0),
            stage: text("waiting"),
            message: text(""),
        })?;
        assert!(
            tx.read()
                .reusable_loose_receipt("1", "2", "name", "[]")?
                .is_some()
        );
        tx.touch_receipt("loose", 2.0)?;
        tx.update_receipt("loose", Some("3"), "needs_confirmation", "ready")?;
        assert!(tx.read().receipt_for_pause("1", "loose", "3")?.is_some());
        assert!(tx.read().receipt_plan_used("1", "3", "other")?);
        assert!(!tx.read().receipt_plan_used("1", "3", "loose")?);
        assert_eq!(
            tx.claim_receipt_pause("loose", "3", "needs_confirmation", "pause")?,
            1
        );
        assert_eq!(
            tx.claim_receipt_pause("loose", "3", "needs_confirmation", "pause")?,
            0
        );
        assert_eq!(tx.update_receipt("loose", Some("3"), "review", "bad")?, 0);
        tx.message_unpaused_receipt("loose", "pending")?;
        assert_eq!(tx.update_receipt("loose", Some("3"), "paused", "ok")?, 1);
        assert_eq!(tx.message_unpaused_receipt("loose", "bad")?, 0);
        Ok(())
    })
    .unwrap();
}

#[test]
fn legacy_projection_rejects_grouped_duplicate_receipted_and_newer_rows() {
    let (_d, s) = fixture();
    seed_batch(&s);
    s.read_snapshot(|r| {
        assert!(r.legacy_batch_meta("b")?.is_some());
        assert!(!r.legacy_batch_has_groups("b")?);
        assert!(!r.legacy_batch_has_duplicate_products("b")?);
        assert_eq!(r.legacy_live_rows("1", "b", "ready")?.len(), 1);
        assert_eq!(r.recent_legacy_batches("1", 9.0, 10.0)?.len(), 1);
        assert!(r.recent_legacy_batches("1", 10.0, 11.0)?.is_empty());
        Ok(())
    })
    .unwrap();
    s.connect().unwrap().execute_batch("INSERT INTO qc_workbench_batches VALUES('new','1','{}',10,1); INSERT INTO qc_workbench_batch_items VALUES('new',1,'1','2','newi','unknown','','');").unwrap();
    assert!(
        s.read_snapshot(|r| r.legacy_live_rows("1", "b", "ready"))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn remaining_edit_and_batch_primitives_preserve_guards() {
    let (_d, s) = fixture();
    seed_batch(&s);
    s.batch_transaction(|tx| {
        tx.insert_existing_edit(&edit("a", "prepared"))?;
        assert_eq!(tx.message_prepared_edit("a", "msg")?, 1);
        assert_eq!(tx.invalidate_prepared_edits(group(), "review")?, 1);
        assert_eq!(tx.message_prepared_edit("a", "bad")?, 0);
        tx.insert_plan_name_if_absent("i", "name")?;
        tx.set_plan_submitted("i", Some(1.0))?;
        assert_eq!(tx.normalize_receipt_claim("b", "i")?, 1);
        assert_eq!(tx.confirm_workbench_creation("i", "3")?, 1);
        assert_eq!(tx.confirm_workbench_creation("i", "4")?, 0);
        assert_eq!(
            tx.batch_conflict_transition(
                "b",
                "1",
                "i",
                ConflictTransition::NormalizeLegacy {
                    cancelled_message: "old",
                    message: "new"
                }
            )?,
            0
        );
        Ok(())
    })
    .unwrap();
}

evidence_fields!(BatchItemWriteCounts, changed, conflict_message);

#[test]
fn batch_write_guard_blocks_delayed_failures_after_submission() {
    let (_d, s) = fixture();
    seed_batch(&s);
    s.batch_transaction(|tx| {
        assert_eq!(
            tx.write_batch_item(
                "b",
                "i",
                BatchItemStage::NeedsDraft,
                "draft",
                "",
                "conflict"
            )?
            .changed,
            1
        );
        tx.insert_plan_name_if_absent("i", "display")?;
        tx.set_plan_submitted("i", Some(10.0))?;
        assert_eq!(
            tx.write_batch_item(
                "b",
                "i",
                BatchItemStage::ProductFailed,
                "late",
                "",
                "conflict"
            )?
            .changed,
            0
        );
        tx.normalize_receipt_claim("b", "i")?;
        assert_eq!(
            tx.write_batch_item("b", "i", BatchItemStage::Published, "ok", "3", "")?
                .changed,
            1
        );
        assert_eq!(
            tx.write_batch_item("b", "i", BatchItemStage::NeedsDraft, "late", "", "")?
                .changed,
            0
        );
        Ok(())
    })
    .unwrap();
}

#[test]
fn distinct_roi_tickets_share_plan_lock_and_hour_boundary() {
    let (_d, s) = fixture();
    s.batch_transaction(|tx| {
        tx.insert_roi_ticket(&ticket("a"))?;
        tx.insert_roi_ticket(&ticket("b"))?;
        Ok(())
    })
    .unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let threads = ["a", "b"]
        .into_iter()
        .map(|id| {
            let s = s.clone();
            let b = barrier.clone();
            std::thread::spawn(move || {
                b.wait();
                s.batch_transaction(|tx| tx.claim_workbench_roi(id, &fresh(), 10000.0))
                    .unwrap()
            })
        })
        .collect::<Vec<_>>();
    let results = threads
        .into_iter()
        .map(|t| t.join().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(r, RoiClaimResult::Claimed(_)))
            .count(),
        1
    );
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(r, RoiClaimResult::Skipped(_)))
            .count(),
        1
    );
    s.batch_transaction(|tx| {
        tx.insert_roi_ticket(&ticket("c"))?;
        Ok(())
    })
    .unwrap();
    assert!(matches!(
        s.batch_transaction(|tx| tx.claim_workbench_roi("c", &fresh(), 13600.0))
            .unwrap(),
        RoiClaimResult::Claimed(_)
    ));
}

#[test]
fn new_tables_retain_sqlite_nullable_keys_affinity_and_raw_text() {
    let (_d, s) = fixture();
    let db = s.connect().unwrap();
    db.execute_batch("INSERT INTO qc_creations VALUES(NULL,'p','n',NULL,'anything',-3); INSERT INTO qc_creations VALUES(NULL,'p','n',NULL,'anything',-3); INSERT INTO qc_workbench_roi VALUES(NULL,-1); INSERT INTO qc_workbench_roi VALUES(NULL,-1); INSERT INTO qc_workbench_receipts VALUES('a','p',NULL,'invalid JSON',-1,NULL,'custom',''); INSERT INTO qc_workbench_receipts VALUES('a','p',NULL,'invalid JSON',-1,NULL,'custom','');").unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM qc_creations", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        2
    );
    s.batch_transaction(|tx| {
        assert!(tx.read().roi_ticket(None)?.is_none());
        assert_eq!(tx.delete_preflight("absent")?, 0);
        tx.insert_existing_edit(&ExistingEditRow {
            request: text("\0 { bad json } "),
            ..edit("a", "custom")
        })?;
        tx.insert_preflight(None, "\0 invalid JSON ")?;
        tx.insert_preflight(None, "\0 invalid JSON ")?;
        assert_eq!(
            tx.read().existing_edit(Some("a"))?.unwrap().request,
            text("\0 { bad json } ")
        );
        tx.insert_preflight(Some("blob"), "valid")?;
        assert!(tx.insert_preflight(Some("blob"), "duplicate").is_err());
        Ok(())
    })
    .unwrap();
}

// Test-only R17-style orchestration. Production Store exposes only the three primitives.
fn caller_edit_write(s: &Store, ticket: &str, stage: &str) -> Result<()> {
    s.batch_transaction(|tx| {
        let row = tx
            .read()
            .existing_edit(Some(ticket))?
            .ok_or(Error::Invalid("missing edit"))?;
        let old = match &row.stage {
            SqlCell::Text(s) => s.as_str(),
            _ => return Err(Error::Invalid("invalid stage")),
        };
        if !["updated", "unchanged"].contains(&old)
            && (stage != "review" || !["sending", "unknown"].contains(&old))
        {
            tx.set_existing_edit_stage(ticket, stage, "ok")?;
            if ["updated", "unchanged"].contains(&stage) {
                let SqlCell::Text(request) = row.request else {
                    return Err(Error::Invalid("invalid request"));
                };
                let request: Json = serde_json::from_str(&request)?;
                let plan = request["plan_id"]
                    .as_str()
                    .ok_or(Error::Invalid("missing plan_id"))?;
                let reason = format!("covered {plan}");
                tx.record_positive_relation(group(), 10000.0, &reason)?;
                tx.invalidate_prepared_edits(group(), &reason)?;
            }
        }
        Ok(())
    })
}
#[test]
fn caller_edit_terminal_guards_and_real_json_failures_rollback() {
    for (old, stage, expected) in [
        ("updated", "review", "updated"),
        ("unchanged", "unknown", "unchanged"),
        ("sending", "review", "sending"),
        ("unknown", "review", "unknown"),
        ("prepared", "updated", "updated"),
    ] {
        let (_d, s) = fixture();
        s.batch_transaction(|tx| tx.insert_existing_edit(&edit("a", old)))
            .unwrap();
        caller_edit_write(&s, "a", stage).unwrap();
        assert_eq!(
            s.read_snapshot(|r| r.existing_edit(Some("a")))
                .unwrap()
                .unwrap()
                .stage,
            text(expected)
        );
    }
    for request in ["invalid JSON", "{}"] {
        let (_d, s) = fixture();
        s.batch_transaction(|tx| {
            tx.insert_existing_edit(&ExistingEditRow {
                request: text(request),
                ..edit("a", "prepared")
            })
        })
        .unwrap();
        assert!(caller_edit_write(&s, "a", "updated").is_err());
        assert!(caller_edit_write(&s, "missing", "updated").is_err());
        assert_eq!(
            s.read_snapshot(|r| r.existing_edit(Some("a")))
                .unwrap()
                .unwrap()
                .stage,
            text("prepared")
        );
    }
}

#[test]
fn service_snapshot_retains_legacy_rows_across_concurrent_commit() {
    let (_d, s) = fixture();
    seed_batch(&s);
    s.read_snapshot(|r| {
        assert_eq!(r.legacy_live_rows("1", "b", "ready")?.len(), 1);
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    s.batch_transaction(|tx| {
                        tx.insert_receipt(&ReceiptInsert {
                            account: text("1"),
                            product: text("2"),
                            name: text("i"),
                            authors: text("[]"),
                            created: SqlCell::Real(1.0),
                            stage: text("waiting"),
                            message: text(""),
                        })?;
                        Ok(())
                    })
                    .unwrap()
                })
                .join()
                .unwrap()
        });
        assert_eq!(r.legacy_live_rows("1", "b", "ready")?.len(), 1);
        Ok(())
    })
    .unwrap();
    assert!(
        s.read_snapshot(|r| r.legacy_live_rows("1", "b", "ready"))
            .unwrap()
            .is_empty()
    );
}
