use std::{
    ffi::{OsStr, OsString},
    fs, io,
    os::windows::ffi::OsStringExt,
    path::{Component, Path, PathBuf, Prefix},
    ptr,
};
use windows_sys::{
    Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath},
    },
    core::GUID,
};

pub const DEV_DIR: &str = "AIXKOM电商工具箱-rust-dev";
const PRODUCTION_DIR: &str = "AIXKOM电商工具箱";
const DENIED: &str = "Rust 开发版禁止使用正式版数据目录及其子目录。";

pub struct DataRootGuard {
    forbidden: Vec<PathBuf>,
    default: PathBuf,
}

impl DataRootGuard {
    pub fn new(local: &Path, known_local: &Path) -> io::Result<Self> {
        let known_local = normalize(known_local)?;
        let mut forbidden = vec![known_local.join(PRODUCTION_DIR)];
        forbidden.push(resolve_existing_ancestors(&known_local, &forbidden)?.join(PRODUCTION_DIR));

        let local = normalize(local)?;
        forbidden.push(local.join(PRODUCTION_DIR));
        let local = resolve_existing_ancestors(&local, &forbidden)?;
        forbidden.push(local.join(PRODUCTION_DIR));
        Ok(Self {
            forbidden,
            default: local.join(DEV_DIR),
        })
    }

    pub fn resolve(&self, requested: Option<&Path>) -> io::Result<PathBuf> {
        let path = normalize(requested.unwrap_or(&self.default))?;
        reject_production(&path, &self.forbidden)?;
        resolve_existing_ancestors(&path, &self.forbidden)
    }

    pub fn checks_production(&self) -> bool {
        self.forbidden.iter().all(|path| {
            [path.clone(), path.join("self-test")]
                .iter()
                .all(|candidate| {
                    self.resolve(Some(candidate))
                        .is_err_and(|error| error.kind() == io::ErrorKind::PermissionDenied)
                })
        })
    }
}

/// Query only the location of the Windows known folder. DONT_VERIFY avoids
/// creating the folder or asking the system to check whether it exists.
pub fn known_local_app_data() -> io::Result<PathBuf> {
    known_folder(&FOLDERID_LocalAppData)
        .ok_or_else(|| io::Error::other("无法取得 Windows 本地应用数据目录。"))
}

/// Location of a Windows known folder from SHGetKnownFolderPath, without creating or
/// verifying it; `None` when the API fails. Environment variables are never consulted.
pub fn known_folder(id: &GUID) -> Option<PathBuf> {
    let mut buffer = ptr::null_mut();
    // SAFETY: Windows returns an owned, NUL-terminated UTF-16 string via buffer.
    // CoTaskMemFree is required after copying it.
    let result = unsafe {
        SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY as u32, ptr::null_mut(), &mut buffer)
    };
    if result < 0 || buffer.is_null() {
        // SAFETY: the API may set buffer on error, and CoTaskMemFree accepts NULL.
        unsafe { CoTaskMemFree(buffer.cast()) };
        return None;
    }
    // SAFETY: the API succeeded and buffer is valid until CoTaskMemFree.
    let path = unsafe {
        let len = (0..).find(|&i| *buffer.add(i) == 0).unwrap();
        let path = OsString::from_wide(std::slice::from_raw_parts(buffer, len));
        CoTaskMemFree(buffer.cast());
        PathBuf::from(path)
    };
    Some(path)
}

fn invalid_path() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "数据根必须是有效的 Windows 目录路径。",
    )
}

fn plain_windows_path(path: &Path) -> io::Result<PathBuf> {
    let text = path.to_str().ok_or_else(invalid_path)?;
    match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::VerbatimDisk(_) => Ok(PathBuf::from(&text[4..])),
            Prefix::VerbatimUNC(..) => Ok(PathBuf::from(format!(r"\\{}", &text[8..]))),
            Prefix::Disk(_) | Prefix::UNC(..) => Ok(path.to_owned()),
            _ => Err(invalid_path()),
        },
        _ => Ok(path.to_owned()),
    }
}

