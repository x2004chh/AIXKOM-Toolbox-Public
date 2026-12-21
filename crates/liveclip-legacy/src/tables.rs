use std::collections::BTreeSet;
use std::path::Path;

use liveclip_service::{ErrorCode, LegacyCompatibility, LegacyRecord, TaskError, TaskResult};
use rusqlite::{Connection, Transaction, limits::Limit, types::ValueRef};
use serde_json::{Value, json};

use crate::{
    error, issue, record,
    sanitize::{Sanitizer, identifier},
};
mod dto;

struct Table {
    name: &'static str,
    required: &'static [&'static str],
    optional: &'static [&'static str],
}

const STUDIO: &[Table] = &[
    Table {
        name: "rule_packs",
        required: &["id", "version", "payload"],
        optional: &[],
    },
    Table {
        name: "rule_history",
        required: &["id", "pack_id", "version", "payload", "created_at"],
        optional: &[],
    },
    Table {
        name: "rule_deleted",
        required: &["id", "payload", "deleted_at"],
        optional: &[],
    },
    Table {
        name: "drafts",
        required: &["key", "payload"],
        optional: &[],
    },
    Table {
        name: "jobs",
        required: &["id", "payload"],
        optional: &[],
    },
    Table {
        name: "workbench_media",
        required: &["id", "payload"],
        optional: &[],
    },
    Table {
        name: "rule_learning",
        required: &["id", "payload"],
        optional: &[],
    },
    Table {
        name: "studio_audits",
        required: &["id", "payload"],
        optional: &[],
    },
];
const RECORDER: &[Table] = &[
    Table {
        name: "record",
        required: &["id", "url", "platform"],
        optional: &[
            "anchor",
            "interval",
            "resolution",
            "segment",
            "options_version",
            "video_name",
            "naming_enabled",
            "naming_anchor",
            "naming_session_id",
            "quality",
            "format",
            "recording_mode",
            "removed",
            "start_time",
            "recording_started_at",
            "monitor_page",
            "to_text",
            "workflow_steps",
            "record_danmaku",
            "danmaku_offset_seconds",
        ],
    },
    Table {
        name: "record_completion",
        required: &["id", "record_id", "files", "status"],
        optional: &["steps", "created_at"],
    },
    Table {
        name: "record_naming_session",
        required: &["id", "record_id"],
        optional: &[
            "room_id",
            "anchor",
            "started_at",
            "detected_at",
            "due_at",
            "time_source",
            "status",
            "products",
            "captured_at",
            "late_capture",
            "base_name",
            "output_dir",
            "published",
            "ended",
            "revision",
            "workflow_steps",
        ],
    },
    Table {
        name: "record_naming_asset",
        required: &["id", "session_id", "path", "status"],
        optional: &["source", "ordinal", "batch_id"],
    },
    Table {
        name: "record_naming_batch",
        required: &["id", "session_id", "record_id", "assets", "status"],
        optional: &["steps"],
    },
];
const ARTICLE: &[Table] = &[Table {
    name: "verified_article",
    required: &[
        "platform",
        "product_id",
        "article_no",
        "evidence",
        "verified_at",
    ],
    optional: &[],
}];

pub(crate) fn kinds() -> impl Iterator<Item = &'static str> {
    [STUDIO, RECORDER, ARTICLE]
        .into_iter()
        .flatten()
        .map(|table| table.name)
}

fn sqlite_error(_: rusqlite::Error) -> TaskError {
    error(
        ErrorCode::VerificationFailed,
        "旧数据库副本的 SQLite 校验或读取失败",
        false,
    )
}

pub(super) fn read(
    path: &Path,
    index: usize,
    root: &Path,
    records: &mut Vec<LegacyRecord>,
) -> TaskResult<()> {
    // This path belongs to the private copied snapshot. It is writable so SQLite
    // can reconstruct SHM and apply its normal WAL reader rules.
    let mut connection =
        Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(sqlite_error)?;
    connection
        .set_limit(Limit::SQLITE_LIMIT_LENGTH, 64 * 1024 * 1024)
        .map_err(sqlite_error)?;
    connection
        .execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")
        .map_err(sqlite_error)?;
    let tx = connection.transaction().map_err(sqlite_error)?;
    let mut integrity = tx
        .prepare("PRAGMA main.integrity_check(1)")
        .map_err(sqlite_error)?;
    if integrity
        .query_row([], |r| r.get::<_, String>(0))
        .map_err(sqlite_error)?
        != "ok"
    {
        return Err(error(
            ErrorCode::VerificationFailed,
            "旧数据库副本未通过 integrity_check",
            false,
        ));
    }
    drop(integrity);
    let mut catalog = tx
        .prepare("SELECT name, type FROM pragma_table_list WHERE schema='main'")
        .map_err(sqlite_error)?;
    let catalog = catalog
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(sqlite_error)?
        .collect::<rusqlite::Result<std::collections::BTreeMap<_, _>>>()
        .map_err(sqlite_error)?;
    let tables = [STUDIO, RECORDER, ARTICLE][index];
    for spec in tables {
        if catalog.get(spec.name).is_some_and(|kind| kind == "table") {
            read_table(&tx, spec, root, records)?;
        } else {
            records.push(issue(
                spec.name,
                "schema",
                LegacyCompatibility::Unsupported,
                "白名单表缺失或类型不受支持",
            ));
        }
    }
    Ok(())
}

