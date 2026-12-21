//! Pure source selection from injected paths and a caller-supplied marker snapshot.
use aixkom_store::{Error, Result};
use serde::{Deserialize, Deserializer};
use std::path::{Path, PathBuf};

pub(super) struct Marker<'a> {
    pub bytes: &'a [u8],
    pub marker_plain: bool,
    pub portable_plain: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    format: String,
    version: u64,
    data_directory: String,
    #[serde(default, deserialize_with = "source_path")]
    source_data_root: Option<String>,
}

fn source_path<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error> {
    let value = String::deserialize(deserializer)?;
    if !absolute_source(&value) {
        return Err(serde::de::Error::custom("invalid portable source path"));
    }
    Ok(Some(value))
}

/// Equivalent to portable_data._absolute_path plus portable_config's >=2 parts.
/// This is lexical only: source_data_root is never opened or resolved.
pub(super) fn absolute_source(value: &str) -> bool {
    if value.is_empty()
        || value.contains('\0')
        || value.starts_with(r"\\?\")
        || value.starts_with(r"\\.\")
    {
        return false;
    }
    let bytes = value.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\');
    if drive {
        let parts: Vec<_> = value[3..]
            .split(['/', '\\'])
            .filter(|p| !p.is_empty() && *p != ".")
            .collect();
        return !parts.is_empty() && parts.iter().all(|p| *p != ".." && !p.contains(':'));
    }
    if value.starts_with(r"\\") || value.starts_with("//") {
        // Match the Windows anchor split (including repeated leading slashes).
        // _absolute_path validates only the components after that opaque anchor.
        let normalized = value.replace('/', "\\");
        let start = if normalized.to_ascii_uppercase().starts_with(r"\\?\UNC\") {
            8
        } else {
            2
        };
        let Some(first) = normalized[start..].find('\\').map(|n| n + start) else {
            return false;
        };
        let Some(second) = normalized[first + 1..].find('\\').map(|n| n + first + 1) else {
            return false;
        };
        let rest: Vec<_> = normalized[second + 1..]
            .split('\\')
            .filter(|p| !p.is_empty() && *p != ".")
            .collect();
        return !rest.is_empty() && rest.iter().all(|p| *p != ".." && !p.contains(':'));
    }
    if value.starts_with('/') {
        let parts: Vec<_> = value
            .split('/')
            .filter(|p| !p.is_empty() && *p != ".")
            .collect();
        return !parts.is_empty() && !parts.contains(&"..");
    }
    false
}

pub(super) fn candidate(
    executable_dir: &Path,
    local_app_data: Option<&Path>,
    home: Option<&Path>,
    marker: Option<Marker<'_>>,
) -> Result<PathBuf> {
    if !executable_dir.is_absolute() {
        return Err(Error::Invalid("executable directory must be absolute"));
    }
    if let Some(marker) = marker {
        if !marker.marker_plain || !marker.portable_plain || marker.bytes.len() > 16384 {
            return Err(Error::Invalid("invalid portable filesystem layout"));
        }
        let bytes = marker
            .bytes
            .strip_prefix(&[0xef, 0xbb, 0xbf])
            .unwrap_or(marker.bytes);
        // Derive rejects duplicate fields, floats/bools as versions, and unknown fields.
        let config: Config = serde_json::from_slice(bytes)?;
        if config.format != "aixkom-toolbox-portable"
            || config.version != 1
            || config.data_directory != "portable-data"
        {
            return Err(Error::Invalid("unsupported portable configuration"));
        }
        let _ = config.source_data_root;
        return Ok(executable_dir.join("portable-data"));
    }
    Ok(local_app_data
        .or(home)
        .ok_or(Error::Invalid("profile unavailable"))?
        .join("AIXKOM电商工具箱"))
}

/// I/O adapter; only injected executable paths are inspected. The pure decision
/// above finishes before the selected root, and only that root, reaches guard.
pub(super) fn discover(
    executable_dir: &Path,
    local_app_data: Option<&Path>,
    home: Option<&Path>,
    guard: impl Fn(&Path) -> Result<PathBuf>,
) -> Result<PathBuf> {
    let marker_path = executable_dir.join("portable.json");
    let metadata = match std::fs::symlink_metadata(&marker_path) {
        Ok(value) => Some(value),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let root = if let Some(metadata) = metadata {
        let marker_plain =
            metadata.is_file() && !metadata.file_type().is_symlink() && metadata.len() <= 16384;
        if !marker_plain {
            return Err(Error::Invalid("invalid portable marker"));
        }
        let portable = executable_dir.join("portable-data");
        let portable_plain = match std::fs::symlink_metadata(&portable) {
            Ok(m) => {
                m.is_dir()
                    && !m.file_type().is_symlink()
                    && std::fs::canonicalize(&portable).is_ok_and(|p| same_path(&p, &portable))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
            Err(e) => return Err(e.into()),
        };
        let bytes = std::fs::read(&marker_path)?;
        candidate(
            executable_dir,
            local_app_data,
            home,
            Some(Marker {
                bytes: &bytes,
                marker_plain,
                portable_plain,
            }),
        )?
    } else {
        candidate(executable_dir, local_app_data, home, None)?
    };
    guard(&root)
}

fn same_path(a: &Path, b: &Path) -> bool {
    let key = |p: &Path| {
        p.to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('/', "\\")
            .to_lowercase()
    };
    key(a) == key(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    const VALID: &[u8] =
        br#"{"format":"aixkom-toolbox-portable","version":1,"data_directory":"portable-data"}"#;
    #[test]
    fn pure_portable_precedes_installed_and_missing_marker_uses_local_then_home() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        assert_eq!(
            candidate(
                base,
                None,
                None,
                Some(Marker {
                    bytes: VALID,
                    marker_plain: true,
                    portable_plain: true
                })
            )
            .unwrap(),
            base.join("portable-data")
        );
        assert_eq!(
            candidate(
                base,
                Some(&base.join("local")),
                Some(&base.join("home")),
                None
            )
            .unwrap(),
            base.join("local/AIXKOM电商工具箱")
        );
        assert_eq!(
            candidate(base, None, Some(&base.join("home")), None).unwrap(),
            base.join("home/AIXKOM电商工具箱")
        );
    }
    #[test]
    fn injected_discovery_guards_only_the_selected_root_and_never_falls_back() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        std::fs::write(base.join("portable.json"), VALID).unwrap();
        std::fs::create_dir(base.join("portable-data")).unwrap();
        let calls = std::cell::Cell::new(0);
        assert_eq!(
            discover(base, Some(&base.join("forbidden-installed")), None, |p| {
                calls.set(calls.get() + 1);
                assert_eq!(p, base.join("portable-data"));
                Ok(p.to_owned())
            })
            .unwrap(),
            base.join("portable-data")
        );
        assert_eq!(calls.get(), 1);
        std::fs::write(base.join("portable.json"), b"{}").unwrap();
        assert!(
            discover(base, Some(base), None, |_| panic!(
                "invalid marker cannot fall back"
            ))
            .is_err()
        );
    }
    #[test]
    fn strict_marker_rejects_duplicates_unknown_fields_versions_and_invalid_sources() {
        let temp = tempfile::tempdir().unwrap();
        for extra in [
            r#", "version":1"#,
            r#", "unexpected":true"#,
            r#", "source_data_root":null"#,
            r#", "source_data_root":"relative""#,
            r#", "source_data_root":"C:/a/../b""#,
            r#", "source_data_root":"C:/""#,
        ] {
            let mut raw = String::from_utf8(VALID.to_vec()).unwrap();
            raw.pop();
            raw.push_str(extra);
            raw.push('}');
            assert!(
                candidate(
                    temp.path(),
                    None,
                    None,
                    Some(Marker {
                        bytes: raw.as_bytes(),
                        marker_plain: true,
                        portable_plain: true
                    })
                )
                .is_err(),
                "{extra}"
            );
        }
        for version in ["1.0", "true", "\"1\"", "2", "-1"] {
            let raw = String::from_utf8(VALID.to_vec())
                .unwrap()
                .replace("\"version\":1", &format!("\"version\":{version}"));
            assert!(
                candidate(
                    temp.path(),
                    None,
                    None,
                    Some(Marker {
                        bytes: raw.as_bytes(),
                        marker_plain: true,
                        portable_plain: true
                    })
                )
                .is_err()
            );
        }
    }
    #[test]
    fn marker_snapshot_rejects_symlinks_oversize_and_non_directory_root() {
        let temp = tempfile::tempdir().unwrap();
        for (marker_plain, portable_plain) in [(false, true), (true, false)] {
            assert!(
                candidate(
                    temp.path(),
                    None,
                    None,
                    Some(Marker {
                        bytes: VALID,
                        marker_plain,
                        portable_plain
                    })
                )
                .is_err()
            );
        }
        let mut oversized = VALID.to_vec();
        oversized.resize(16385, b' ');
        assert!(
            candidate(
                temp.path(),
                None,
                None,
                Some(Marker {
                    bytes: &oversized,
                    marker_plain: true,
                    portable_plain: true
                })
            )
            .is_err()
        );
        std::fs::write(temp.path().join("portable.json"), VALID).unwrap();
        std::fs::write(temp.path().join("portable-data"), b"file").unwrap();
        assert!(
            discover(temp.path(), None, None, |_| panic!(
                "invalid root cannot reach guard"
            ))
            .is_err()
        );
    }
    #[test]
    fn utf8_bom_and_valid_opaque_source_paths_are_accepted() {
        let temp = tempfile::tempdir().unwrap();
        let raw = String::from_utf8(VALID.to_vec())
            .unwrap()
            .replace('}', r#", "source_data_root":"C:/old/data"}"#);
        let bytes = [&[0xef, 0xbb, 0xbf][..], raw.as_bytes()].concat();
        assert!(
            candidate(
                temp.path(),
                None,
                None,
                Some(Marker {
                    bytes: &bytes,
                    marker_plain: true,
                    portable_plain: true
                })
            )
            .is_ok()
        );
    }
}
