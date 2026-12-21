use super::*;
use std::collections::HashMap;
fn input_cell(v: &Json) -> SqlCell {
    if let Some(b) = v.get("blob") {
        return SqlCell::Blob(
            b.as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_u64().unwrap() as u8)
                .collect(),
        );
    }
    match v {
        Json::Null => SqlCell::Null,
        Json::String(s) => text(s),
        Json::Bool(b) => SqlCell::Integer(i64::from(*b)),
        Json::Number(n) => n
            .as_i64()
            .map(SqlCell::Integer)
            .unwrap_or_else(|| SqlCell::Real(n.as_f64().unwrap())),
        _ => panic!("scalar expected"),
    }
}
fn group_key(v: &Json) -> GroupKey<'_> {
    GroupKey {
        advertiser: v["advertiser"].as_str().unwrap(),
        product: v["product"].as_str().unwrap(),
        target: v["target"].as_str().unwrap(),
    }
}
fn roi_key(v: &Json) -> RoiKey<'_> {
    RoiKey {
        account: v["account"].as_str(),
        plan: v["plan"].as_str(),
    }
}
fn api_key(v: &Json) -> ApiKey<'_> {
    if v.get("actors").is_some() {
        ApiKey::Group {
            account: v["account"].as_str().unwrap(),
            product: v["product"].as_str().unwrap(),
            actors: v["actors"].as_str().unwrap(),
            name: v["name"].as_str().unwrap(),
        }
    } else {
        ApiKey::Legacy {
            account: v["account"].as_str(),
            product: v["product"].as_str(),
            name: v["name"].as_str().unwrap(),
        }
    }
}
fn conflict(v: &Json) -> ConflictTransition<'_> {
    if v["kind"] == "skip" {
        ConflictTransition::Skip {
            cancelled_message: v["cancelled_message"].as_str().unwrap(),
        }
    } else {
        ConflictTransition::NormalizeLegacy {
            cancelled_message: v["cancelled_message"].as_str().unwrap(),
            message: v["message"].as_str().unwrap(),
        }
    }
}
fn snapshot(store: &Store) -> Json {
    let db = store.connect().unwrap();
    let mut result = serde_json::Map::new();
    let names = db
        .prepare(
            "SELECT name FROM sqlite_schema WHERE type='table' AND name LIKE 'qc_%' ORDER BY name",
        )
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    for name in names {
        let mut stmt = db
            .prepare(&format!("SELECT rowid,* FROM {name} ORDER BY rowid"))
            .unwrap();
        let fields = stmt
            .column_names()
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>();
        let values = stmt
            .query_map([], |r| {
                let mut map = serde_json::Map::new();
                for (i, f) in fields.iter().enumerate() {
                    map.insert(f.clone(), cell_json(&r.get(i)?));
                }
                Ok(Json::Object(map))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        result.insert(name, Json::Array(values));
    }
    Json::Object(result)
}
fn run(case: &Json) -> Json {
    let (_dir, store) = fixture();
    if let Some(seed) = case.get("seed").and_then(Json::as_object) {
        let db = store.connect().unwrap();
        for (table, rows) in seed {
            assert!(
                V6_NAMES.contains(&table.as_str())
                    || [
                        "qc_workbench_batches",
                        "qc_workbench_batch_items",
                        "qc_workbench_plan_names",
                        "qc_workbench_item_groups",
                        "qc_workbench_item_progress",
                        "qc_excluded_products",
                        "qc_product_styles",
                        "qc_preferences"
                    ]
                    .contains(&table.as_str())
            );
            for row in rows.as_array().unwrap() {
                let fields = row.as_object().unwrap();
                let cols = fields.keys().cloned().collect::<Vec<_>>();
                let table_cols = db
                    .prepare(&format!("SELECT * FROM {table} LIMIT 0"))
                    .unwrap()
                    .column_names()
                    .iter()
                    .map(|s| s.to_string())
                    .collect::<Vec<_>>();
                assert!(cols.iter().all(|c| table_cols.contains(c)));
                let args = cols
                    .iter()
                    .map(|c| input_cell(&fields[c]))
                    .collect::<Vec<_>>();
                let marks = vec!["?"; cols.len()].join(",");
                db.execute(
                    &format!("INSERT INTO {table}({}) VALUES({marks})", cols.join(",")),
                    rusqlite::params_from_iter(args),
                )
                .unwrap();
            }
        }
    }
    let mut output = Vec::new();
    let mut claims = HashMap::new();
    for step in case["steps"].as_array().unwrap() {
        let a = step["args"].as_array().unwrap();
        let method = step["method"].as_str().unwrap();
        let result: Result<Json> = match method {
            "creations" => store.read_snapshot(|tx| Ok(tx.creations(a[0].as_str())?.evidence())),
            "api_plan_groups" => {
                store.read_snapshot(|tx| Ok(tx.api_plan_groups(a[0].as_str())?.evidence()))
            }
            "api_creation" => store
                .read_snapshot(|tx| Ok(tx.api_creation(a[0].as_str(), a[1].as_str())?.evidence())),
            "creation_history" => store.read_snapshot(|tx| {
                Ok(tx
                    .creation_history(a[0].as_str(), a[1].as_str())?
                    .evidence())
            }),
            "api_group_actors" => store.read_snapshot(|tx| {
                Ok(tx
                    .api_group_actors(a[0].as_str().unwrap(), a[1].as_str().unwrap())?
                    .evidence())
            }),
            "api_scope" => store.read_snapshot(|tx| {
                Ok(tx
                    .api_scope(api_key(&a[0]), a[1].as_str().unwrap())?
                    .evidence())
            }),
            "api_creation_matches" => store.read_snapshot(|tx| {
                Ok(tx
                    .api_creation_matches(api_key(&a[0]), a[1].as_str().unwrap())?
                    .evidence())
            }),
            "pending_api_pause" => store.read_snapshot(|tx| {
                Ok(tx
                    .pending_api_pause(a[0].as_str().unwrap(), a[1].as_str().unwrap())?
                    .evidence())
            }),
            "api_creation_evidence" => store.read_snapshot(|tx| {
                Ok(tx
                    .api_creation_evidence(a[0].as_str().unwrap(), a[1].as_str().unwrap())?
                    .evidence())
            }),
            "workbench_creation_evidence" => store.read_snapshot(|tx| {
                Ok(tx
                    .workbench_creation_evidence(
                        a[0].as_str().unwrap(),
                        a[1].as_str().unwrap(),
                        a[2].as_str(),
                    )?
                    .evidence())
            }),
            "unresolved_creation_rows" => store.read_snapshot(|tx| {
                Ok(tx
                    .unresolved_creation_rows(a[0].as_str().unwrap())?
                    .evidence())
            }),
            "delete_api_plan" => store.batch_transaction(|tx| {
                Ok(tx.delete_api_plan(a[0].as_str(), a[1].as_str())?.evidence())
            }),
            "archive_api_creation" => store.batch_transaction(|tx| {
                Ok(tx
                    .archive_api_creation(
                        a[0].as_str().unwrap(),
                        a[1].as_str().unwrap(),
                        a[2].as_str().unwrap(),
                    )?
                    .evidence())
            }),
            "replace_api_scope" => store.batch_transaction(|tx| {
                Ok(tx
                    .replace_api_scope(&ApiScopeRow {
                        account: input_cell(&a[0]["account"]),
                        product: input_cell(&a[0]["product"]),
                        actors: input_cell(&a[0]["actors"]),
                        name: input_cell(&a[0]["name"]),
                        plan: input_cell(&a[0]["plan"]),
                        handles: input_cell(&a[0]["handles"]),
                    })?
                    .evidence())
            }),
            "confirm_api_creation" => store.batch_transaction(|tx| {
                Ok(tx
                    .confirm_api_creation(
                        api_key(&a[0]),
                        a[1].as_str().unwrap(),
                        a[2].as_bool().unwrap(),
                    )?
                    .evidence())
            }),
            "release_api_creation" => store.batch_transaction(|tx| {
                Ok(tx
                    .release_api_creation(api_key(&a[0]), a[1].as_str())?
                    .evidence())
            }),
            "pause_api_plan" => store.batch_transaction(|tx| {
                Ok(tx
                    .pause_api_plan(a[0].as_str().unwrap(), a[1].as_str().unwrap())?
                    .evidence())
            }),
            "insert_api_creation" => store.batch_transaction(|tx| {
                Ok(tx
                    .insert_api_creation(&CreationRow {
                        account: input_cell(&a[0]["account"]),
                        product: input_cell(&a[0]["product"]),
                        name: input_cell(&a[0]["name"]),
                        plan: input_cell(&a[0]["plan"]),
                        stage: input_cell(&a[0]["stage"]),
                        pause: input_cell(&a[0]["pause"]),
                    })?
                    .evidence())
            }),
            "insert_api_group" => store.batch_transaction(|tx| {
                Ok(tx
                    .insert_api_group(&ApiPlanGroupRow {
                        account: input_cell(&a[0]["account"]),
                        product: input_cell(&a[0]["product"]),
                        actors: input_cell(&a[0]["actors"]),
                        name: input_cell(&a[0]["name"]),
                        plan: input_cell(&a[0]["plan"]),
                        stage: input_cell(&a[0]["stage"]),
                        pause: input_cell(&a[0]["pause"]),
                    })?
                    .evidence())
            }),
            "write_batch_item" => store.batch_transaction(|tx| {
                Ok(tx
                    .write_batch_item(
                        a[0].as_str().unwrap(),
                        a[1].as_str().unwrap(),
                        batch_stage(&a[2]),
                        a[3].as_str().unwrap(),
                        a[4].as_str().unwrap(),
                        a[5].as_str().unwrap(),
                    )?
                    .evidence())
            }),
            "preflight" => store.read_snapshot(|tx| Ok(tx.preflight(a[0].as_str())?.evidence())),
            "batch_receipt_items" => store
                .read_snapshot(|tx| Ok(tx.batch_receipt_items(a[0].as_str().unwrap())?.evidence())),
            "workbench_duplicate_rows" => store.read_snapshot(|tx| {
                Ok(tx
                    .workbench_duplicate_rows(
                        a[0].as_str().unwrap(),
                        a[1].as_str().unwrap(),
                        a[2].as_str(),
                    )?
                    .evidence())
            }),
            "insert_plan_name_if_absent" => store.batch_transaction(|tx| {
                Ok(tx
                    .insert_plan_name_if_absent(a[0].as_str().unwrap(), a[1].as_str().unwrap())?
                    .evidence())
            }),
            "set_plan_submitted" => store.batch_transaction(|tx| {
                Ok(tx
                    .set_plan_submitted(a[0].as_str().unwrap(), a[1].as_f64())?
                    .evidence())
            }),
            "claim_workbench_creation" => store.batch_transaction(|tx| {
                Ok(tx
                    .claim_workbench_creation(
                        a[0].as_str().unwrap(),
                        a[1].as_str().unwrap(),
                        a[2].as_str().unwrap(),
                        a[3].as_str().unwrap(),
                    )?
                    .evidence())
            }),
            "release_workbench_creation" => store.batch_transaction(|tx| {
                Ok(tx
                    .release_workbench_creation(
                        a[0].as_str().unwrap(),
                        a[1].as_str().unwrap(),
                        a[2].as_f64(),
                        a[3].as_str().unwrap(),
                    )?
                    .evidence())
            }),
            "batch_conflict_transition" => store.batch_transaction(|tx| {
                Ok(tx
                    .batch_conflict_transition(
                        a[0].as_str().unwrap(),
                        a[1].as_str().unwrap(),
                        a[2].as_str().unwrap(),
                        conflict(&a[3]),
                    )?
                    .evidence())
            }),
            "batch_receipt_ref" => store.read_snapshot(|tx| {
                Ok(tx
                    .batch_receipt_ref(
                        a[0].as_str().unwrap(),
                        a[1].as_str().unwrap(),
                        a[2].as_str().unwrap(),
                    )?
                    .evidence())
            }),
            "journal_draft_products" => store.read_snapshot(|tx| {
                Ok(tx
                    .journal_draft_products(a[0].as_str().unwrap())?
                    .evidence())
            }),
            "recheckable_batch_items" => store.read_snapshot(|tx| {
                Ok(tx
                    .recheckable_batch_items(
                        a[0].as_str().unwrap(),
                        a[1].as_str().unwrap(),
                        a[2].as_str().unwrap(),
                        a[3].as_str().unwrap(),
                        a[4].as_str().unwrap(),
                    )?
                    .evidence())
            }),
            "delete_preflight" => store.batch_transaction(|tx| {
                Ok(tx.delete_preflight(a[0].as_str().unwrap())?.evidence())
            }),
            "insert_preflight" => store.batch_transaction(|tx| {
                Ok(tx
                    .insert_preflight(a[0].as_str(), a[1].as_str().unwrap())?
                    .evidence())
            }),
            "confirm_workbench_creation" => store.batch_transaction(|tx| {
                Ok(tx
                    .confirm_workbench_creation(a[0].as_str().unwrap(), a[1].as_str().unwrap())?
                    .evidence())
            }),
            "normalize_receipt_claim" => store.batch_transaction(|tx| {
                Ok(tx
                    .normalize_receipt_claim(a[0].as_str().unwrap(), a[1].as_str().unwrap())?
                    .evidence())
            }),
            "legacy_batch_has_groups" => store.read_snapshot(|tx| {
                Ok(tx
                    .legacy_batch_has_groups(a[0].as_str().unwrap())?
                    .evidence())
            }),
            "legacy_batch_has_duplicate_products" => store.read_snapshot(|tx| {
                Ok(tx
                    .legacy_batch_has_duplicate_products(a[0].as_str().unwrap())?
                    .evidence())
            }),
            "legacy_batch_meta" => store
                .read_snapshot(|tx| Ok(tx.legacy_batch_meta(a[0].as_str().unwrap())?.evidence())),
            "legacy_live_rows" => store.read_snapshot(|tx| {
                Ok(tx
                    .legacy_live_rows(
                        a[0].as_str().unwrap(),
                        a[1].as_str().unwrap(),
                        a[2].as_str().unwrap(),
                    )?
                    .evidence())
            }),
            "recent_legacy_batches" => store.read_snapshot(|tx| {
                Ok(tx
                    .recent_legacy_batches(
                        a[0].as_str().unwrap(),
                        a[1].as_f64().unwrap(),
                        a[2].as_f64().unwrap(),
                    )?
                    .evidence())
            }),
            "reusable_loose_receipt" => store.read_snapshot(|tx| {
                Ok(tx
                    .reusable_loose_receipt(
                        a[0].as_str().unwrap(),
                        a[1].as_str().unwrap(),
                        a[2].as_str().unwrap(),
                        a[3].as_str().unwrap(),
                    )?
                    .evidence())
            }),
            "receipt_matches" => store.read_snapshot(|tx| {
                Ok(tx
                    .receipt_matches(&ReceiptIdentity {
                        account: a[0]["account"].as_str().unwrap(),
                        product: a[0]["product"].as_str().unwrap(),
                        name: a[0]["name"].as_str().unwrap(),
                        authors: a[0]["authors"].as_str().unwrap(),
                    })?
                    .evidence())
            }),
            "has_pending_receipt" => {
                store.read_snapshot(|tx| Ok(tx.has_pending_receipt(a[0].as_str())?.evidence()))
            }
            "receipt_plan_used" => store.read_snapshot(|tx| {
                Ok(tx
                    .receipt_plan_used(
                        a[0].as_str().unwrap(),
                        a[1].as_str().unwrap(),
                        a[2].as_str().unwrap(),
                    )?
                    .evidence())
            }),
            "receipt_by_name" => {
                store.read_snapshot(|tx| Ok(tx.receipt_by_name(a[0].as_str().unwrap())?.evidence()))
            }
            "insert_receipt" => store.batch_transaction(|tx| {
                Ok(tx
                    .insert_receipt(&ReceiptInsert {
                        account: input_cell(&a[0]["account"]),
                        product: input_cell(&a[0]["product"]),
                        name: input_cell(&a[0]["name"]),
                        authors: input_cell(&a[0]["authors"]),
                        created: input_cell(&a[0]["created"]),
                        stage: input_cell(&a[0]["stage"]),
                        message: input_cell(&a[0]["message"]),
                    })?
                    .evidence())
            }),
            "receipt_status" => store.read_snapshot(|tx| Ok(tx.receipt_status()?.evidence())),
            "receipt_for_pause" => store.read_snapshot(|tx| {
                Ok(tx
                    .receipt_for_pause(
                        a[0].as_str().unwrap(),
                        a[1].as_str().unwrap(),
                        a[2].as_str().unwrap(),
                    )?
                    .evidence())
            }),
            "pending_receipts" => store
                .read_snapshot(|tx| Ok(tx.pending_receipts(a[0].as_str().unwrap())?.evidence())),
            "touch_receipt" => store.batch_transaction(|tx| {
                Ok(tx
                    .touch_receipt(a[0].as_str().unwrap(), a[1].as_f64().unwrap())?
                    .evidence())
            }),
            "update_receipt" => store.batch_transaction(|tx| {
                Ok(tx
                    .update_receipt(
                        a[0].as_str().unwrap(),
                        a[1].as_str(),
                        a[2].as_str().unwrap(),
                        a[3].as_str().unwrap(),
                    )?
                    .evidence())
            }),
            "claim_receipt_pause" => store.batch_transaction(|tx| {
                Ok(tx
                    .claim_receipt_pause(
                        a[0].as_str().unwrap(),
                        a[1].as_str().unwrap(),
                        a[2].as_str().unwrap(),
                        a[3].as_str().unwrap(),
                    )?
                    .evidence())
            }),
            "message_unpaused_receipt" => store.batch_transaction(|tx| {
                Ok(tx
                    .message_unpaused_receipt(a[0].as_str().unwrap(), a[1].as_str().unwrap())?
                    .evidence())
            }),
            "existing_edit_candidates" => store
                .read_snapshot(|tx| Ok(tx.existing_edit_candidates(group_key(&a[0]))?.evidence())),
            "remember_relation" => store.batch_transaction(|tx| {
                Ok(tx
                    .remember_relation(
                        &RelationCheckRow {
                            advertiser: input_cell(&a[0]["advertiser"]),
                            product: input_cell(&a[0]["product"]),
                            target: input_cell(&a[0]["target"]),
                            captured: input_cell(&a[0]["captured"]),
                            options: input_cell(&a[0]["options"]),
                            reason: input_cell(&a[0]["reason"]),
                        },
                        a[1].as_bool().unwrap(),
                    )?
                    .evidence())
            }),
            "relation_check" => {
                store.read_snapshot(|tx| Ok(tx.relation_check(group_key(&a[0]))?.evidence()))
            }
            "existing_edit" => {
                store.read_snapshot(|tx| Ok(tx.existing_edit(a[0].as_str())?.evidence()))
            }
            "latest_existing_edit" => {
                store.read_snapshot(|tx| Ok(tx.latest_existing_edit()?.evidence()))
            }
            "set_existing_edit_stage" => store.batch_transaction(|tx| {
                Ok(tx
                    .set_existing_edit_stage(
                        a[0].as_str().unwrap(),
                        a[1].as_str().unwrap(),
                        a[2].as_str().unwrap(),
                    )?
                    .evidence())
            }),
            "invalidate_prepared_edits" => store.batch_transaction(|tx| {
                Ok(tx
                    .invalidate_prepared_edits(group_key(&a[0]), a[1].as_str().unwrap())?
                    .evidence())
            }),
            "record_positive_relation" => store.batch_transaction(|tx| {
                Ok(tx
                    .record_positive_relation(
                        group_key(&a[0]),
                        a[1].as_f64().unwrap(),
                        a[2].as_str().unwrap(),
                    )?
                    .evidence())
            }),
            "claim_existing_edit" => store.batch_transaction(|tx| {
                Ok(tx
                    .claim_existing_edit(a[0].as_str().unwrap(), a[1].as_str().unwrap())?
                    .evidence())
            }),
            "message_prepared_edit" => store.batch_transaction(|tx| {
                Ok(tx
                    .message_prepared_edit(a[0].as_str().unwrap(), a[1].as_str().unwrap())?
                    .evidence())
            }),
            "insert_existing_edit" => store.batch_transaction(|tx| {
                Ok(tx
                    .insert_existing_edit(&ExistingEditRow {
                        ticket: input_cell(&a[0]["ticket"]),
                        advertiser: input_cell(&a[0]["advertiser"]),
                        product: input_cell(&a[0]["product"]),
                        target: input_cell(&a[0]["target"]),
                        request: input_cell(&a[0]["request"]),
                        proof: input_cell(&a[0]["proof"]),
                        stage: input_cell(&a[0]["stage"]),
                        message: input_cell(&a[0]["message"]),
                    })?
                    .evidence())
            }),
            "api_roi" => store.read_snapshot(|tx| Ok(tx.api_roi(roi_key(&a[0]))?.evidence())),
            "manual_roi" => store.read_snapshot(|tx| Ok(tx.manual_roi(a[0].as_str())?.evidence())),
            "roi_local" => store.read_snapshot(|tx| Ok(tx.roi_local(roi_key(&a[0]))?.evidence())),
            "roi_ticket" => store.read_snapshot(|tx| Ok(tx.roi_ticket(a[0].as_str())?.evidence())),
            "claim_api_roi" => store.batch_transaction(|tx| {
                Ok(tx
                    .claim_api_roi(
                        roi_key(&a[0]),
                        a[1].as_f64().unwrap(),
                        a[2].as_f64().unwrap(),
                    )?
                    .evidence())
            }),
            "release_api_roi" => store.batch_transaction(|tx| {
                Ok(tx
                    .release_api_roi(roi_key(&a[0]), a[1].as_f64().unwrap())?
                    .evidence())
            }),
            "finish_api_roi" => store.batch_transaction(|tx| {
                Ok(tx
                    .finish_api_roi(
                        roi_key(&a[0]),
                        a[1].as_f64().unwrap(),
                        a[2].as_f64().unwrap(),
                    )?
                    .evidence())
            }),
            "insert_roi_ticket" => store.batch_transaction(|tx| {
                Ok(tx
                    .insert_roi_ticket(&RoiTicketRow {
                        ticket: input_cell(&a[0]["ticket"]),
                        account: input_cell(&a[0]["account"]),
                        plan: input_cell(&a[0]["plan"]),
                        before_value: input_cell(&a[0]["before_value"]),
                        target: input_cell(&a[0]["target"]),
                        state: input_cell(&a[0]["state"]),
                        message: input_cell(&a[0]["message"]),
                    })?
                    .evidence())
            }),
            "replace_manual_roi" => store.batch_transaction(|tx| {
                Ok(tx
                    .replace_manual_roi(&WorkbenchRoiRow {
                        plan: input_cell(&a[0]["plan"]),
                        changed: input_cell(&a[0]["changed"]),
                    })?
                    .evidence())
            }),
            "replace_api_roi" => store.batch_transaction(|tx| {
                Ok(tx
                    .replace_api_roi(&RoiRow {
                        account: input_cell(&a[0]["account"]),
                        plan: input_cell(&a[0]["plan"]),
                        changed: input_cell(&a[0]["changed"]),
                        seen: input_cell(&a[0]["seen"]),
                    })?
                    .evidence())
            }),
            "claim_workbench_roi" => {
                let v = &a[1];
                let fresh = RoiFresh {
                    account: v["account"].as_str().unwrap().into(),
                    old: v["old"].as_str().unwrap().into(),
                    action_change: v["action_change"].as_bool().unwrap(),
                    reason: v["reason"].as_str().unwrap().into(),
                    old_seen: v["old_seen"].as_f64().unwrap(),
                };
                store
                    .batch_transaction(|tx| {
                        tx.claim_workbench_roi(
                            a[0].as_str().unwrap(),
                            &fresh,
                            a[2].as_f64().unwrap(),
                        )
                    })
                    .map(|r| match r {
                        RoiClaimResult::Missing => json!({"kind":"missing"}),
                        RoiClaimResult::Existing(row) => {
                            json!({"kind":"existing","row":row.evidence()})
                        }
                        RoiClaimResult::Skipped(row) => {
                            json!({"kind":"skipped","row":row.evidence()})
                        }
                        RoiClaimResult::Claimed(c) => {
                            claims.insert(a[0].as_str().unwrap().to_owned(), c);
                            json!({"kind":"claimed"})
                        }
                    })
            }
            "finish_workbench_roi" => {
                let c = claims.get(a[0].as_str().unwrap()).unwrap();
                let v = &a[1];
                let msg = v["message"].as_str().unwrap().to_owned();
                let end = match v["kind"].as_str().unwrap() {
                    "updated" => RoiEnd::Updated {
                        finished: v["finished"].as_f64().unwrap(),
                        target_seen: v["target_seen"].as_f64().unwrap(),
                        message: msg,
                    },
                    "not_submitted" => RoiEnd::NotSubmitted { message: msg },
                    _ => RoiEnd::Unknown { message: msg },
                };
                store.batch_transaction(|tx| Ok(tx.finish_workbench_roi(c, &end)?.evidence()))
            }
            _ => panic!("unknown probe method: {method}"),
        };
        output.push(match result {
            Ok(v) => v,
            Err(_) => json!({"error":true}),
        });
    }
    json!({"id":case["id"],"returns":output,"tables":snapshot(&store),"schema":schema(&store)})
}
fn schema(store: &Store) -> Json {
    let db = store.connect().unwrap();
    let mut result = serde_json::Map::new();
    for table in &V6_NAMES[..11] {
        let raw: String = db
            .query_row("SELECT sql FROM sqlite_schema WHERE name=?", [table], |r| {
                r.get(0)
            })
            .unwrap();
        let columns = db
            .prepare(&format!("PRAGMA table_info({table})"))
            .unwrap()
            .query_map([], |r| {
                (0..6)
                    .map(|i| r.get::<_, SqlCell>(i).map(|v| cell_json(&v)))
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        let indices=db.prepare("SELECT name,sql FROM sqlite_schema WHERE type='index' AND tbl_name=? ORDER BY name").unwrap().query_map([table],|r|Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?.map(|s|s.trim_end_matches(';').split_whitespace().collect::<Vec<_>>().join(" "))))).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
        result.insert(table.to_string(),json!({"sql":raw.trim_end_matches(';').split_whitespace().collect::<Vec<_>>().join(" "),"columns":columns,"indices":indices}));
    }
    Json::Object(result)
}
#[test]
#[ignore = "offline original-function differential probe"]
fn r08d_probe() {
    let Some(input) = std::env::var_os("AIXKOM_R08D_INPUT") else {
        return;
    };
    let output = std::env::var_os("AIXKOM_R08D_OUTPUT").expect("probe output");
    let cases: Json = serde_json::from_slice(&std::fs::read(input).unwrap()).unwrap();
    let results = cases
        .as_array()
        .unwrap()
        .iter()
        .map(run)
        .collect::<Vec<_>>();
    std::fs::write(output, serde_json::to_vec(&results).unwrap()).unwrap();
}
