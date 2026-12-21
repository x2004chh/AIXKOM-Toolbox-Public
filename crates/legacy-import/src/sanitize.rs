//! Build a native legacy-format input from the existing import filters.
//! The caller owns a fixed, disposable staging directory; no raw file is copied
//! to the system temporary directory by this entry point.
use crate::{Error, Report, Result, database, documents};
use aixkom_store::{BatchTable, ColumnKind, LegacyRecord, check_plain_file, checked_root};
use rusqlite::{Connection, params_from_iter, types::Value as Sql};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path};

pub fn sanitize(staging: &Path, input: &Path) -> Result<Report> {
    let staging = checked_root(staging)?;
    let input = checked_root(input)?;
    if staging.starts_with(&input) || input.starts_with(&staging) || input.exists() {
        return Err(Error::InvalidSelection);
    }
    let mut report = Report {
        migration_batch: "upgrade".into(),
        ..Report::default()
    };
    let mut rows = Vec::new();
    for name in documents::FILES {
        let path = staging.join(name);
        if check_plain_file(&path)? {
            documents::read(
                &fs::read(path)?,
                name,
                false,
                &input,
                &mut rows,
                &mut report,
            )?;
        }
    }
    if check_plain_file(&staging.join(crate::QT_DB))? {
        database::read(&staging.join(crate::QT_DB), &input, &mut rows, &mut report)?;
    }
    fs::create_dir_all(&input)?;
    let result = emit(&input, &rows);
    if result.is_err() {
        fs::remove_dir_all(&input)?;
    }
    result?;
    // Staging SQLite recovery may mutate sidecars. Only the orchestrator can
    // attest original-source hashes; this report contains filter counts only.
    Ok(report)
}

