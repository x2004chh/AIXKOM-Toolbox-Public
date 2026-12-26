//! The active batch and history move together. Old JSON is a read-only migration source.
use super::*;
use rusqlite::{Connection, OptionalExtension, params};
type ResultDb<T> = Result<T, Box<dyn std::error::Error>>;
fn open(dir: &Path) -> ResultDb<Connection> {
    fs::create_dir_all(dir)?;
    let db = Connection::open(dir.join("batches.sqlite3"))?;
    db.busy_timeout(Duration::from_secs(3))?;
    db.execute_batch("PRAGMA synchronous=FULL;
 CREATE TABLE IF NOT EXISTS batches(id TEXT PRIMARY KEY, body BLOB NOT NULL, changed INTEGER NOT NULL);
 CREATE TABLE IF NOT EXISTS current(single INTEGER PRIMARY KEY CHECK(single=1), id TEXT NOT NULL REFERENCES batches(id));")?;
    Ok(db)
}
pub(super) fn save(dir: &Path, b: &Batch) -> ResultDb<()> {
    let mut db = open(dir)?;
    let tx = db.transaction()?;
    tx.execute("INSERT INTO batches VALUES(?1,?2,?3) ON CONFLICT(id) DO UPDATE SET body=excluded.body,changed=max(batches.changed+1,excluded.changed)",
 params![b.id,serde_json::to_vec(b)?,chrono::Utc::now().timestamp_millis()])?;
    tx.execute(
        "INSERT INTO current VALUES(1,?1) ON CONFLICT(single) DO UPDATE SET id=excluded.id",
        [&b.id],
    )?;
    tx.commit()?;
    Ok(())
}
pub(super) fn load(dir: &Path) -> ResultDb<Option<Batch>> {
    if !dir.join("batches.sqlite3").try_exists()? && !dir.join("current.json").try_exists()? {
        return Ok(None);
    }
    let db = open(dir)?;
    let stored: Option<Vec<u8>> = db
        .query_row("SELECT body FROM batches JOIN current USING(id)", [], |r| {
            r.get(0)
        })
        .optional()?;
    let migrate = stored.is_none();
    let bytes = match stored {
        Some(data) => data,
        None if dir.join("current.json").try_exists()? => fs::read(dir.join("current.json"))?,
        None => return Ok(None),
    };
    let b: Batch = serde_json::from_slice(&bytes)?;
    if !valid_id(&b.id) {
        return Err("invalid batch".into());
    }
    if migrate {
        save(dir, &b)?;
    }
    Ok(Some(b))
}
// On-demand summaries only. Never expose paths, ASR text, prompts or resume tokens.
pub(super) fn page(dir: &Path, offset: u32) -> ResultDb<Value> {
    let path = dir.join("batches.sqlite3");
    if !path.try_exists()? {
        return Ok(json!({"items":[], "more":false}));
    }
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_millis(500))?;
    let mut stmt = db.prepare(
        "SELECT id,changed,body FROM batches ORDER BY changed DESC,id DESC LIMIT 21 OFFSET ?1",
    )?;
    let mut result = stmt.query([offset])?;
    let mut items = Vec::new();
    while let Some(row) = result.next()? {
        if items.len() == 20 {
            return Ok(json!({"items":items,"more":true}));
        }
        let id: String = row.get(0)?;
        let changed: i64 = row.get(1)?;
        let bytes: Vec<u8> = row.get(2)?;
        let Ok(b) = serde_json::from_slice::<Batch>(&bytes) else {
            items.push(json!({"id":id,"changed":changed,"invalid":true}));
            continue;
        };
        let names: Vec<_> = b.items.iter().map(|i| &i.name).collect();
        let saved: usize = b.items.iter().map(|i| i.saved).sum();
        let failed = b.items.iter().filter(|i| i.step == Step::Failed).count();
        let stage = if b.subtitles_only {
            "字幕"
        } else if b.filter_only {
            "选段"
        } else {
            "导出"
        };
        items.push(
            json!({"id":id,"changed":changed,"stage":stage,"names":names,
            "rule":b.rule_name,"complete":b.complete(),"saved":saved,"failed":failed}),
        );
    }
    Ok(json!({"items":items,"more":false}))
}
pub(crate) fn snapshot(dir: &Path, limit: u64) -> Option<(Vec<u8>, std::time::SystemTime)> {
    let db = Connection::open_with_flags(
        dir.join("batches.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .ok()?;
    db.busy_timeout(Duration::from_millis(250)).ok()?;
    let (data, ms): (Vec<u8>, u64) = db
        .query_row(
            "SELECT body,changed FROM batches JOIN current USING(id) WHERE length(body)<=?1",
            [limit],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    Some((
        data,
        std::time::UNIX_EPOCH.checked_add(Duration::from_millis(ms))?,
    ))
}
#[test]
fn corrupt_checkpoint_never_reuses_legacy() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let db = open(root).unwrap();
    db.execute_batch(
        "INSERT INTO batches VALUES('bad',x'ff',12);INSERT INTO current VALUES(1,'bad');",
    )
    .unwrap();
    let b = Batch {
        id: "20261219-230000-ab624f".into(),
        subtitles_only: true,
        filter_only: false,
        grouped: true,
        export_only: false,
        rule_version_id: String::new(),
        rule_name: "转录".into(),
        ai: None,
        items: vec![],
    };
    fs::write(root.join("current.json"), serde_json::to_vec(&b).unwrap()).unwrap();
    assert!(load(root).is_err());
    assert_eq!(snapshot(root, 100).unwrap().0, vec![255]);
}
#[test]
fn migrate_and_reopen_history() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut b = Batch {
        id: "20261219-230000-ab624f".into(),
        subtitles_only: true,
        filter_only: false,
        grouped: true,
        export_only: false,
        rule_version_id: String::new(),
        rule_name: "转录".into(),
        ai: None,
        items: vec![],
    };
    let orig = serde_json::to_vec(&b).unwrap();
    fs::write(root.join("current.json"), &orig).unwrap();
    assert_eq!(load(root).unwrap().unwrap().id, b.id);
    b.id = "20261219-230001-ab624f".into();
    save(root, &b).unwrap();
    assert_eq!(load(root).unwrap().unwrap().id, b.id);
    let history = page(root, 0).unwrap();
    assert_eq!(history["items"].as_array().unwrap().len(), 2);
    assert!(
        page(root, 2).unwrap()["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(load(root).unwrap().unwrap().id, b.id);
    assert_eq!(fs::read(root.join("current.json")).unwrap(), orig);
    assert_eq!(
        open(root)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM batches", [], |r| r.get::<_, usize>(0))
            .unwrap(),
        2
    );
}
