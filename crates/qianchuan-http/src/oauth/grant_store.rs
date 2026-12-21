use super::Grant;
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    fmt,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Debug, PartialEq, Eq)]
pub enum StoreError {
    Conflict,
    Unreadable {
        revision: i64,
    },
    Storage,
    /// L11e: the root is the production data directory or lies below it. Refused before
    /// any filesystem access; DPAPI was never reached, so the Storage text would mislead.
    ProductionRoot,
}
impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Conflict => "本机授权已在另一窗口更新。",
            Self::Unreadable { .. } => "当前 Windows 用户暂时无法读取已保存的授权。",
            Self::Storage => "Windows 无法使用当前用户的密钥读取或保存本机授权。",
            Self::ProductionRoot => "本机授权不能保存在正式版数据目录及其子目录中。",
        })
    }
}
impl std::error::Error for StoreError {}
impl From<rusqlite::Error> for StoreError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Storage
    }
}

#[derive(Clone)]
pub struct GrantStore {
    path: PathBuf,
}
impl fmt::Debug for GrantStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GrantStore([PRIVATE PATH])")
    }
}
impl GrantStore {
    #[cfg(feature = "test-doubles")]
    pub fn public_projection(&self) -> Result<serde_json::Value, StoreError> {
        let (revision, grant) = self.load()?;
        let mut result = serde_json::json!({"revision":revision,"present":grant.is_some()});
        if let Some(g) = grant {
            for key in [
                "mode",
                "app_id",
                "advertiser_id",
                "needs_selection",
                "expires",
                "renew_at",
                "refresh_expires",
            ] {
                if let Some(value) = g.0.get(key) {
                    result[key] = value.clone();
                }
            }
            result["has_secret"] =
                serde_json::json!(g.0["secret"].as_str().is_some_and(|s| !s.is_empty()));
            result["has_refresh"] =
                serde_json::json!(g.0["refresh_token"].as_str().is_some_and(|s| !s.is_empty()));
        }
        Ok(result)
    }
    pub fn new(root: &Path) -> Result<Self, StoreError> {
        // Lexical refusal happens before any filesystem probe, including exists().
        if inside_production_root(root) {
            return Err(StoreError::ProductionRoot);
        }
        Ok(Self {
            path: root.join("千川本机授权.db"),
        })
    }
    fn connect(&self) -> Result<Connection, StoreError> {
        let db = Connection::open(&self.path)?;
        db.busy_timeout(Duration::from_secs(20))?;
        Ok(db)
    }
    fn read(db: &Connection) -> Result<(i64, Option<Grant>), StoreError> {
        let row: Option<(i64, Option<Vec<u8>>)> = db
            .query_row(
                "SELECT revision, encrypted FROM grant_state WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((revision, blob)) = row else {
            return Ok((0, None));
        };
        let Some(blob) = blob else {
            return Ok((revision, None));
        };
        let grant = protect(&blob, true)
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .and_then(Grant::parse)
            .ok_or(StoreError::Unreadable { revision })?;
        Ok((revision, Some(grant)))
    }
    pub fn load(&self) -> Result<(i64, Option<Grant>), StoreError> {
        if !self.path.is_file() {
            return Ok((0, None));
        }
        let db = self.connect()?;
        let exists = db
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE name='grant_state'",
                [],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !exists {
            return Ok((0, None));
        }
        Self::read(&db)
    }
    pub fn update(
        &self,
        expected: i64,
        grant: Option<Grant>,
    ) -> Result<(i64, Option<Grant>), StoreError> {
        self.transaction(expected, false, |_| Ok(grant))
    }
    pub fn rotate<E>(
        &self,
        expected: i64,
        transform: impl FnOnce(Option<Grant>) -> Result<Option<Grant>, E>,
    ) -> Result<(i64, Option<Grant>), RotationError<E>> {
        self.transaction_generic(expected, true, transform)
    }
    fn transaction(
        &self,
        expected: i64,
        read: bool,
        transform: impl FnOnce(Option<Grant>) -> Result<Option<Grant>, StoreError>,
    ) -> Result<(i64, Option<Grant>), StoreError> {
        self.transaction_generic(expected, read, transform)
            .map_err(|e| match e {
                RotationError::Store(e) | RotationError::Transform(e) => e,
            })
    }
    fn transaction_generic<E>(
        &self,
        expected: i64,
        read: bool,
        transform: impl FnOnce(Option<Grant>) -> Result<Option<Grant>, E>,
    ) -> Result<(i64, Option<Grant>), RotationError<E>> {
        let run = || -> Result<_, RotationError<E>> {
            std::fs::create_dir_all(self.path.parent().ok_or(StoreError::Storage)?)
                .map_err(|_| StoreError::Storage)?;
            let mut db = self.connect()?;
            db.execute_batch("CREATE TABLE IF NOT EXISTS grant_state (id INTEGER PRIMARY KEY, revision INTEGER, encrypted BLOB)").map_err(StoreError::from)?;
            let tx = db
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(StoreError::from)?;
            let revision = tx
                .query_row("SELECT revision FROM grant_state WHERE id=1", [], |r| {
                    r.get::<_, i64>(0)
                })
                .optional()
                .map_err(StoreError::from)?
                .unwrap_or(0);
            if revision != expected {
                return Err(StoreError::Conflict.into());
            }
            let prior = if read { Self::read(&tx)?.1 } else { None };
            let grant = transform(prior).map_err(RotationError::Transform)?;
            let blob = grant
                .as_ref()
                .map(|g| {
                    serde_json::to_vec(&g.0)
                        .map_err(|_| StoreError::Storage)
                        .and_then(|b| protect(&b, false))
                })
                .transpose()?;
            let next = revision.checked_add(1).ok_or(StoreError::Storage)?;
            tx.execute(
                "INSERT OR REPLACE INTO grant_state VALUES(1,?,?)",
                params![next, blob],
            )
            .map_err(StoreError::from)?;
            tx.commit().map_err(StoreError::from)?;
            Ok((next, grant))
        };
        run()
    }
}
/// Consecutive components, lower-cased, that name the production data directory.
const PRODUCTION_COMPONENTS: [&str; 3] = ["appdata", "local", "aixkom电商工具箱"];

