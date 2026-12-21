use crate::*;
use rusqlite::{Connection, ErrorCode, types::Value as SqlValue};

#[test]
fn lookup_atomic_commit_rollback_and_raw_text() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let raw = "  非ASCII🧵\n{invalid JSON}\t\0";
    store
        .batch_transaction(|tx| {
            assert_eq!(
                tx.replace_preference(Some("lookup:1"), Some("catalog"), raw)?,
                1
            );
            assert_eq!(tx.insert_excluded(Some("2"), "商品", "款号")?, 1);
            assert_eq!(tx.insert_excluded(Some("2"), "ignored", "ignored")?, 0);
            assert_eq!(
                tx.read()
                    .preference(Some("lookup:1"), Some("catalog"))?
                    .unwrap()
                    .as_bytes(),
                raw.as_bytes()
            );
            assert_eq!(tx.read().excluded_ids()?, vec![Some("2".into())]);
            Ok(())
        })
        .unwrap();
    let failed: Result<()> = store.batch_transaction(|tx| {
        tx.replace_preference(Some("lookup:1"), Some("catalog"), "changed")?;
        assert_eq!(tx.delete_excluded(Some("2"))?, 1);
        tx.correct_style(Some("2"), "changed")?;
        Err(Error::Invalid("fixture rollback"))
    });
    assert!(failed.is_err());
    let sql_failed: Result<()> = store.batch_transaction(|tx| {
        tx.replace_preference(Some("lookup:1"), Some("catalog"), "changed")?;
        tx.delete_excluded(Some("2"))?;
        tx.read().product_styles("invalid")?;
        Ok(())
    });
    assert!(matches!(sql_failed, Err(Error::Sql(_))));
    store
        .read_snapshot(|r| {
            assert_eq!(
                r.preference(Some("lookup:1"), Some("catalog"))?
                    .unwrap()
                    .as_bytes(),
                raw.as_bytes()
            );
            assert_eq!(r.excluded_products()?[0].name, "商品");
            assert!(r.product_styles("[\"2\"]")?.is_empty());
            Ok(())
        })
        .unwrap();
}

