use crate::{Provenance, QT_DB, Report, Result, filter::*};
use aixkom_store::{BatchTable, ColumnKind, LegacyRecord, decode};
use rusqlite::{Connection, OpenFlags, Row};
use serde_json::{Map, Value};
use std::path::Path;

const PREFERENCES_TABLE: &str = "qc_preferences";
const ARCHIVE_PREFIX: &str = "workbench_archive:";
const ARCHIVE_SELECT: &str = "SELECT substr(account,19),name,value FROM qc_preferences
    WHERE substr(account,1,18)='workbench_archive:' ORDER BY account,name";

pub fn read(
    path: &Path,
    root: &Path,
    rows: &mut Vec<LegacyRecord>,
    report: &mut Report,
) -> Result<()> {
    // This path is the private temporary copy. SQLite may rebuild SHM, replay
    // an ordinary rollback journal or checkpoint the copied WAL there.
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")?;
    let tx = db.transaction()?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let application_id: i64 = tx.pragma_query_value(None, "application_id", |r| r.get(0))?;
    let mut stmt = tx.prepare(
        "SELECT name,type FROM pragma_table_list
        WHERE schema='main' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )?;
    let mut tables = stmt.query([])?;
    while let Some(row) = tables.next()? {
        let name: String = row.get(0)?;
        let kind: String = row.get(1)?;
        if private_name(&name) {
            report.skip("credential_tables");
        } else if version != 0 || application_id != 0 || kind != "table" {
            report.skip("unknown_versions");
        } else if name == PREFERENCES_TABLE {
            preferences(&tx, root, rows, report)?;
        } else if let Some(table) = BatchTable::ALL.iter().find(|t| t.name() == name)
            && *table != BatchTable::Archive
        {
            read_table(&tx, *table, root, rows, report)?;
        } else if matches!(
            name.as_str(),
            "qc_workbench_receipts"
                | "qc_workbench_preflight"
                | "qc_creations"
                | "qc_creation_history"
                | "qc_api_plan_groups"
                | "qc_api_creation_scopes"
                | "qc_existing_edits"
                | "qc_workbench_roi_tickets"
        ) {
            report.skip("execution_evidence_tables");
        } else {
            report.skip("unknown_tables");
        }
    }
    Ok(())
}

struct Layout {
    names: Vec<String>,
    keys: Vec<String>,
    generated: Vec<String>,
}

fn layout(db: &Connection, table: &str) -> Result<Layout> {
    let mut stmt =
        db.prepare("SELECT name,pk,hidden FROM pragma_table_xinfo(?1,'main') ORDER BY cid")?;
    let mut rows = stmt.query([table])?;
    let mut names = Vec::new();
    let mut keys = Vec::new();
    let mut generated = Vec::new();
    while let Some(row) = rows.next()? {
        let name: String = row.get(0)?;
        let order: i64 = row.get(1)?;
        if order > 0 {
            keys.push((order, name.clone()));
        }
        if row.get::<_, i64>(2)? != 0 {
            generated.push(name.clone());
        }
        names.push(name);
    }
    keys.sort();
    Ok(Layout {
        names,
        generated,
        keys: keys.into_iter().map(|(_, name)| name).collect(),
    })
}

fn inspect(layout: &Layout, allowed: &[&str], report: &mut Report) -> bool {
    for name in &layout.names {
        if !blocked_key(name, report) && !allowed.contains(&name.as_str()) {
            report.skip("unknown_fields");
        }
    }
    if allowed.iter().any(|name| {
        !layout.names.iter().any(|column| column == name)
            || layout.generated.iter().any(|column| column == name)
    }) {
        report.skip("unknown_versions");
        return false;
    }
    true
}

