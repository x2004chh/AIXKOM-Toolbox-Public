//! Only raw ASR output is shared. Never share user edits, reviews or generated copy.
use super::*;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};

#[derive(Serialize, Deserialize)]
struct Transcript {
    digest: String,
    duration: u32,
    voice: String,
    backend: String,
}

pub(super) fn digest(path: &Path) -> R<String> {
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(format!("{:x}", hash.finalize()))
}
fn valid_backend(name: &str) -> bool {
    matches!(name, "Cuda" | "Cpu" | "静音")
}
fn read(root: &Path, key: &str, row: &mut Row) -> R<bool> {
    let path = root.join(format!("{key}.json"));
    if path.metadata()?.len() > 8 * 1024 * 1024 {
        return Ok(false);
    }
    let record: Transcript = serde_json::from_slice(&fs::read(path)?)?;
    if record.digest != key
        || record.duration != row.len
        || !valid_backend(&record.backend)
        || !row.voice.is_empty()
        || row.backend == "手动校对"
    {
        return Ok(false);
    }
    row.voice = record.voice;
    row.backend = record.backend;
    row.reused = true;
    Ok(true)
}
fn write(root: &Path, key: &str, row: &Row) -> R<()> {
    if !valid_backend(&row.backend) || row.stamp.is_empty() || row.partial.done != 0 {
        return Ok(());
    }
    fs::create_dir_all(root)?;
    let record = Transcript {
        digest: key.into(),
        duration: row.len,
        voice: row.voice.clone(),
        backend: row.backend.clone(),
    };
    let mut tmp = tempfile::NamedTempFile::new_in(root)?;
    tmp.write_all(&serde_json::to_vec(&record)?)?;
    tmp.persist(root.join(format!("{key}.json")))?;
    Ok(())
}
pub(super) fn restore(root: &Path, row: &mut Row) -> Option<String> {
    let key = digest(&row.path).ok()?;
    if !read(&root.join("transcripts-v1"), &key, row).unwrap_or(false) {
        row.reused = false;
    }
    Some(key)
}
pub(super) fn remember(root: &Path, key: &str, row: &Row) {
    let _ = write(&root.join("transcripts-v1"), key, row);
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reuse_after_restart_across_accounts_and_renames_only_for_identical_video() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let path = root.join("a.mp4");
        fs::write(&path, b"abc").unwrap();
        let mut source = Row {
            path: path.clone(),
            voice: "原始口播".into(),
            backend: "Cuda".into(),
            stamp: stamp(&path).unwrap(),
            len: 3,
            ..Default::default()
        };
        let key = digest(&path).unwrap();
        remember(root, &key, &source);
        source.voice = "校对稿".into();
        source.backend = "手动校对".into();
        remember(root, &key, &source);
        let other = root.join("b.mov");
        fs::copy(path, &other).unwrap();
        let mut r = Row {
            path: other.clone(),
            len: 3,
            a: 1,
            ..Default::default()
        };
        restore(root, &mut r).unwrap();
        assert!(r.reused && !r.processed && !r.voice_reviewed);
        assert_eq!(r.voice, "原始口播");
        fs::write(&other, b"xyz").unwrap();
        let mut changed = Row {
            path: other,
            len: 3,
            ..Default::default()
        };
        restore(root, &mut changed).unwrap();
        assert!(!changed.reused && changed.voice.is_empty());
    }
}
