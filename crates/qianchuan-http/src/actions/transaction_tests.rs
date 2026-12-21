use super::*;
#[test]
fn preview_kind_mismatch_preserves_ticket_and_consumption_is_final() {
    let mut state = State::default();
    let key = state.ticket("create", json!([1]));
    assert!(state.consume(&json!({"preview_id":key}), "roi").is_err());
    assert_eq!(
        state.consume(&json!({"preview_id":key}), "create").unwrap(),
        json!([1])
    );
    assert!(state.consume(&json!({"preview_id":key}), "create").is_err());
    let old = state.ticket("create", json!(0));
    let current = state.ticket("roi", json!(1));
    assert!(state.consume(&json!({"preview_id":old}), "create").is_err());
    assert!(state.consume(&json!({"preview_id":current}), "roi").is_ok());
}
#[test]
fn confirm_decodes_scope_json_and_does_not_confirm_named_inventory() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    for (index, raw, expected) in [
        (0, "broken", "[]"),
        (1, "[ \"中文\" ]", "[\"\\u4e2d\\u6587\"]"),
        (2, "true", "true"),
    ] {
        let pid = format!("10000{index}");
        store
            .batch_transaction(|tx| {
                tx.insert_api_creation(&CreationRow {
                    account: text("100001"),
                    product: text(&pid),
                    name: text("named"),
                    plan: SqlCell::Null,
                    stage: text("pending_named"),
                    pause: SqlCell::Integer(0),
                })?;
                tx.replace_api_scope(&ApiScopeRow {
                    account: text("100001"),
                    product: text(&pid),
                    actors: text(""),
                    name: text("named"),
                    plan: text(""),
                    handles: text(raw),
                })?;
                assert!(!confirm(tx, "100001", &pid, "named", "900001", "", true)?);
                assert!(confirm(tx, "100001", &pid, "named", "900001", "", false)?);
                let scope = tx
                    .read()
                    .api_scope(api_key("100001", &pid, "named", ""), "900001")?
                    .unwrap();
                assert_eq!(string(&scope.handles), expected);
                assert!(
                    tx.read()
                        .api_scope(api_key("100001", &pid, "named", ""), "")?
                        .is_none()
                );
                Ok(())
            })
            .unwrap();
    }
}
#[test]
fn rejected_creation_release_restores_archived_prior_in_one_transaction() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .batch_transaction(|tx| {
            tx.insert_api_creation(&CreationRow {
                account: text("100001"),
                product: text("100002"),
                name: text("prior"),
                plan: text("900001"),
                stage: text("created"),
                pause: SqlCell::Integer(0),
            })?;
            Ok(())
        })
        .unwrap();
    let row = json!({"id":"100002","accounts":["100003"],"action":"active"});
    let item = json!({"verified_other_plan":"900001"});
    store
        .batch_transaction(|tx| {
            assert!(
                publish::reserve(
                    tx,
                    "100001",
                    &row,
                    "next",
                    &item,
                    false,
                    &json!(["sample1"])
                )?
                .is_empty()
            );
            assert_eq!(
                tx.read()
                    .creation_history(Some("100001"), Some("100002"))?
                    .len(),
                1
            );
            let counts =
                tx.release_api_creation(api_key("100001", "100002", "next", ""), Some("900001"))?;
            assert_eq!(counts.restored, 1);
            let prior = tx
                .read()
                .api_creation(Some("100001"), Some("100002"))?
                .unwrap();
            assert_eq!(cell(&prior.plan), "900001");
            assert!(
                tx.read()
                    .api_scope(api_key("100001", "100002", "next", ""), "")?
                    .is_none()
            );
            Ok(())
        })
        .unwrap();
}
#[test]
fn reserve_validation_and_archive_roll_back_together() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let row = json!({"id":"100002","accounts":["100003"],"action":"active"});
    let result: aixkom_store::Result<()> = store.batch_transaction(|tx| {
        assert!(
            publish::reserve(
                tx,
                "100001",
                &row,
                "reserved",
                &json!({}),
                false,
                &json!(["sample1"])
            )?
            .is_empty()
        );
        Err(aixkom_store::Error::Invalid("injected rollback"))
    });
    assert!(result.is_err());
    assert!(
        store
            .read_snapshot(|db| db.creations(Some("100001")))
            .unwrap()
            .is_empty()
    );
}
#[test]
fn manual_record_concurrency_uses_one_immediate_transaction() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(root.path()).unwrap());
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let results = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let store = store.clone();
                let barrier = barrier.clone();
                scope.spawn(move || {
                    barrier.wait();
                    manual_roi(&store, &json!({"plan_id":"700001"}), true, 10000.).unwrap()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(results[0], results[1]);
    assert_eq!(results[0]["changed_at"], 10000.);
}