/// L11e: true for the production data directory itself and anything below it, decided
/// from the text alone (no filesystem access). Only whole components count, compared
/// case-insensitively, so siblings sharing the prefix (`AIXKOM电商工具箱-rust-dev`,
/// `AIXKOM电商工具箱2`) pass. `/` and `\` both separate; the `?`/`.` of `\\?\` and `\\.\`
/// prefixes and `.` are skipped and `..` drops one level. Win32 strips trailing dots and
/// spaces and treats `name:stream` (including `::$INDEX_ALLOCATION`) as `name`, so those
/// are removed before comparing. Nothing the former substring test refused passes now.
/// 8.3 short names (`AIXKOM~1`) cannot be decided lexically; `DataRootGuard` resolves
/// existing ancestors before this store is built.
fn inside_production_root(root: &Path) -> bool {
    let text = root.to_string_lossy().to_lowercase();
    let mut parts: Vec<&str> = Vec::new();
    for raw in text.split(['\\', '/']) {
        match raw {
            "" | "." | "?" => continue,
            ".." => {
                parts.pop();
                continue;
            }
            _ => {}
        }
        let name = raw.split(':').next().unwrap_or_default();
        let name = name.trim_end_matches(['.', ' ']);
        if !name.is_empty() {
            parts.push(name);
        }
    }
    parts
        .windows(PRODUCTION_COMPONENTS.len())
        .any(|window| window == PRODUCTION_COMPONENTS)
}

pub enum RotationError<E> {
    Store(StoreError),
    Transform(E),
}
impl<E> From<StoreError> for RotationError<E> {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}
impl<E> fmt::Debug for RotationError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RotationError([REDACTED])")
    }
}

#[cfg(windows)]
fn protect(data: &[u8], decrypt: bool) -> Result<Vec<u8>, StoreError> {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptProtectData, CryptUnprotectData},
    };
    let source = CRYPT_INTEGER_BLOB {
        cbData: data.len().try_into().map_err(|_| StoreError::Storage)?,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // UI forbidden, current-user scope; never LOCAL_MACHINE. Every input is caller-owned synthetic/development data.
    let success = unsafe {
        if decrypt {
            CryptUnprotectData(
                &source,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                1,
                &mut out,
            )
        } else {
            CryptProtectData(
                &source,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                1,
                &mut out,
            )
        }
    };
    if success == 0 {
        return Err(StoreError::Storage);
    }
    let bytes = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
    unsafe {
        LocalFree(out.pbData.cast());
    }
    Ok(bytes)
}
#[cfg(not(windows))]
fn protect(_: &[u8], _: bool) -> Result<Vec<u8>, StoreError> {
    Err(StoreError::Storage)
}

#[cfg(test)]
mod root_tests {
    use super::*;

    const BASE: &str = r"C:\Users\tester\AppData\Local";

