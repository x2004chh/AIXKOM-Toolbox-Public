mod media;
mod source;
use aixkom_store::{BatchTable, DocumentKind, Error, LegacyRecord, Result, Store, checked_root};
pub use media::document_item;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
pub use source::{default_source, mutex_name, running};
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{Read, Seek},
    path::{Path, PathBuf},
};

const KEY: &str = "upgrade_import:v1";
pub const FILES: &[&str] = &[
    "preferences.json",
    "watermark_presets.json",
    "watermarks.json",
    "import_folders.json",
    "session.json",
    "history.json",
    "last_job.json",
    "platform_rules.json",
    "qianchuan.sqlite3",
    "qianchuan.sqlite3-wal",
    "qianchuan.sqlite3-shm",
    "qianchuan.sqlite3-journal",
];
const TABLES: &[&str] = &[
    "qc_preferences",
    "qc_excluded_products",
    "qc_product_styles",
];
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct State {
    pub phase: String,
    pub source: Option<PathBuf>,
    pub input: Option<PathBuf>,
    #[serde(default)]
    pub inputs: Vec<PathBuf>,
    #[serde(default)]
    pub applied: BTreeSet<String>,
    #[serde(default)]
    pub declined: bool,
}
impl Default for State {
    fn default() -> Self {
        Self {
            phase: "undetected".into(),
            source: None,
            input: None,
            inputs: vec![],
            applied: BTreeSet::new(),
            declined: false,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub key: String,
    pub table: String,
    pub payload: Value,
    pub current: Option<Value>,
    pub conflict: bool,
    pub applicable: bool,
    pub selected: bool,
    pub applied: bool,
    pub record: LegacyRecord,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<String>,
}
pub struct Upgrade {
    store: Store,
    base: PathBuf,
}
impl Upgrade {
    pub fn new(root: &Path) -> Result<Self> {
        let root = checked_root(root)?;
        Ok(Self {
            store: Store::open(&root.join("qianchuan"))?,
            base: root.join("upgrade-import"),
        })
    }
    pub fn state(&self) -> Result<State> {
        self.store.read_snapshot(|r| {
            Ok(r.document(DocumentKind::Setting, KEY)?
                .map(serde_json::from_value)
                .transpose()?
                .unwrap_or_default())
        })
    }
    fn save(&self, state: &State) -> Result<State> {
        self.store.update_documents(&[(
            DocumentKind::Setting,
            KEY,
            Some(&serde_json::to_value(state)?),
        )])?;
        Ok(state.clone())
    }
    pub fn cleanup(&self) -> Result<()> {
        clean(&self.base.join("staging"))
    }
    pub fn detect(&self, source: Option<&Path>) -> Result<State> {
        let mut state = self.state()?;
        if state.declined || state.phase == "completed" {
            return Ok(state);
        }
        if let Some(source) = source {
            let source = Self::read_source(source, self.base.parent().unwrap())?;
            if source.starts_with(&self.base)
                || self.base.starts_with(&source)
                || source.starts_with(self.store.root())
                || self.store.root().starts_with(&source)
            {
                return Err(Error::Invalid("overlapping upgrade roots"));
            }
            if source.is_dir() {
                state.source = Some(source.clone());
                if !matches!(state.phase.as_str(), "pending" | "deferred") {
                    state.phase = "detected".into();
                }
            }
        }
        self.save(&state)
    }
    pub fn decision(&self, phase: &str) -> Result<State> {
        let mut s = self.state()?;
        match phase {
            "declined" => {
                s.declined = true;
                s.phase = phase.into();
            }
            "deferred" => s.phase = phase.into(),
            "reopen" => {
                s.declined = false;
                s.phase = if s.input.is_some() {
                    "pending"
                } else {
                    "detected"
                }
                .into();
            }
            _ => return Err(Error::Invalid("invalid upgrade decision")),
        }
        let saved = self.save(&s)?;
        if phase == "declined" {
            self.cleanup_media()?;
        }
        Ok(saved)
    }
    pub fn prepare(&self) -> Result<State> {
        self.prepare_with(
            |_| Ok(()),
            |store, input| {
                aixkom_legacy_import::import(
                    store,
                    aixkom_legacy_import::ImportOptions {
                        source_copy: input,
                        migration_batch: "upgrade",
                        templates: &[],
                    },
                )
                .map_err(|_| Error::Invalid("legacy import failed"))?;
                Ok(())
            },
        )
    }
    fn prepare_with(
        &self,
        after_copy: impl FnOnce(&Path) -> Result<()>,
        importer: impl FnOnce(&Store, &Path) -> Result<()>,
    ) -> Result<State> {
        self.cleanup()?;
        let mut state = self.state()?;
        let source = Self::read_source(
            &state
                .source
                .clone()
                .ok_or(Error::Invalid("legacy source not selected"))?,
            self.base.parent().unwrap(),
        )?;
        if running(&source, &mutex_name(&source)?)? {
            state.phase = "waiting_close".into();
            return self.save(&state);
        }
        let staging = self.base.join("staging");
        let digest = hex(&Sha256::digest(source.to_string_lossy().as_bytes()));
        let input = self.base.join("sources").join(digest).join("input");
        state.input = Some(input.clone());
        if !state.inputs.contains(&input) {
            state.inputs.push(input.clone());
        }
        state.phase = "copying".into();
        self.save(&state)?;
        let result = (|| {
            fs::create_dir_all(&staging)?;
            let mut handles = Vec::new();
            let mut missing = Vec::new();
            for name in FILES {
                let path = source.join(name);
                if !aixkom_store::check_plain_file(&path)? {
                    missing.push(path);
                    continue;
                }
                let mut options = OpenOptions::new();
                options.read(true);
                #[cfg(windows)]
                {
                    use std::os::windows::fs::OpenOptionsExt;
                    options.share_mode(1);
                }
                let mut file = options.open(&path)?;
                aixkom_store::check_single_link(&file)?;
                let before = hash(&mut file)?;
                file.rewind()?;
                let mut dest = File::create(staging.join(name))?;
                std::io::copy(&mut file, &mut dest)?;
                dest.sync_all()?;
                drop(dest);
                let copied = hash(&mut File::open(staging.join(name))?)?;
                file.rewind()?;
                if before != copied || before != hash(&mut file)? {
                    return Err(Error::Invalid("source hash changed"));
                }
                handles.push((file, path, before));
            }
            after_copy(&staging)?;
            for (_, path, before) in &handles {
                if hash(&mut File::open(
                    staging.join(
                        path.file_name()
                            .ok_or(Error::Invalid("invalid source file"))?,
                    ),
                )?)? != *before
                {
                    return Err(Error::Invalid("copy hash changed"));
                }
            }
            if running(&source, &mutex_name(&source)?)? {
                return Err(Error::Invalid("legacy restarted"));
            }
            clean(&input)?;
            fs::create_dir_all(input.parent().ok_or(Error::Invalid("input parent"))?)?;
            aixkom_legacy_import::sanitize(&staging, &input)
                .map_err(|_| Error::Invalid("legacy sanitization failed"))?;
            self.capture_media(&source, &input, &mut handles)?;
            self.cleanup()?;
            for (file, path, before) in &mut handles {
                file.rewind()?;
                if hash(file)? != *before || hash(&mut File::open(path)?)? != *before {
                    return Err(Error::Invalid("source hash changed"));
                }
            }
            if missing.iter().any(|p| p.exists()) {
                return Err(Error::Invalid("source files changed"));
            }
            state.phase = "importing".into();
            self.save(&state)?;
            importer(&self.store, &input)?;
            clean(&input)?;
            state.phase = "pending".into();
            self.save(&state)
        })();
        let cleanup = self.cleanup();
        if result.is_err() {
            clean(&input)?;
            state.phase = "failed".into();
            self.save(&state)?;
        }
        cleanup?;
        result
    }
    pub fn list(&self, category: &str) -> Result<Vec<Item>> {
        if category != "qianchuan" {
            return Err(Error::Invalid("category not connected"));
        }
        let state = self.state()?;
        self.store.read_snapshot(|r| items(r, &state))
    }
    pub fn apply(&self, category: &str, selected: &[String], displayed: &[Item]) -> Result<State> {
        if category != "qianchuan" {
            return Err(Error::Invalid("category not connected"));
        }
        self.store.batch_transaction(|tx| {
            let mut state: State = tx
                .read()
                .document(DocumentKind::Setting, KEY)?
                .map(serde_json::from_value)
                .transpose()?
                .unwrap_or_default();
            let current = items(&tx.read(), &state)?;
            let mut keys = BTreeSet::new();
            for id in selected {
                let item = current
                    .iter()
                    .find(|i| &i.id == id)
                    .ok_or(Error::Invalid("unknown upgrade item"))?;
                if item.applied {
                    continue;
                }
                if !item.applicable || !keys.insert((&item.table, &item.key)) {
                    return Err(Error::Invalid("select one applicable source per key"));
                }
                let shown = displayed
                    .iter()
                    .find(|i| &i.id == id)
                    .ok_or(Error::Invalid("refresh upgrade list"))?;
                if shown.current != item.current {
                    return Err(Error::Invalid("upgrade conflict changed; refresh list"));
                }
                let p = &item.payload;
                match item.table.as_str() {
                    "qc_preferences" => {
                        tx.replace_preference(
                            p["account"].as_str(),
                            p["name"].as_str(),
                            p["value"]
                                .as_str()
                                .ok_or(Error::Invalid("invalid preference"))?,
                        )?;
                    }
                    "qc_excluded_products" => {
                        tx.delete_excluded(p["id"].as_str())?;
                        tx.insert_excluded(
                            p["id"].as_str(),
                            text(p, "name")?,
                            text(p, "product_code")?,
                        )?;
                    }
                    "qc_product_styles" => {
                        tx.observe_style(
                            p["product"].as_str(),
                            text(p, "code")?,
                            text(p, "issue")?,
                            p["checked_at"]
                                .as_i64()
                                .ok_or(Error::Invalid("invalid clock"))?,
                        )?;
                        tx.correct_style(p["product"].as_str(), text(p, "correction")?)?;
                    }
                    _ => return Err(Error::Invalid("invalid upgrade table")),
                }
                state.applied.insert(id.clone());
            }
            state.phase = "completed".into();
            tx.update_documents(&[(
                DocumentKind::Setting,
                KEY,
                Some(&serde_json::to_value(&state)?),
            )])?;
            Ok(state)
        })
    }
}
impl Drop for Upgrade {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}
fn text<'a>(p: &'a Value, key: &str) -> Result<&'a str> {
    p[key]
        .as_str()
        .ok_or(Error::Invalid("invalid upgrade text"))
}
fn items(r: &aixkom_store::ReadSnapshot<'_>, state: &State) -> Result<Vec<Item>> {
    let mut inputs = state.inputs.clone();
    if let Some(input) = &state.input
        && !inputs.contains(input)
    {
        inputs.push(input.clone());
    }
    let mut out = vec![];
    for input in inputs {
        let source = input
            .join("qianchuan.sqlite3")
            .to_string_lossy()
            .into_owned();
        for table in TABLES {
            for record in r.legacy_records(&source, table)? {
                let p = &record.payload;
                let key = record.source_key.clone();
                let applicable = match *table {
                    "qc_preferences" => {
                        p["account"].is_string()
                            && p["name"].as_str().is_some_and(|s| {
                                !s.is_empty()
                                    && s != "oauth_app_id"
                                    && !["token", "cookie", "credential", "password", "secret"]
                                        .iter()
                                        .any(|v| s.to_lowercase().contains(v))
                            })
                    }
                    "qc_excluded_products" => p["id"].as_str().is_some_and(|s| !s.is_empty()),
                    _ => p["product"].as_str().is_some_and(|s| !s.is_empty()),
                };
                let current = match *table {
                    "qc_preferences" => r
                        .preference(p["account"].as_str(), p["name"].as_str())?
                        .map(|v| json!({"account":p["account"],"name":p["name"],"value":v})),
                    "qc_excluded_products" => r
                        .batch_row(BatchTable::ExcludedProduct, &[p["id"].clone()])?
                        .map(Value::Object),
                    _ => r
                        .batch_row(BatchTable::ProductStyle, &[p["product"].clone()])?
                        .map(Value::Object),
                };
                let conflict = current.as_ref().is_some_and(|c| c != p);
                let id = hex(&Sha256::digest(serde_json::to_vec(&(
                    &record.source_path,
                    &record.source_table,
                    &record.source_key,
                    &record.source_version,
                ))?));
                let applied = state.applied.contains(&id);
                out.push(Item {
                    id,
                    key,
                    table: table.to_string(),
                    payload: p.clone(),
                    current,
                    conflict,
                    applicable,
                    selected: applicable && !conflict && !applied,
                    applied,
                    record,
                    reason: String::new(),
                    dependencies: vec![],
                });
            }
        }
    }
    for index in 0..out.len() {
        if out
            .iter()
            .filter(|other| other.table == out[index].table && other.key == out[index].key)
            .count()
            > 1
        {
            out[index].conflict = true;
            out[index].selected = false;
        }
    }
    Ok(out)
}
fn hash(file: &mut File) -> Result<Vec<u8>> {
    let mut h = Sha256::new();
    let mut buf = [0; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().to_vec())
}
fn clean(path: &Path) -> Result<()> {
    let path = checked_root(path)?;
    if path.exists() {
        fs::remove_dir_all(path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn cleanup_staging(root: &Path) -> Result<()> {
    clean(&checked_root(root)?.join("upgrade-import/staging"))
}