fn emit(input: &Path, rows: &[LegacyRecord]) -> Result<()> {
    for name in documents::FILES {
        let selected: Vec<_> = rows.iter().filter(|r| r.source_table == *name).collect();
        if selected.is_empty() {
            continue;
        }
        let value = match *name {
            "watermark_presets.json" | "watermarks.json" | "history.json" => {
                Value::Array(selected.iter().map(|r| r.payload.clone()).collect())
            }
            "import_folders.json" => Value::Object(
                selected
                    .iter()
                    .map(|r| (r.source_key.clone(), r.payload.clone()))
                    .collect(),
            ),
            "session.json" => {
                let mut data = selected[0].payload.clone();
                data["items"] = Value::Array(
                    rows.iter()
                        .filter(|r| r.source_table == "session_items")
                        .map(|r| r.payload.clone())
                        .collect(),
                );
                let version = selected[0]
                    .source_version
                    .rsplit('-')
                    .next()
                    .unwrap_or("2")
                    .parse::<u64>()
                    .unwrap_or(2);
                data["session"]["schema_version"] = json!(version);
                data
            }
            _ => selected[0].payload.clone(),
        };
        fs::write(
            input.join(name),
            serde_json::to_vec(&value).map_err(|_| Error::InvalidSelection)?,
        )?;
    }
    let sql_rows: Vec<_> = rows
        .iter()
        .filter(|r| r.source_path.ends_with(crate::QT_DB))
        .collect();
    if sql_rows.is_empty() {
        return Ok(());
    }
    let mut db = Connection::open(input.join(crate::QT_DB))?;
    let tx = db.transaction()?;
    let mut grouped: BTreeMap<&str, Vec<&LegacyRecord>> = BTreeMap::new();
    for row in sql_rows {
        grouped.entry(&row.source_table).or_default().push(row);
    }
    let preferences = grouped.remove("qc_preferences").unwrap_or_default();
    let archives = grouped.remove("qc_batch_archive").unwrap_or_default();
    if !preferences.is_empty() || !archives.is_empty() {
        tx.execute_batch("CREATE TABLE qc_preferences(account TEXT,name TEXT,value TEXT NOT NULL,PRIMARY KEY(account,name));")?;
        for r in preferences {
            tx.execute(
                "INSERT INTO qc_preferences VALUES(?,?,?)",
                rusqlite::params![
                    r.payload["account"].as_str(),
                    r.payload["name"].as_str(),
                    r.payload["value"].as_str()
                ],
            )?;
        }
        for r in archives {
            tx.execute(
                "INSERT INTO qc_preferences VALUES(?,?,?)",
                rusqlite::params![
                    format!(
                        "workbench_archive:{}",
                        r.payload["account"].as_str().unwrap_or_default()
                    ),
                    r.payload["batch"].as_str(),
                    r.payload["value"].to_string()
                ],
            )?;
        }
    }
    for (name, records) in grouped {
        let table = *BatchTable::ALL
            .iter()
            .find(|t| t.name() == name)
            .ok_or(Error::InvalidSelection)?;
        let columns = table.columns();
        let mut definitions: Vec<_> = columns
            .iter()
            .map(|c| {
                format!(
                    "{} {}",
                    c.name,
                    match c.kind {
                        ColumnKind::Integer => "INTEGER",
                        ColumnKind::Real => "REAL",
                        _ => "TEXT",
                    }
                )
            })
            .collect();
        let keys = if records[0].source_version.ends_with("/product-key") {
            vec!["batch", "product"]
        } else {
            columns
                .iter()
                .filter(|c| c.primary_key)
                .map(|c| c.name)
                .collect()
        };
        definitions.push(format!("PRIMARY KEY({})", keys.join(",")));
        tx.execute_batch(&format!("CREATE TABLE {name}({});", definitions.join(",")))?;
        for r in records {
            let values: Vec<Sql> = columns
                .iter()
                .map(|c| {
                    let v = &r.payload[c.name];
                    if v.is_null() {
                        Sql::Null
                    } else {
                        match c.kind {
                            ColumnKind::Integer => Sql::Integer(v.as_i64().unwrap_or_default()),
                            ColumnKind::Real => Sql::Real(v.as_f64().unwrap_or_default()),
                            ColumnKind::Object | ColumnKind::Array => Sql::Text(v.to_string()),
                            _ => Sql::Text(v.as_str().unwrap_or_default().into()),
                        }
                    }
                })
                .collect();
            tx.execute(
                &format!(
                    "INSERT INTO {name} VALUES({})",
                    vec!["?"; columns.len()].join(",")
                ),
                params_from_iter(values),
            )?;
        }
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ImportOptions, import};
    use aixkom_store::Store;
    #[test]
    fn full_python_fixture_wal_archive_session_and_styles_match_byte_for_byte() {
        let python = std::env::var_os("RUST_ANYTHING_PYTHON").expect("fixture Python required");
        let dir = tempfile::tempdir().unwrap();
        let script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migration/r08/make_fixture.py");
        assert!(
            std::process::Command::new(python)
                .arg(script)
                .arg(dir.path())
                .env("LOCALAPPDATA", dir.path().join("local"))
                .env("APPDATA", dir.path().join("roaming"))
                .env("PYTHONPYCACHEPREFIX", dir.path().join("cache"))
                .env("PYTHONUTF8", "1")
                .status()
                .unwrap()
                .success()
        );
        let raw = dir.path().join("legacy-copy");
        let input = dir.path().join("input");
        fs::create_dir(&input).unwrap();
        for name in documents::FILES.iter().copied().chain([
            crate::QT_DB,
            "qianchuan.sqlite3-wal",
            "qianchuan.sqlite3-shm",
            "qianchuan.sqlite3-journal",
        ]) {
            if raw.join(name).exists() {
                fs::copy(raw.join(name), input.join(name)).unwrap();
            }
        }
        let a = Store::open(&dir.path().join("a")).unwrap();
        let first = import(
            &a,
            ImportOptions {
                source_copy: &input,
                migration_batch: "same",
                templates: &[],
            },
        )
        .unwrap();
        fs::remove_dir_all(&input).unwrap();
        sanitize(&raw, &input).unwrap();
        let b = Store::open(&dir.path().join("b")).unwrap();
        let second = import(
            &b,
            ImportOptions {
                source_copy: &input,
                migration_batch: "same",
                templates: &[],
            },
        )
        .unwrap();
        assert_eq!(first.imported, second.imported);
        for (file, table) in documents::FILES
            .iter()
            .map(|n| (*n, *n))
            .chain([("session.json", "session_items")])
            .chain(BatchTable::ALL.iter().map(|t| (crate::QT_DB, t.name())))
            .chain([(crate::QT_DB, "qc_preferences")])
        {
            let source = input.join(file).to_string_lossy().into_owned();
            let left = a
                .read_snapshot(|r| r.legacy_records(&source, table))
                .unwrap();
            let right = b
                .read_snapshot(|r| r.legacy_records(&source, table))
                .unwrap();
            assert_eq!(
                serde_json::to_vec(&left).unwrap(),
                serde_json::to_vec(&right).unwrap(),
                "{table}"
            );
        }
    }
    #[test]
    fn sanitized_native_input_matches_raw_import_and_contains_no_credential() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("raw");
        let input = dir.path().join("input");
        fs::create_dir(&raw).unwrap();
        fs::write(
            raw.join("preferences.json"),
            br#"{"theme":"dark","token":"synthetic-secret"}"#,
        )
        .unwrap();
        let db = Connection::open(raw.join(crate::QT_DB)).unwrap();
        db.execute_batch("CREATE TABLE qc_preferences(account TEXT,name TEXT,value TEXT NOT NULL,PRIMARY KEY(account,name)); INSERT INTO qc_preferences VALUES('','palette',' raw text '),('','oauth_app_id','synthetic-secret');").unwrap();
        drop(db);
        // Reuse exactly the same source path for both runs so provenance bytes
        // are comparable, rather than stripping source identities from records.
        fs::create_dir(&input).unwrap();
        for name in ["preferences.json", crate::QT_DB] {
            fs::copy(raw.join(name), input.join(name)).unwrap();
        }
        let a = Store::open(&dir.path().join("a")).unwrap();
        import(
            &a,
            ImportOptions {
                source_copy: &input,
                migration_batch: "same",
                templates: &[],
            },
        )
        .unwrap();
        fs::remove_dir_all(&input).unwrap();
        sanitize(&raw, &input).unwrap();
        let b = Store::open(&dir.path().join("b")).unwrap();
        import(
            &b,
            ImportOptions {
                source_copy: &input,
                migration_batch: "same",
                templates: &[],
            },
        )
        .unwrap();
        for (file, table) in [
            ("preferences.json", "preferences.json"),
            (crate::QT_DB, "qc_preferences"),
        ] {
            let source = input.join(file).to_string_lossy().into_owned();
            let left = a
                .read_snapshot(|r| r.legacy_records(&source, table))
                .unwrap();
            let right = b
                .read_snapshot(|r| r.legacy_records(&source, table))
                .unwrap();
            assert_eq!(
                serde_json::to_vec(&left).unwrap(),
                serde_json::to_vec(&right).unwrap()
            );
            assert!(
                !fs::read(input.join(file))
                    .unwrap()
                    .windows(16)
                    .any(|w| w == b"synthetic-secret")
            );
        }
        let db = Connection::open(input.join(crate::QT_DB)).unwrap();
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM qc_preferences WHERE name='oauth_app_id'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }
}