#[test]
fn lookup_immediate_blocks_second_writer_and_snapshot_is_stable() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let other = store.clone();
    store
        .batch_transaction(|tx| {
            tx.replace_preference(Some("a"), Some("b"), "first")?;
            // Join while holding the lock; zero timeout proves lock exclusion without sleeps.
            std::thread::spawn(move || {
                let mut db = other.connect().unwrap();
                db.busy_timeout(std::time::Duration::ZERO).unwrap();
                let error = db
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                    .unwrap_err();
                assert_eq!(error.sqlite_error_code(), Some(ErrorCode::DatabaseBusy));
            })
            .join()
            .unwrap();
            Ok(())
        })
        .unwrap();
    store
        .read_snapshot(|r| {
            assert_eq!(
                r.preference(Some("a"), Some("b"))?.as_deref(),
                Some("first")
            );
            store.batch_transaction(|tx| tx.replace_preference(Some("a"), Some("b"), "second"))?;
            assert_eq!(
                r.preference(Some("a"), Some("b"))?.as_deref(),
                Some("first")
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(
        store
            .read_snapshot(|r| r.preference(Some("a"), Some("b")))
            .unwrap()
            .as_deref(),
        Some("second")
    );
}

#[test]
fn lookup_query_order_nulls_json_and_like_match_sqlite() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    assert!(
        store
            .read_snapshot(|r| r.latest_review())
            .unwrap()
            .is_none()
    );
    store
        .batch_transaction(|tx| {
            for (account, value) in [
                ("lookup:self", "{}"),
                (
                    "lookup:older",
                    r#"{"label":"旧","updated_at":2,"items":[]}"#,
                ),
                ("LOOKUP:new", r#"{"label":5,"updated_at":10,"items":[1,2]}"#),
                ("lookup:null", "{}"),
                ("other", "invalid"),
            ] {
                tx.replace_preference(Some(account), Some("catalog"), value)?;
            }
            for (account, raw) in [
                ("lookup:a", r#"{"at":1}"#),
                ("LOOKUP:b", r#"{"at":9}"#),
                ("lookup:c", "{}"),
                ("other", "invalid"),
            ] {
                tx.replace_preference(Some(account), Some("last_review"), raw)?;
            }
            tx.insert_excluded(Some("10"), "ten", "")?;
            tx.insert_excluded(Some("2"), "two", "")?;
            tx.insert_excluded(None, "null1", "")?;
            tx.insert_excluded(None, "null2", "")?;
            assert_eq!(tx.delete_excluded(None)?, 0);
            assert_eq!(tx.delete_excluded(Some("missing"))?, 0);
            tx.replace_preference(None, Some("n"), "1")?;
            tx.replace_preference(None, Some("n"), "2")?;
            tx.replace_preference(Some("a"), None, "3")?;
            Ok(())
        })
        .unwrap();
    let db = store.connect().unwrap();
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM qc_preferences WHERE account IS NULL AND name='n'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
    let before: i64 = db
        .query_row(
            "SELECT rowid FROM qc_preferences WHERE account='lookup:self' AND name='catalog'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    store
        .batch_transaction(|tx| tx.replace_preference(Some("lookup:self"), Some("catalog"), "{}"))
        .unwrap();
    let after: i64 = db
        .query_row(
            "SELECT rowid FROM qc_preferences WHERE account='lookup:self' AND name='catalog'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_ne!(
        before, after,
        "REPLACE must delete/insert rather than UPDATE"
    );
    store
        .read_snapshot(|r| {
            let rows = r.other_catalogs(Some("lookup:self"))?;
            assert_eq!(
                rows.iter().map(|r| r.account.as_str()).collect::<Vec<_>>(),
                ["LOOKUP:new", "lookup:older", "lookup:null"]
            );
            assert_eq!(rows[0].label, SqlValue::Integer(5));
            assert_eq!(rows[0].count, Some(2));
            assert_eq!(rows[1].count, Some(0));
            assert_eq!(rows[2].count, None);
            assert_eq!(rows[2].updated_at, SqlValue::Null);
            assert!(r.other_catalogs(None)?.is_empty());
            assert_eq!(r.latest_review()?.as_deref(), Some(r#"{"at":9}"#));
            assert_eq!(
                r.excluded_products()?
                    .iter()
                    .map(|p| p.id.as_deref())
                    .collect::<Vec<_>>(),
                [None, None, Some("10"), Some("2")]
            );
            assert!(r.preference(None, Some("n"))?.is_none());
            assert!(r.preference(Some("a"), None)?.is_none());
            Ok(())
        })
        .unwrap();
    store
        .batch_transaction(|tx| {
            tx.replace_preference(Some("lookup:bad"), Some("catalog"), "invalid")?;
            tx.replace_preference(Some("lookup:bad"), Some("last_review"), "invalid")?;
            Ok(())
        })
        .unwrap();
    store.read_snapshot(|r| {
        for result in [r.other_catalogs(Some("lookup:self")).map(|_|()),r.latest_review().map(|_|())] {
            assert!(matches!(result,Err(Error::Sql(rusqlite::Error::SqliteFailure(_,Some(ref message)))) if message=="malformed JSON"));
        }
        Ok(())
    }).unwrap();
}

#[test]
fn lookup_style_upserts_preserve_correction_defaults_and_clock() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .batch_transaction(|tx| {
            assert_eq!(tx.correct_style(Some("2"), "修正")?, 1);
            let initial = tx.read().product_styles(r#"["2"]"#)?;
            assert_eq!(
                (&*initial[0].code, &*initial[0].issue, initial[0].checked_at),
                ("", "", 0)
            );
            assert_eq!(tx.observe_style(Some("2"), "observed", "", 10)?, 1);
            assert_eq!(tx.observe_style(Some("2"), "stale", "", 9)?, 0);
            assert_eq!(tx.observe_style(Some("2"), "equal", "issue", 10)?, 1);
            tx.observe_style(Some("10"), "ten", "", 1)?;
            tx.correct_style(None, "null")?;
            let rows = tx.read().product_styles(r#"["2","10","2",null]"#)?;
            assert_eq!(
                rows.iter()
                    .map(|r| r.product.as_deref())
                    .collect::<Vec<_>>(),
                [Some("10"), Some("2")]
            );
            assert_eq!(
                (&*rows[1].code, &*rows[1].issue, &*rows[1].correction),
                ("equal", "issue", "修正")
            );
            assert!(tx.read().product_styles("[]")?.is_empty());
            assert!(tx.read().product_styles("invalid").is_err());
            Ok(())
        })
        .unwrap();
}

fn v4(root: &std::path::Path) -> Connection {
    let db = Connection::open(root.join(crate::DB)).unwrap();
    for sql in &crate::MIGRATIONS[..4] {
        db.execute_batch(sql).unwrap();
    }
    db.pragma_update(None, "application_id", crate::APP_ID)
        .unwrap();
    db.pragma_update(None, "user_version", 4).unwrap();
    db.execute(
        "INSERT INTO qc_excluded_products VALUES('1','kept','code')",
        [],
    )
    .unwrap();
    db
}

#[test]
fn lookup_schema_new_and_v4_upgrade_match_original() {
    for upgrade in [false, true] {
        let root = tempfile::tempdir().unwrap();
        if upgrade {
            drop(v4(root.path()));
        }
        let store = Store::open(root.path()).unwrap();
        let db = store.connect().unwrap();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .unwrap(),
            crate::SCHEMA_VERSION
        );
        let columns=db.prepare("SELECT name,type,\"notnull\",dflt_value,pk FROM pragma_table_info('qc_preferences')").unwrap().query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,i64>(2)?,r.get::<_,Option<String>>(3)?,r.get::<_,i64>(4)?))).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
        assert_eq!(
            columns,
            vec![
                ("account".into(), "TEXT".into(), 0, None, 1),
                ("name".into(), "TEXT".into(), 0, None, 2),
                ("value".into(), "TEXT".into(), 1, None, 0)
            ]
        );
        assert!(
            db.execute("INSERT INTO qc_preferences VALUES('a','b',NULL)", [])
                .is_err()
        );
        if upgrade {
            assert_eq!(
                store.read_snapshot(|r| r.excluded_products()).unwrap()[0].name,
                "kept"
            );
        }
        db.pragma_update(None, "user_version", 7).unwrap();
        assert!(matches!(Store::open(root.path()), Err(Error::Schema(7))));
    }
}

#[test]
fn lookup_v5_failure_rolls_back_ddl_data_and_version() {
    let root = tempfile::tempdir().unwrap();
    let db = v4(root.path());
    db.execute_batch("CREATE TABLE qc_product_styles_v4 (sentinel TEXT)")
        .unwrap();
    assert!(Store::open(root.path()).is_err());
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        4
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name='qc_preferences'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("SELECT name FROM qc_excluded_products", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "kept"
    );
    db.execute_batch("DROP TABLE qc_product_styles_v4").unwrap();
    Store::open(root.path()).unwrap();
}