fn cell(cell: ValueRef<'_>) -> Value {
    match cell {
        ValueRef::Integer(value) => Value::from(value),
        ValueRef::Real(value) => Value::from(value),
        ValueRef::Text(bytes) => std::str::from_utf8(bytes)
            .ok()
            .map(Value::from)
            .unwrap_or_default(),
        _ => Value::Null,
    }
}

fn projection(tx: &Transaction<'_>, spec: &Table) -> TaskResult<Vec<&'static str>> {
    let mut info = tx
        .prepare("SELECT name FROM pragma_table_xinfo(?1, 'main') WHERE hidden=0")
        .map_err(sqlite_error)?;
    let available = info
        .query_map([spec.name], |r| r.get::<_, String>(0))
        .map_err(sqlite_error)?
        .collect::<rusqlite::Result<BTreeSet<_>>>()
        .map_err(sqlite_error)?;
    if spec.required.iter().any(|name| !available.contains(*name)) {
        return Ok(Vec::new());
    }
    Ok(spec
        .required
        .iter()
        .chain(spec.optional)
        .copied()
        .filter(|name| available.contains(*name))
        .collect())
}

fn read_table(
    tx: &Transaction<'_>,
    spec: &Table,
    root: &Path,
    records: &mut Vec<LegacyRecord>,
) -> TaskResult<()> {
    let fields = projection(tx, spec)?;
    if fields.is_empty() {
        records.push(issue(
            spec.name,
            "schema",
            LegacyCompatibility::Unsupported,
            "白名单表缺少必需普通列",
        ));
        return Ok(());
    }
    let sql = format!("SELECT {} FROM main.\"{}\"", fields.iter()
        .map(|name| format!("CASE WHEN typeof(\"{name}\") <> 'text' OR length(CAST(\"{name}\" AS BLOB)) <= 16777216 THEN \"{name}\" END"))
        .collect::<Vec<_>>().join(","), spec.name);
    let mut stmt = tx.prepare(&sql).map_err(sqlite_error)?;
    let mut rows = stmt.query([]).map_err(sqlite_error)?;
    let mut count = 0;
    while let Some(row) = rows.next().map_err(sqlite_error)? {
        count += 1;
        if count > 100_000 {
            return Err(error(
                ErrorCode::CapabilityUnavailable,
                "旧资料表超出单次预览上限",
                false,
            ));
        }
        let mut values = serde_json::Map::new();
        for (index, name) in fields.iter().enumerate() {
            values.insert(
                (*name).to_owned(),
                cell(row.get_ref(index).map_err(sqlite_error)?),
            );
        }
        let values = Value::Object(values);
        let key = source_key(spec.name, &values);
        // Unknown draft keys may contain account/session identifiers.
        let label = if spec.name == "drafts" {
            "draft"
        } else {
            key.as_deref().unwrap_or("row")
        };
        let mut sanitizer = Sanitizer::new(root);
        let converted = key
            .as_deref()
            .and_then(|key| dto::convert(spec.name, key, &values, &mut sanitizer));
        if let (Some(key), Some((version, payload))) = (key.as_deref(), converted) {
            records.push(record(spec.name, key, &version, payload, sanitizer.missing));
        } else {
            records.push(issue(
                spec.name,
                label,
                LegacyCompatibility::Unsupported,
                "未识别或不受支持的业务数据",
            ));
        }
        if sanitizer.unexplained_evidence > 0 {
            records.push(issue(
                spec.name,
                label,
                LegacyCompatibility::Unsupported,
                "未识别的旧证据已隔离",
            ));
        }
    }
    Ok(())
}

fn source_key(table: &str, values: &Value) -> Option<String> {
    let key = match table {
        "drafts" => return identifier(values["key"].as_str()?).map(str::to_owned),
        "verified_article" => {
            let platform = identifier(values["platform"].as_str()?)?;
            let product = identifier(values["product_id"].as_str()?)?;
            if platform != "douyin" || !product.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            return Some(json!([platform, product]).to_string());
        }
        _ => &values["id"],
    };
    if let Some(id) = key.as_u64() {
        return Some(id.to_string());
    }
    identifier(key.as_str()?).map(str::to_owned)
}