    #[test]
    fn refuses_the_production_directory_and_children_in_every_spelling() {
        for raw in [
            format!(r"{BASE}\AIXKOM电商工具箱"),
            format!(r"{BASE}\AIXKOM电商工具箱\"),
            format!(r"{BASE}\AIXKOM电商工具箱\nested\deeper"),
            r"c:\users\tester\APPDATA\local\aixkom电商工具箱".to_owned(),
            r"C:\Users\tester\AppData\LOCAL\Aixkom电商工具箱\x".to_owned(),
            "C:/Users/tester/AppData/Local/AIXKOM电商工具箱".to_owned(),
            "C:/Users/tester/AppData\\Local/AIXKOM电商工具箱/child".to_owned(),
            format!(r"\\?\{BASE}\AIXKOM电商工具箱"),
            format!(r"\\?\{BASE}\AIXKOM电商工具箱\child"),
            format!(r"\\.\{BASE}\AIXKOM电商工具箱"),
            r"\\?\UNC\server\share\AppData\Local\AIXKOM电商工具箱".to_owned(),
            r"C:\Users\tester\AppData\.\Local\AIXKOM电商工具箱".to_owned(),
            format!(r"{BASE}\Other\..\AIXKOM电商工具箱\child"),
            format!(r"{BASE}\AIXKOM电商工具箱."),
            format!(r"{BASE}\AIXKOM电商工具箱 \child"),
            format!(r"{BASE}\AIXKOM电商工具箱::$INDEX_ALLOCATION"),
            format!(r"{BASE}\AIXKOM电商工具箱:stream\child"),
        ] {
            assert!(inside_production_root(Path::new(&raw)), "{raw}");
            assert_eq!(
                GrantStore::new(Path::new(&raw)).unwrap_err(),
                StoreError::ProductionRoot,
                "{raw}"
            );
        }
    }

    #[test]
    fn allows_prefix_siblings_and_ordinary_directories() {
        let temp = std::env::temp_dir();
        for raw in [
            format!(r"{BASE}\AIXKOM电商工具箱-rust-dev"),
            format!(r"{BASE}\aixkom电商工具箱-RUST-DEV\nested"),
            format!(r"\\?\{BASE}\AIXKOM电商工具箱-rust-dev"),
            "C:/Users/tester/AppData/Local/AIXKOM电商工具箱-rust-dev".to_owned(),
            format!(r"{BASE}\AIXKOM电商工具箱2"),
            format!(r"{BASE}\AIXKOM电商工具箱备份\x"),
            format!(r"{BASE}\Temp\l11e-grant"),
            format!(r"{BASE}\AIXKOM电商工具箱\..\AIXKOM电商工具箱-rust-dev"),
            r"C:\Users\tester\AppData\LocalLow\AIXKOM电商工具箱".to_owned(),
            r"C:\Users\tester\AppData\Roaming\AIXKOM电商工具箱".to_owned(),
            r"D:\AIXKOM电商工具箱".to_owned(),
            temp.join("l11e-grant-store").to_string_lossy().into_owned(),
        ] {
            assert!(!inside_production_root(Path::new(&raw)), "{raw}");
            assert!(GrantStore::new(Path::new(&raw)).is_ok(), "{raw}");
        }
    }

    #[test]
    fn production_refusal_has_its_own_message() {
        assert_ne!(
            StoreError::ProductionRoot.to_string(),
            StoreError::Storage.to_string()
        );
        assert!(
            StoreError::ProductionRoot
                .to_string()
                .contains("正式版数据目录")
        );
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn dpapi_revision_tombstone_conflict_and_transform_rollback() {
        let root = tempfile::tempdir().unwrap();
        let store = GrantStore::new(root.path()).unwrap();
        let empty = store.load().unwrap();
        assert_eq!(empty.0, 0);
        assert!(empty.1.is_none());
        let grant = Grant::parse(
            serde_json::json!({"mode":"oauth","token":"synthetic-test-only","secret":"test-only"}),
        )
        .unwrap();
        let (rev, _) = store.update(0, Some(grant)).unwrap();
        assert_eq!(rev, 1);
        assert!(store.load().unwrap().1.is_some());
        assert!(matches!(store.update(0, None), Err(StoreError::Conflict)));
        let rotated = store.rotate(1, |_| Err::<Option<Grant>, _>(()));
        assert!(matches!(rotated, Err(RotationError::Transform(()))));
        assert_eq!(store.load().unwrap().0, 1);
        assert_eq!(store.update(1, None).unwrap().0, 2);
        assert!(store.load().unwrap().1.is_none());
    }

    /// L11e: a root shaped like the development data directory (sibling of the production
    /// name) passes the lexical refusal and really writes the DPAPI-protected grant file.
    #[test]
    fn development_shaped_root_writes_and_reads_the_dpapi_grant_file() {
        let base = tempfile::tempdir().unwrap();
        let root = base
            .path()
            .join("AppData")
            .join("Local")
            .join("AIXKOM电商工具箱-rust-dev");
        let store = GrantStore::new(&root).unwrap();
        let marker = concat!("synthetic", "-l11e-", "only");
        let grant = Grant::parse(
            serde_json::json!({"mode":"manual","token":marker,"advertiser_id":"100001"}),
        )
        .unwrap();
        assert_eq!(store.update(0, Some(grant)).unwrap().0, 1);
        let file = root.join("千川本机授权.db");
        assert!(file.is_file());
        let bytes = std::fs::read(&file).unwrap();
        assert!(
            !bytes
                .windows(marker.len())
                .any(|window| window == marker.as_bytes()),
            "the token must only be stored DPAPI-protected"
        );
        let (revision, loaded) = store.load().unwrap();
        assert_eq!(revision, 1);
        assert_eq!(loaded.unwrap().0["token"], marker);
    }
}
