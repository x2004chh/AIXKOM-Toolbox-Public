//! Local self-use packages share a Cargo version. Compare only complete,
// adjacent release packages, without contacting Git or a remote updater.
use chrono::{DateTime, FixedOffset, Utc};
use serde::Serialize;
use std::{fs, path::Path};

#[derive(Clone, Serialize)]
pub(super) struct Edition {
    current: String,
    commit: String,
    latest: Option<String>,
    newer: bool,
}

fn stamp(epoch: i64) -> Option<String> {
    let time = DateTime::<Utc>::from_timestamp(epoch, 0)?;
    Some(
        time.with_timezone(&FixedOffset::east_opt(8 * 3600)?)
            .format("v%Y%m%d.%H%M%S")
            .to_string(),
    )
}

fn package(dir: &Path) -> Option<(i64, String)> {
    if !dir.file_name()?.to_str()?.starts_with("自用版-") || !dir.join("SHA256.json").is_file() {
        return None;
    }
    let file = dir.join("build-info.json");
    if fs::metadata(&file).ok()?.len() > 1024 * 1024 {
        return None;
    }
    let info: serde_json::Value = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
    let sha = info.get("source_commit")?.as_str()?;
    if info["profile"] != "release"
        || info["test_doubles"] != false
        || sha.len() != 40
        || !sha.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let exe = fs::metadata(dir.join("aixkom-toolbox-rustdev.exe")).ok()?;
    if !exe.is_file() || exe.len() == 0 {
        return None;
    }
    let epoch = info
        .get("built_epoch")
        .and_then(|v| v.as_i64())
        .or_else(|| {
            Some(
                exe.modified()
                    .ok()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_secs() as i64,
            )
        })?;
    stamp(epoch)?;
    Some((epoch, sha[..7].into()))
}

fn inspect(dir: &Path) -> Option<Edition> {
    let (current, commit) = package(dir)?;
    let mut latest = current;
    let entries = fs::read_dir(dir.parent()?).ok();
    let mut compared = entries.is_some();
    if let Some(entries) = entries {
        for entry in entries {
            let Ok(entry) = entry else {
                compared = false;
                continue;
            };
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            if let Some((time, _)) = package(&entry.path()) {
                latest = latest.max(time)
            }
        }
    }
    Some(Edition {
        current: stamp(current)?,
        commit,
        latest: if compared { stamp(latest) } else { None },
        newer: latest > current,
    })
}

pub(super) fn running() -> Option<Edition> {
    inspect(std::env::current_exe().ok()?.parent()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compares_packages_by_build_time_without_trusting_names() {
        let tmp = tempfile::tempdir().unwrap();
        let make = |name: &str, t: i64, dev: bool| {
            let path = tmp.path().join(name);
            fs::create_dir(&path).unwrap();
            fs::write(path.join("build-info.json"),serde_json::json!({
                "built_epoch":t,"source_commit":"a".repeat(40),"profile":"release","test_doubles":dev
            }).to_string()).unwrap();
            fs::write(path.join("aixkom-toolbox-rustdev.exe"), b"fixture").unwrap();
            fs::write(path.join("SHA256.json"), "{}").unwrap();
            path
        };
        let a = make("自用版-旧", 1700000000, false);
        make("自用版-测试", 1900000000, true);
        make("其它", 1900000000, false);
        assert!(!inspect(&a).unwrap().newer);
        let b = make("自用版-新", 1700000001, false);
        let old = inspect(&a).unwrap();
        let new = inspect(&b).unwrap();
        assert!(old.newer && !new.newer);
        assert_eq!(old.latest.unwrap(), new.current);
        assert_eq!(old.commit, "aaaaaaa");
        assert_eq!(old.current, "v20231115.061320");
    }
}
