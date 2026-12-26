use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
struct TestClock(AtomicU64);
impl Clock for TestClock {
    fn now(&self) -> f64 {
        f64::from_bits(self.0.load(Ordering::SeqCst))
    }
}
struct Token;
impl crate::http::TokenProvider for Token {
    fn current(&self, _: &str) -> Result<String, String> {
        Ok("synthetic-r16b-token".into())
    }
    fn invalidate(&self, _: &str, _: &str) {}
}
#[test]
#[ignore = "offline original differential controller"]
fn probe() {
    let input: Value =
        serde_json::from_slice(&std::fs::read(std::env::var_os("R16B_INPUT").unwrap()).unwrap())
            .unwrap();
    let root = std::path::Path::new(input["root"].as_str().unwrap());
    let store = Arc::new(Store::open(root).unwrap());
    let clock = Arc::new(TestClock(AtomicU64::new(2e9f64.to_bits())));
    let reader = crate::http::Reader::loopback(
        "100001",
        Arc::new(Token),
        input["port"].as_u64().unwrap() as u16,
        std::time::Duration::from_secs(2),
    )
    .unwrap();
    let ctx = Ctx::new(
        reader,
        store.clone(),
        "a".repeat(64),
        Arc::default(),
        vec![json!({"id":"sample1","name":"sample1","official_name":"","verified_name":true})],
    )
    .unwrap()
    .with_action_clock(clock.clone());
    if let Some(seeds) = input["seeds"].as_array() {
        store
            .batch_transaction(|tx| {
                for seed in seeds {
                    let row = &seed["row"];
                    match seed["table"].as_str().unwrap() {
                        "qc_creations" => {
                            tx.insert_api_creation(&CreationRow {
                                account: text("100001"),
                                product: text(row["product"].as_str().unwrap_or("100002")),
                                name: text(row["name"].as_str().unwrap_or("fixture")),
                                plan: row["plan"].as_str().map(text).unwrap_or(SqlCell::Null),
                                stage: text(row["stage"].as_str().unwrap()),
                                pause: SqlCell::Integer(row["pause"].as_i64().unwrap_or(0)),
                            })?;
                        }
                        "qc_api_plan_groups" => {
                            tx.insert_api_group(&ApiPlanGroupRow {
                                account: text("100001"),
                                product: text("100002"),
                                actors: text(row["actors"].as_str().unwrap()),
                                name: text("fixture"),
                                plan: row["plan"].as_str().map(text).unwrap_or(SqlCell::Null),
                                stage: text(row["stage"].as_str().unwrap()),
                                pause: SqlCell::Integer(0),
                            })?;
                        }
                        "qc_roi" => {
                            tx.replace_api_roi(&RoiRow {
                                account: text("100001"),
                                plan: text(row["plan"].as_str().unwrap()),
                                changed: SqlCell::Real(row["changed"].as_f64().unwrap()),
                                seen: SqlCell::Real(row["seen"].as_f64().unwrap()),
                            })?;
                        }
                        "qc_workbench_roi" => {
                            tx.replace_manual_roi(&WorkbenchRoiRow {
                                plan: text(row["plan"].as_str().unwrap()),
                                changed: SqlCell::Real(row["changed"].as_f64().unwrap()),
                            })?;
                        }
                        "qc_api_creation_scopes" => {
                            tx.replace_api_scope(&ApiScopeRow {
                                account: text("100001"),
                                product: text("100002"),
                                actors: text(row["actors"].as_str().unwrap_or("")),
                                name: text(row["name"].as_str().unwrap_or("fixture")),
                                plan: text(row["plan"].as_str().unwrap_or("")),
                                handles: text(row["handles"].as_str().unwrap()),
                            })?;
                        }
                        _ => panic!("unsupported seed"),
                    }
                }
                Ok(())
            })
            .unwrap();
    }
    let mut replies = Vec::new();
    let mut last_ticket = Value::Null;
    for command in input["commands"].as_array().unwrap() {
        let now = command["now"].as_f64().unwrap_or(2e9);
        clock.0.store(now.to_bits(), Ordering::SeqCst);
        let action = command["action"].as_str().unwrap();
        if action == "api_conflicts" {
            let p = &command["payload"];
            let rows = store
                .read_snapshot(|db| db.api_creation_evidence("100001", "100002"))
                .unwrap();
            let evidence=rows.iter().map(|r|json!({"plan":cell(&r.plan),"stage":cell(&r.stage),"handles":cell(&r.handles)})).collect::<Vec<_>>();
            let prior = p["verified_prior_ids"].as_array().map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            });
            let value = qianchuan_domain::api_claims::conflicts(
                &evidence,
                &p["selected"],
                prior.as_deref(),
            )
            .unwrap();
            replies.push(json!({"ok":true,"data":value}));
            continue;
        }
        if action == "confirm_scope" {
            let p = &command["payload"];
            let result = store
                .batch_transaction(|tx| {
                    confirm(
                        tx,
                        "100001",
                        "100002",
                        p["name"].as_str().unwrap_or("fixture"),
                        "100005",
                        p["actors"].as_str().unwrap_or(""),
                        p["from_inventory"] == true,
                    )
                })
                .unwrap();
            replies.push(json!({"ok":true,"data":result}));
            continue;
        }
        if action.starts_with("parallel_") {
            let mut first = Ctx {
                actions: Arc::default(),
                ..ctx.clone()
            };
            let mut second = Ctx {
                actions: Arc::default(),
                ..ctx.clone()
            };
            let preview = if action == "parallel_publish" {
                "preview"
            } else {
                "roi_preview"
            };
            let apply = if action == "parallel_publish" {
                "publish"
            } else {
                "roi_apply"
            };
            let a = first.action(preview, &command["payload"]).unwrap();
            let b = second.action(preview, &command["payload"]).unwrap();
            let race = Arc::new(Race::new());
            first.write_race = Some(race.clone());
            second.write_race = Some(race);
            let mut result = std::thread::scope(|s| {
                let left = s.spawn(|| {
                    first
                        .action(apply, &json!({"preview_id":a["preview_id"]}))
                        .unwrap()
                });
                let right = s.spawn(|| {
                    second
                        .action(apply, &json!({"preview_id":b["preview_id"]}))
                        .unwrap()
                });
                vec![left.join().unwrap(), right.join().unwrap()]
            });
            result.sort_by_key(|r| r["rows"][0]["status"].as_str().unwrap().to_owned());
            replies.push(json!({"ok":true,"data":result}));
            continue;
        }
        let mut p = command.get("payload").cloned().unwrap_or(json!({}));
        if p["preview_id"] == "$last" {
            p["preview_id"] = last_ticket.clone();
        }
        let result = if action.starts_with("manual_roi_") {
            manual_roi(&store, &p, action == "manual_roi_record", now)
        } else {
            ctx.action(action, &p)
        };
        let reply = match result {
            Ok(v) => {
                if let Some(ticket) = v.get("preview_id") {
                    last_ticket = ticket.clone();
                }
                crate::accept_read(action, &p, &ctx);
                json!({"ok":true,"data":v})
            }
            Err(e) => json!({"ok":false,"error":e.message}),
        };
        replies.push(reply);
    }
    let db = rusqlite::Connection::open_with_flags(
        root.join("toolbox-rust.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let mut tables = serde_json::Map::new();
    for table in [
        "qc_creations",
        "qc_creation_history",
        "qc_api_plan_groups",
        "qc_api_creation_scopes",
        "qc_roi",
        "qc_workbench_roi",
        "qc_workbench_roi_tickets",
        "qc_existing_edits",
        "qc_existing_relation_checks",
        "qc_workbench_receipts",
        "qc_workbench_preflight",
    ] {
        let mut stmt = db.prepare(&format!("SELECT * FROM {table}")).unwrap();
        let n = stmt.column_count();
        let rows: Vec<Value> = stmt
            .query_map([], |r| {
                Ok(Value::Array(
                    (0..n)
                        .map(|i| cell(&r.get::<_, SqlCell>(i).unwrap()))
                        .collect(),
                ))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        tables.insert(table.into(), json!(rows));
    }
    let result = json!({"replies":replies,"tables":tables,"notices":[]});
    std::fs::write(
        input["output"].as_str().unwrap(),
        serde_json::to_vec(&result).unwrap(),
    )
    .unwrap();
}
#[test]
fn manual_records_only_after_the_original_hour_boundary() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let p = json!({"plan_id":"700001"});
    assert_eq!(
        manual_roi(&store, &p, false, 10000.).unwrap()["changed_at"],
        0.
    );
    assert_eq!(
        manual_roi(&store, &p, true, 10000.).unwrap()["changed_at"],
        10000.
    );
    assert_eq!(
        manual_roi(&store, &p, true, 13599.999).unwrap()["changed_at"],
        10000.
    );
    assert_eq!(
        manual_roi(&store, &p, true, 13600.).unwrap()["changed_at"],
        13600.
    );
}

#[test]
fn offline_progress_reopens_partial_batch_without_dispatch() {
    let dir=tempfile::tempdir().unwrap();
    let open=|id|Ctx::new(crate::http::Reader::loopback(id,Arc::new(Token),1,std::time::Duration::from_secs(1)).unwrap(),
        Arc::new(Store::open(dir.path()).unwrap()),"a".repeat(64),Arc::default(),vec![]).unwrap();
    {
        let ctx=open("100001");
        let mut journal=Progress::start(&ctx,"create",&[json!({"id":"1"}),json!({"id":"2"})]).unwrap();
        journal.save(&ctx,0,&json!({"status":"partial","plan_id":"123456"})).unwrap();
    }
    let req=json!({"kind":"build"});
    let proof=open("100001").action("local_receipts",&req).unwrap();
    assert_eq!(proof["rows"][0]["plan_id"],"123456");
    assert_eq!(proof["rows"][1]["status"],"skipped");
    assert_eq!(open("100002").action("local_receipts",&req).unwrap()["rows"],json!([]));
}
