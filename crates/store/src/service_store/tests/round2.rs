use super::*;
use crate::{BatchChange, BatchTable};

fn insert_batch(tx: &BatchWrite<'_>, id: &str, owner: &str, created: f64) -> Result<()> {
    let row =
        json!({"batch":id,"account":owner,"created":created,"started":0,"config":{"label":id}});
    tx.apply(&[BatchChange::Upsert(
        BatchTable::Batch,
        row.as_object().unwrap(),
    )])
}

fn ids(rows: &[serde_json::Map<String, Json>]) -> Vec<String> {
    rows.iter()
        .map(|r| r["batch"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn batches_recent_first_preserves_insertion_history_filter_and_write_snapshot() {
    for order in [["A", "B"], ["B", "A"]] {
        let (_dir, s) = fixture();
        assert!(
            s.read_snapshot(|r| r.workbench_batches_recent_first(None))
                .unwrap()
                .is_empty()
        );
        s.batch_transaction(|tx| {
            for id in order {
                insert_batch(tx, id, "owner", 1000.0)?;
            }
            insert_batch(tx, "other", "other-owner", 2000.0)?;
            // Archive is a preference; the metadata endpoint must not filter it.
            tx.replace_preference(
                Some("workbench_archive:owner"),
                Some("A"),
                r#"{"archived":true}"#,
            )?;
            let rows = tx.read().workbench_batches_recent_first(Some("owner"))?;
            assert_eq!(ids(&rows), vec![order[1], order[0]]);
            assert!(
                rows.iter()
                    .all(|r| r["started"] == 0 && !r.contains_key("rowid"))
            );
            for row in &rows {
                assert_eq!(
                    Some(row.clone()),
                    tx.read()
                        .batch_row(BatchTable::Batch, &[row["batch"].clone()])?
                );
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(
            ids(&s
                .read_snapshot(|r| r.workbench_batches_recent_first(None))
                .unwrap()),
            vec!["other", order[1], order[0]]
        );
        assert!(
            s.read_snapshot(|r| r.workbench_batches_recent_first(Some("absent")))
                .unwrap()
                .is_empty()
        );
    }
}

fn cases() -> Vec<Json> {
    vec![
        json!({"id":"unnamed-null","named":false,"attempt":null,"released":true}),
        json!({"id":"named-null","attempt":null,"released":true}),
        json!({"id":"null-vs-number","submitted":10.0,"attempt":null,"released":false}),
        json!({"id":"number-vs-null","attempt":10.0,"released":false}),
        json!({"id":"number-match","submitted":10.0,"attempt":10.0,"released":true}),
        json!({"id":"number-stale","submitted":11.0,"attempt":10.0,"released":false}),
        json!({"id":"unnamed-some","named":false,"attempt":10.0,"released":false}),
        json!({"id":"item-plan","item_plan":"300001","attempt":null,"released":false}),
        json!({"id":"official-id","official_id":"300001","attempt":null,"released":false}),
        json!({"id":"receipt-plan","receipt_plan":"300001","attempt":null,"released":false}),
        json!({"id":"pause-requested","receipt_stage":"pause_requested","attempt":null,"released":false}),
        json!({"id":"paused","receipt_stage":"paused","attempt":null,"released":false}),
        json!({"id":"needs-confirmation","receipt_stage":"needs_confirmation","attempt":null,"released":false}),
        json!({"id":"review-receipt","receipt_stage":"review","attempt":null,"released":false}),
        json!({"id":"wrong-item-stage","item_stage":"ready","attempt":null,"released":false}),
        json!({"id":"submitted-stage","item_stage":"submitted","attempt":null,"released":true}),
        json!({"id":"no-receipt","receipt":false,"attempt":null,"released":true}),
        json!({"id":"rollback-four-writes","submitted":10.0,"attempt":10.0,"rollback":true,"released":true}),
    ]
}

fn seed_release(s: &Store, case: &Json) {
    s.batch_transaction(|tx|{
        insert_batch(tx,"b","100001",1000.0)?;
        let item=json!({"batch":"b","position":0,"account":"100001","product":"200001","name":"i","stage":"ready","plan":"","message":"ready"});
        tx.apply(&[BatchChange::Upsert(BatchTable::Item,item.as_object().unwrap())])?;
        assert_eq!(tx.claim_workbench_creation("b","i","ready","sending")?,1);
        if case["named"]!=false {
            let name=json!({"tracking":"i","display":"display","submitted":case["submitted"],"official_id":case["official_id"]});
            tx.apply(&[BatchChange::Upsert(BatchTable::PlanName,name.as_object().unwrap())])?;
        }
        if case.get("item_stage").is_some() || case.get("item_plan").is_some() {
            let mut item=item.as_object().unwrap().clone();item.insert("stage".into(),case.get("item_stage").cloned().unwrap_or(json!("sending")));item.insert("plan".into(),case.get("item_plan").cloned().unwrap_or(json!("")));
            tx.apply(&[BatchChange::Upsert(BatchTable::Item,&item)])?;
        }
        if case["receipt"]!=false {
            let stage=case["receipt_stage"].as_str().unwrap_or("waiting");
            tx.insert_receipt(&ReceiptInsert{account:text("100001"),product:text("200001"),name:text("i"),authors:text("[]"),created:SqlCell::Real(1000.0),stage:text(stage),message:text("receipt")})?;
            if let Some(plan)=case["receipt_plan"].as_str(){tx.update_receipt("i",Some(plan),stage,"receipt")?;}
        }
        tx.insert_preflight(Some("i"),"{}")?;Ok(())
    }).unwrap();
}

fn release_snapshot(s: &Store) -> Json {
    s.read_snapshot(|r| {
        Ok(json!({
            "item":r.batch_row(BatchTable::Item,&[json!("i")])?,
            "name":r.batch_row(BatchTable::PlanName,&[json!("i")])?,
            "receipt":r.receipt_by_name("i")?.evidence(),
            "proof":r.preflight(Some("i"))?.evidence()
        }))
    })
    .unwrap()
}

#[test]
fn nullable_release_guards_and_transaction_rollback() {
    for case in cases() {
        let (_dir, s) = fixture();
        seed_release(&s, &case);
        let before = release_snapshot(&s);
        let mut observed = false;
        let result = s.batch_transaction(|tx| {
            let counts =
                tx.release_workbench_creation("b", "i", case["attempt"].as_f64(), "release")?;
            observed = counts.released;
            assert_eq!(
                observed,
                case["released"].as_bool().unwrap(),
                "{}",
                case["id"]
            );
            if counts.released {
                assert_eq!((counts.preflight, counts.items), (1, 1));
                assert_eq!(counts.names, usize::from(case["named"] != false));
                assert_eq!(counts.receipts, usize::from(case["receipt"] != false));
            }
            if case["rollback"] == true {
                return Err(Error::Invalid("round2 rollback"));
            }
            Ok(())
        });
        assert_eq!(result.is_err(), case["rollback"] == true);
        if !observed || case["rollback"] == true {
            assert_eq!(release_snapshot(&s), before, "{}", case["id"]);
        }
    }
    assert!(!super::super::numeric_equal(&text("10"), 10.0));
    assert!(super::super::numeric_equal(&SqlCell::Integer(10), 10.0));
}

#[test]
fn round2_complete_original_function_differential() {
    let temp = tempfile::tempdir().unwrap();
    let mut evidence = Vec::new();
    for case in cases() {
        let (_dir, s) = fixture();
        seed_release(&s, &case);
        let before = release_snapshot(&s);
        let result = s.batch_transaction(|tx| {
            let released = tx
                .release_workbench_creation("b", "i", case["attempt"].as_f64(), "release")?
                .released;
            if case["rollback"] == true {
                return Err(Error::Invalid("round2 rollback"));
            }
            Ok(released)
        });
        evidence.push(json!({"kind":"release","case":case,"before":before,"after":release_snapshot(&s),"returned":result.unwrap_or(case["released"].as_bool().unwrap())}));
    }
    for order in [["A", "B"], ["B", "A"]] {
        let (_dir, s) = fixture();
        s.batch_transaction(|tx| {
            for id in order {
                insert_batch(tx, id, "100001", 1000.0)?;
            }
            insert_batch(tx, "other", "200001", 2000.0)?;
            tx.replace_preference(
                Some("workbench_archive:100001"),
                Some("A"),
                r#"{"archived":true}"#,
            )?;
            Ok(())
        })
        .unwrap();
        for owner in [None, Some("100001"), Some("absent")] {
            let rows = s
                .read_snapshot(|r| r.workbench_batches_recent_first(owner))
                .unwrap();
            evidence.push(json!({"kind":"order","order":order,"owner":owner,"rows":rows}));
        }
    }
    let input = temp.path().join("input.json");
    let output = temp.path().join("output.json");
    std::fs::write(&input, serde_json::to_vec(&evidence).unwrap()).unwrap();
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../migration/r08d/round2/compare.py");
    let python = std::env::var_os("RUST_ANYTHING_PYTHON").expect("env.ps1 Python");
    let result = std::process::Command::new(python)
        .args(["-X", "utf8", "-B"])
        .arg(script)
        .arg(input)
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let result: Json = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
    assert_eq!(result["compared"], 24);
    assert_eq!(result["failures"], 0);
}
