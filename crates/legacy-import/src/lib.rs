//! Offline import of explicitly selected, quiescent legacy toolbox copies.
mod database;
mod documents;
mod filter;
mod sanitize;
mod snapshot;
pub use sanitize::sanitize;

use aixkom_store::{LegacyRecord, Store, checked_root, validate_relative};
use serde::Serialize;
use serde_json::Value;
use snapshot::Snapshot;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Io(io::ErrorKind),
    Destination(aixkom_store::Error),
    InvalidSelection,
    InvalidDatabase,
    SourceChanged,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(kind) => write!(f, "legacy filesystem operation failed ({kind:?})"),
            Self::Destination(error) => write!(f, "destination storage: {error}"),
            Self::InvalidSelection => f.write_str("select a separate, explicit legacy copy"),
            Self::InvalidDatabase => f.write_str("cannot read a consistent legacy SQLite snapshot"),
            Self::SourceChanged => f.write_str("legacy source changed during import"),
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e.kind())
    }
}
impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::InvalidDatabase
    }
}
impl From<aixkom_store::Error> for Error {
    fn from(e: aixkom_store::Error) -> Self {
        Self::Destination(e)
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Report {
    pub imported: BTreeMap<String, usize>,
    pub duplicates: BTreeMap<String, usize>,
    pub skipped: BTreeMap<&'static str, usize>,
    pub paths_needing_relocation: BTreeSet<String>,
    pub migration_batch: String,
    pub source_unchanged: bool,
}

impl Report {
    fn skip(&mut self, reason: &'static str) {
        *self.skipped.entry(reason).or_default() += 1;
    }

    fn note_path(&mut self, text: &str) {
        if old_windows_path(text) {
            // Legacy paths remain opaque references. Do not probe a drive, share,
            // media file or another profile on the importer's host.
            self.paths_needing_relocation.insert(text.to_owned());
        }
    }
}

fn old_windows_path(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
        && (bytes.len() == 3
            || text[3..]
                .split(['\\', '/'])
                .all(|part| !part.is_empty() && validate_relative(Path::new(part)).is_ok()))
}

pub struct ImportOptions<'a> {
    pub source_copy: &'a Path,
    pub migration_batch: &'a str,
    /// Only explicitly selected, direct-child JSON template names.
    pub templates: &'a [PathBuf],
}

const QT_DB: &str = "qianchuan.sqlite3";
const CHECKPOINT: usize = 128;

pub fn import(store: &Store, options: ImportOptions<'_>) -> Result<Report> {
    let source = checked_root(options.source_copy)?;
    if !source.is_dir()
        || source.starts_with(store.root())
        || store.root().starts_with(&source)
        || !filter::safe_id(options.migration_batch)
    {
        return Err(Error::InvalidSelection);
    }
    let mut report = Report {
        migration_batch: options.migration_batch.into(),
        ..Report::default()
    };
    let mut snapshot = Snapshot::new()?;
    let mut inputs = BTreeSet::new();
    for entry in fs::read_dir(&source)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if filter::private_name(&name)
            || matches!(
                name.to_lowercase().as_str(),
                "千川授权" | "抖店专用会话" | "ebwebview" | "webview2" | "webview"
            )
        {
            report.skip("credential_entries");
        } else if matches!(
            name.to_ascii_lowercase().as_str(),
            "studio.sqlite" | "rlive.db"
        ) {
            report.skip("liveclip_entries");
        }
    }
    let mut records = Vec::new();
    for name in documents::FILES {
        if let Some(raw) = snapshot.capture_json(&source, name)? {
            documents::read(&raw, name, false, &source, &mut records, &mut report)?;
        }
        inputs.insert(name.to_ascii_lowercase());
    }
    for path in options.templates {
        validate_relative(path)?;
        let name = path.to_str().ok_or(Error::InvalidSelection)?;
        if path.components().count() != 1 || !name.to_ascii_lowercase().ends_with(".json") {
            return Err(Error::InvalidSelection);
        }
        if filter::private_name(name) {
            report.skip("credential_entries");
            continue;
        }
        if !inputs.insert(name.to_ascii_lowercase()) {
            return Err(Error::InvalidSelection);
        }
        if let Some(raw) = snapshot.capture_json(&source, name)? {
            documents::read(&raw, name, true, &source, &mut records, &mut report)?;
        } else {
            report.skip("missing_template");
        }
    }
    let captured_qianchuan = snapshot.capture(&source, QT_DB, true)?;
    if captured_qianchuan {
        snapshot.capture(&source, "qianchuan.sqlite3-wal", true)?;
        snapshot.capture(&source, "qianchuan.sqlite3-shm", false)?;
        snapshot.capture(&source, "qianchuan.sqlite3-journal", true)?;
        database::read(&snapshot.path(QT_DB), &source, &mut records, &mut report)?;
    }
    snapshot.verify()?;
    for group in records.chunks(CHECKPOINT) {
        for (row, inserted) in group.iter().zip(store.record_legacy(group)?) {
            let counters = if inserted {
                &mut report.imported
            } else {
                &mut report.duplicates
            };
            *counters.entry(row.source_table.clone()).or_default() += 1;
        }
    }
    if captured_qianchuan {
        // Qianchuan imports (including raw preferences) verify the held source
        // handles again after destination checkpoints, not only before them.
        snapshot.verify()?;
    }
    report.source_unchanged = true;
    Ok(report)
}

struct Provenance<'a> {
    root: &'a Path,
    file: &'a str,
    table: &'a str,
    version: &'a str,
}

impl Provenance<'_> {
    fn record(&self, key: String, payload: Value, report: &Report) -> LegacyRecord {
        LegacyRecord {
            source_path: self.root.join(self.file).to_string_lossy().into_owned(),
            source_table: self.table.into(),
            source_key: key,
            source_version: self.version.into(),
            migration_batch: report.migration_batch.clone(),
            payload,
        }
    }
}

/// Persist a manually confirmed mapping. Historical rows retain original paths.
pub fn relocate(store: &Store, original: &str, replacement: &Path) -> Result<()> {
    if !old_windows_path(original) {
        return Err(Error::InvalidSelection);
    }
    store.set_relocation(original, replacement)?;
    Ok(())
}