fn normalize(path: &Path) -> io::Result<PathBuf> {
    let path = plain_windows_path(path)?;
    if path.as_os_str().is_empty()
        || (path.has_root() && !path.is_absolute())
        || (matches!(path.components().next(), Some(Component::Prefix(_))) && !path.is_absolute())
    {
        return Err(invalid_path());
    }
    // Validate before the Windows absolute-path conversion can strip suffixes.
    validate_components(&path)?;
    let absolute = std::path::absolute(path)?;
    validate_components(&absolute)?;
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::ParentDir => {
                normalized.pop();
            }
            Component::CurDir => {}
            _ => normalized.push(component),
        }
    }
    Ok(normalized)
}

fn validate_components(path: &Path) -> io::Result<()> {
    for component in path.components() {
        if let Component::Normal(part) = component {
            let name = part.to_str().ok_or_else(invalid_path)?;
            if name.ends_with(['.', ' '])
                || name
                    .chars()
                    .any(|c| c.is_control() || r#":<>|?*""#.contains(c))
                || reserved_device(name)
            {
                return Err(invalid_path());
            }
        }
    }
    Ok(())
}

fn reserved_device(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || matches!(
        stem.strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT")),
        Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
    )
}

fn same_component(left: &OsStr, right: &OsStr) -> bool {
    let key = |path: &OsStr| path.to_string_lossy().replace('/', "\\").to_lowercase();
    key(left) == key(right)
}

fn reject_production(path: &Path, forbidden: &[PathBuf]) -> io::Result<()> {
    for base in forbidden {
        let mut parts = path.components();
        if base.components().all(|b| {
            parts
                .next()
                .is_some_and(|c| same_component(b.as_os_str(), c.as_os_str()))
        }) {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, DENIED));
        }
    }
    Ok(())
}

fn resolve_existing_ancestors(path: &Path, forbidden: &[PathBuf]) -> io::Result<PathBuf> {
    let mut resolved = PathBuf::new();
    for part in path.components() {
        resolved.push(part);
        if !matches!(part, Component::Normal(_)) {
            continue;
        }
        // Check each prefix before accessing it and again after resolving aliases.
        reject_production(&resolved, forbidden)?;
        match fs::symlink_metadata(&resolved) {
            Ok(_) => {
                resolved = plain_windows_path(&fs::canonicalize(&resolved)?)?;
                reject_production(&resolved, forbidden)?;
                if !resolved.is_dir() {
                    return Err(invalid_path());
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_formal_directory_children_case_and_parent_aliases() {
        let base = Path::new(r"C:\R2-self-test-does-not-exist\Local");
        let guard = DataRootGuard::new(base, base).unwrap();
        assert!(guard.checks_production());
        for raw in [
            r"c:/r2-self-test-does-not-exist/local/aixkom电商工具箱",
            r"C:\R2-self-test-does-not-exist\Local\Rust\..\AIXKOM电商工具箱\a",
            r"\\?\C:\R2-self-test-does-not-exist\Local\AIXKOM电商工具箱",
        ] {
            assert_eq!(
                guard.resolve(Some(Path::new(raw))).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
        for suffix in [
            "AIXKOM电商工具箱.",
            "AIXKOM电商工具箱 ",
            "AIXKOM电商工具箱:stream",
        ] {
            assert_eq!(
                guard.resolve(Some(&base.join(suffix))).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        assert_eq!(guard.resolve(None).unwrap(), base.join(DEV_DIR));
    }

    #[test]
    fn blocks_the_windows_folder_even_with_an_environment_override() {
        let local = Path::new(r"C:\R2-self-test-does-not-exist\LocalOverride");
        let known = Path::new(r"C:\R2-self-test-does-not-exist\KnownLocal");
        let guard = DataRootGuard::new(local, known).unwrap();
        assert!(
            guard
                .resolve(Some(&known.join(PRODUCTION_DIR).join("nested")))
                .is_err()
        );
        assert!(
            guard
                .resolve(Some(&local.join(PRODUCTION_DIR).join("nested")))
                .is_err()
        );
        assert!(
            guard
                .resolve(Some(&local.join(format!("{PRODUCTION_DIR}-other"))))
                .is_ok()
        );
    }
}