fn read_table(
    db: &Connection,
    table: BatchTable,
    root: &Path,
    output: &mut Vec<LegacyRecord>,
    report: &mut Report,
) -> Result<()> {
    let cols = table.columns();
    let names: Vec<_> = cols.iter().map(|c| c.name).collect();
    let current_keys: Vec<_> = cols
        .iter()
        .filter(|c| c.primary_key)
        .map(|c| c.name)
        .collect();
    let layout = layout(db, table.name())?;
    if !inspect(&layout, &names, report) {
        return Ok(());
    }
    let (keys, version) = if layout.keys == current_keys {
        (current_keys, "python-1.11.0/sqlite-0")
    } else if table == BatchTable::Item && layout.keys == ["batch", "product"] {
        (
            vec!["batch", "product"],
            "python-1.11.0/sqlite-0/product-key",
        )
    } else {
        report.skip("unknown_versions");
        return Ok(());
    };
    // SQL identifiers below are from statically defined contracts only.
    let mut order = keys.join(",");
    if table == BatchTable::Item {
        order = format!("batch,position,{order}");
    }
    let sql = format!(
        "SELECT {} FROM {} ORDER BY {order}",
        names.join(","),
        table.name()
    );
    let mut stmt = db.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    let source = Provenance {
        root,
        file: QT_DB,
        table: table.name(),
        version,
    };
    while let Some(row) = rows.next()? {
        let mut data = Map::new();
        for (index, column) in cols.iter().enumerate() {
            let Some(value) = row_field(table, row, index, column, report) else {
                break;
            };
            data.insert(column.name.into(), value);
        }
        if data.len() != cols.len() {
            report.skip("invalid_records");
            continue;
        }
        let key = composite_key(keys.iter().map(|key| &data[*key]));
        output.push(source.record(key, data.into(), report));
    }
    Ok(())
}

fn composite_key<'a>(values: impl Iterator<Item = &'a Value>) -> String {
    Value::Array(values.cloned().collect()).to_string()
}

fn row_field(
    table: BatchTable,
    row: &Row<'_>,
    index: usize,
    column: &aixkom_store::Column,
    report: &mut Report,
) -> Option<Value> {
    let raw = decode(column, row.get(index).ok()?).ok()?;
    if column.primary_key && column.kind == ColumnKind::Text && !raw.as_str().is_some_and(safe_id) {
        return None;
    }
    let shape = match (table, column.name) {
        (BatchTable::Batch, "config") => Shape::Object(CONFIG),
        (BatchTable::RosterObservation | BatchTable::RosterAttempt, "data") => {
            Shape::Object(ROSTER)
        }
        (_, _) if column.kind == ColumnKind::Array => Shape::Leaves,
        _ => Shape::Leaf,
    };
    let filtered = filter(&raw, shape, report)?;
    if column.primary_key && filtered != raw {
        return None;
    }
    Some(filtered)
}

fn preferences(
    db: &Connection,
    root: &Path,
    output: &mut Vec<LegacyRecord>,
    report: &mut Report,
) -> Result<()> {
    let layout = layout(db, PREFERENCES_TABLE)?;
    if !inspect(&layout, &["account", "name", "value"], report) {
        return Ok(());
    }
    if layout.keys != ["account", "name"] {
        report.skip("unknown_versions");
        return Ok(());
    }
    let mut stmt = db.prepare(
        "SELECT account,name,value FROM qc_preferences
        WHERE account IS NULL OR substr(account,1,18)<>'workbench_archive:'",
    )?;
    let mut excluded = stmt.query([])?;
    while let Some(row) = excluded.next()? {
        let account: Option<String> = row.get(0)?;
        let name: Option<String> = row.get(1)?;
        if account.as_deref().is_some_and(private_name)
            || name.as_deref().is_some_and(private_name)
            || name.as_deref() == Some("oauth_app_id")
        {
            report.skip("credential_records");
        } else if importable_preference(account.as_deref(), name.as_deref()) {
            let value: String = row.get(2)?;
            let source = Provenance {
                root,
                file: QT_DB,
                table: PREFERENCES_TABLE,
                version: "python-1.11.0/sqlite-0",
            };
            let key = composite_key([serde_json::json!(account), serde_json::json!(name)].iter());
            // The envelope is JSON; value is an opaque string, never parsed or normalized.
            output.push(source.record(
                key,
                serde_json::json!({"account":account,"name":name,"value":value}),
                report,
            ));
        } else {
            report.skip("unmapped_preferences");
        }
    }
    debug_assert_eq!(ARCHIVE_PREFIX.len(), 18);
    let mut stmt = db.prepare(ARCHIVE_SELECT)?;
    let mut rows = stmt.query([])?;
    let source = Provenance {
        root,
        file: QT_DB,
        table: BatchTable::Archive.name(),
        version: "python-1.11.0/sqlite-0",
    };
    while let Some(row) = rows.next()? {
        let account = row.get::<_, String>(0).ok().filter(|id| safe_id(id));
        let batch = row.get::<_, String>(1).ok().filter(|id| safe_id(id));
        let raw = row
            .get::<_, String>(2)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
        if let (Some(account), Some(batch), Some(raw)) = (account, batch, raw)
            && let Some(state) = object(&raw, ARCHIVE, report)
        {
            let key =
                composite_key([Value::from(account.as_str()), Value::from(batch.as_str())].iter());
            output.push(source.record(
                key,
                serde_json::json!({"account":account,"batch":batch,"value":state}),
                report,
            ));
        } else {
            report.skip("invalid_records");
        }
    }
    Ok(())
}

