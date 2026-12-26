use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

fn file(root: &Path, profile: usize, handle: &str) -> PathBuf {
    root.join(format!("portrait-{profile}-{handle}.jpg"))
}
fn valid(bytes: &[u8]) -> bool {
    (128..=36864).contains(&bytes.len())
        && bytes.starts_with(&[255, 216, 255])
        && bytes.ends_with(&[255, 217])
}
pub(super) fn update(root: &Path, profile: usize, expected: Option<&str>, result: &Value) -> R<()> {
    let handle = text(result, "handle");
    if result["ok"] != true || !valid_handle(&handle) || expected.is_some_and(|h| h != handle) {
        return Ok(());
    }
    let Some(photo) = result["portrait"].as_str().filter(|s| s.len() <= 49152) else {
        return Ok(());
    };
    let bytes = STANDARD.decode(photo)?;
    if valid(&bytes) {
        use std::io::Write;
        let mut tmp = tempfile::NamedTempFile::new_in(root)?;
        tmp.write_all(&bytes)?;
        tmp.persist(file(root, profile, &handle))?;
    }
    Ok(())
}
pub(super) fn read(root: &Path, cfg: &Account) -> String {
    let path = file(root, cfg.profile, &cfg.handle);
    if valid_handle(&cfg.handle)
        && path.metadata().is_ok_and(|m| m.len() <= 36864)
        && let Ok(bytes) = fs::read(path)
        && valid(&bytes)
    {
        return STANDARD.encode(bytes);
    }
    String::new()
}
impl App {
    pub(super) fn refresh_portraits(&mut self) {
        self.portraits = self.d.accounts.iter().map(|a| read(&home(), a)).collect();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn portrait_survives_reload_and_failed_or_wrong_identity() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut cfg = Db::default().accounts.remove(0);
        cfg.handle = "1234567".into();
        cfg.profile = 4;
        assert!(read(root, &cfg).is_empty());
        let mut bytes=vec![0u8;160];bytes[..3].copy_from_slice(&[255,216,255]);bytes[158..].copy_from_slice(&[255,217]);
        let photo = STANDARD.encode(bytes);
        let mut v = json!({"ok":true,"handle":cfg.handle,"portrait":photo});
        update(root, 4, Some("other"), &v).unwrap();
        assert!(read(root, &cfg).is_empty());
        update(root, 4, Some(&cfg.handle), &v).unwrap();
        v["portrait"] = json!("");
        update(root, 4, Some(&cfg.handle), &v).unwrap();
        assert_eq!(read(root, &cfg), photo);
        cfg.handle = "other".into();
        assert!(read(root, &cfg).is_empty());
    }
}