fn importable_preference(account: Option<&str>, name: Option<&str>) -> bool {
    let (Some(account), Some(name)) = (account, name) else {
        return false;
    };
    if account.starts_with("lookup:") && safe_id(account) {
        matches!(
            name,
            "catalog"
                | "authors"
                | "product_ids"
                | "last_review"
                | "plan_import"
                | "campaign_switches"
                | "campaign_switch_times"
                | "douyin_accounts"
        )
    } else if account.starts_with("workbench_draft_v1:") && safe_id(account) {
        matches!(name, "batch_create" | "gap_fill")
    } else {
        (name == "palette" && account.is_empty()) || (name == "template" && safe_id(account))
    }
}

#[cfg(test)]
mod preference_tests {
    use crate::{ImportOptions, import};
    use aixkom_store::Store;
    use rusqlite::{Connection, params};
    use sha2::{Digest, Sha256};

    #[test]
    fn imports_raw_preferences_skips_credential_names_and_preserves_source_hash() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("copy");
        std::fs::create_dir(&old).unwrap();
        let path = old.join("qianchuan.sqlite3");
        let db = Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE qc_preferences(account TEXT,name TEXT,value TEXT NOT NULL,PRIMARY KEY(account,name))").unwrap();
        let raw = "  中文🧵\n{invalid JSON}\t\0";
        for name in [
            "catalog",
            "authors",
            "product_ids",
            "last_review",
            "plan_import",
            "campaign_switches",
            "campaign_switch_times",
            "douyin_accounts",
        ] {
            db.execute(
                "INSERT INTO qc_preferences VALUES('lookup:1',?,?)",
                params![name, raw],
            )
            .unwrap();
        }
        for (account, name) in [
            ("", "palette"),
            ("1", "template"),
            ("workbench_draft_v1:fixture:1", "batch_create"),
            ("workbench_draft_v1:fixture:1", "gap_fill"),
            ("", "oauth_app_id"),
            ("lookup:1", "access_token"),
            ("lookup:1", "cookie"),
            ("lookup:1", "unknown"),
        ] {
            db.execute(
                "INSERT INTO qc_preferences VALUES(?,?,?)",
                params![account, name, "synthetic"],
            )
            .unwrap();
        }
        drop(db);
        let before = Sha256::digest(std::fs::read(&path).unwrap());
        let store = Store::open(&root.path().join("new")).unwrap();
        let report = import(
            &store,
            ImportOptions {
                source_copy: &old,
                migration_batch: "fixture",
                templates: &[],
            },
        )
        .unwrap();
        assert!(report.source_unchanged);
        assert_eq!(report.imported["qc_preferences"], 12);
        assert_eq!(report.skipped["credential_records"], 3);
        assert_eq!(report.skipped["unmapped_preferences"], 1);
        assert_eq!(before, Sha256::digest(std::fs::read(&path).unwrap()));
        let source = aixkom_store::checked_root(&old)
            .unwrap()
            .join("qianchuan.sqlite3")
            .to_string_lossy()
            .into_owned();
        let rows = store
            .read_snapshot(|r| r.legacy_records(&source, "qc_preferences"))
            .unwrap();
        for row in &rows {
            if row.payload["account"] == "lookup:1" {
                assert_eq!(
                    row.payload["value"].as_str().unwrap().as_bytes(),
                    raw.as_bytes()
                );
            }
        }
        let again = import(
            &store,
            ImportOptions {
                source_copy: &old,
                migration_batch: "again",
                templates: &[],
            },
        )
        .unwrap();
        assert_eq!(again.duplicates["qc_preferences"], 12);
        assert_eq!(before, Sha256::digest(std::fs::read(&path).unwrap()));
        assert!(
            !serde_json::to_string(&report)
                .unwrap()
                .contains("access_token")
        );
    }
}
