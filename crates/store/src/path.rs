use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

const PRODUCTION: &str = "AIXKOM电商工具箱";

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "invalid storage path")
}

fn denied() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "unsafe storage path")
}

#[cfg(windows)]
fn plain(path: &Path) -> io::Result<PathBuf> {
    use std::path::Prefix;
    let raw = path.to_str().ok_or_else(invalid)?;
    match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::VerbatimDisk(_) => Ok(PathBuf::from(&raw[4..])),
            Prefix::VerbatimUNC(..) => Ok(PathBuf::from(format!(r"\\{}", &raw[8..]))),
            Prefix::Disk(_) | Prefix::UNC(..) => Ok(path.into()),
            _ => Err(invalid()),
        },
        _ => Ok(path.into()),
    }
}
#[cfg(not(windows))]
fn plain(path: &Path) -> io::Result<PathBuf> {
    Ok(path.into())
}

fn validate(path: &Path) -> io::Result<()> {
    for part in path.components() {
        if let Component::Normal(part) = part {
            let name = part.to_str().ok_or_else(invalid)?;
            let stem = name
                .split('.')
                .next()
                .unwrap_or_default()
                .trim_end()
                .to_ascii_uppercase();
            if name.ends_with(['.', ' '])
                || name
                    .chars()
                    .any(|c| c.is_control() || r#":<>|?*"\ "#.trim_end().contains(c))
                || matches!(
                    stem.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                )
                || matches!(
                    stem.strip_prefix("COM")
                        .or_else(|| stem.strip_prefix("LPT")),
                    Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
                )
            {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

pub fn validate_relative(path: &Path) -> io::Result<()> {
    if path.as_os_str().is_empty() || !path.components().all(|p| matches!(p, Component::Normal(_)))
    {
        return Err(invalid());
    }
    validate(path)
}

#[cfg(windows)]
fn local_volume(path: &Path) -> io::Result<()> {
    use std::{os::windows::ffi::OsStrExt, path::Prefix};
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Err(invalid());
    };
    if !matches!(prefix.kind(), Prefix::Disk(_)) {
        return Err(denied());
    }
    let mut root = prefix.as_os_str().encode_wide().collect::<Vec<_>>();
    root.extend([u16::from(b'\\'), 0]);
    // The buffer is a drive root with a terminating NUL. 4 denotes DRIVE_REMOTE.
    if unsafe { GetDriveTypeW(root.as_ptr()) } == 4 {
        return Err(denied());
    }
    Ok(())
}

fn normalize(path: &Path) -> io::Result<PathBuf> {
    let path = plain(path)?;
    if !path.is_absolute() {
        return Err(invalid());
    }
    #[cfg(windows)]
    local_volume(&path)?;
    validate(&path)?;
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                result.pop();
            }
            Component::CurDir => {}
            _ => result.push(part),
        }
    }
    Ok(result)
}

#[cfg(windows)]
fn known_local() -> io::Result<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, ptr};
    use windows_sys::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath},
    };
    let mut buffer = ptr::null_mut();
    // DONT_VERIFY only retrieves the folder name.
    let result = unsafe {
        SHGetKnownFolderPath(
            &FOLDERID_LocalAppData,
            KF_FLAG_DONT_VERIFY as u32,
            ptr::null_mut(),
            &mut buffer,
        )
    };
    if result < 0 || buffer.is_null() {
        // The API permits freeing a null pointer.
        unsafe {
            CoTaskMemFree(buffer.cast());
        }
        return Err(denied());
    }
    // The returned buffer is NUL-terminated and owned by the caller.
    unsafe {
        let len = (0..).find(|&i| *buffer.add(i) == 0).unwrap();
        let path = OsString::from_wide(std::slice::from_raw_parts(buffer, len));
        CoTaskMemFree(buffer.cast());
        Ok(path.into())
    }
}

fn reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

pub fn check_plain_file(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !reparse(&meta) => Ok(true),
        Ok(_) => Err(denied()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub fn check_single_link(file: &fs::File) -> io::Result<()> {
    #[cfg(windows)]
    let links = {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle;
        let mut info = std::mem::MaybeUninit::uninit();
        // The initialized output is available only when the call succeeds.
        unsafe {
            if GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) == 0 {
                return Err(io::Error::last_os_error());
            }
            info.assume_init().nNumberOfLinks
        }
    };
    #[cfg(unix)]
    let links = {
        use std::os::unix::fs::MetadataExt;
        file.metadata()?.nlink()
    };
    if links != 1 {
        return Err(denied());
    }
    Ok(())
}

fn reject_production(path: &Path, forbidden: &[PathBuf]) -> io::Result<()> {
    for base in forbidden {
        let mut input = path.components();
        if base.components().all(|part| {
            input.next().is_some_and(|candidate| {
                part.as_os_str().to_string_lossy().to_lowercase()
                    == candidate.as_os_str().to_string_lossy().to_lowercase()
            })
        }) {
            return Err(denied());
        }
    }
    Ok(())
}

pub(crate) fn checked_path(path: &Path) -> io::Result<PathBuf> {
    let mut local = Vec::new();
    #[cfg(windows)]
    local.push(known_local()?);
    if let Some(path) = std::env::var_os("LOCALAPPDATA") {
        local.push(path.into());
    }
    let mut forbidden = Vec::new();
    for base in local {
        let base = normalize(&base)?;
        forbidden.push(base.join(PRODUCTION));
        if let Ok(canonical) = fs::canonicalize(&base) {
            forbidden.push(plain(&canonical)?.join(PRODUCTION));
        }
    }
    let absolute = normalize(path)?;
    reject_production(&absolute, &forbidden)?;
    let mut resolved = PathBuf::new();
    for part in absolute.components() {
        resolved.push(part);
        if !matches!(part, Component::Normal(_)) {
            continue;
        }
        reject_production(&resolved, &forbidden)?;
        match fs::symlink_metadata(&resolved) {
            Ok(meta) if reparse(&meta) => return Err(denied()),
            Ok(_) => {
                resolved = plain(&fs::canonicalize(&resolved)?)?;
                #[cfg(windows)]
                local_volume(&resolved)?;
                reject_production(&resolved, &forbidden)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(resolved)
}

pub fn checked_root(path: &Path) -> io::Result<PathBuf> {
    let root = checked_path(path)?;
    let mut parent = root.as_path();
    while let Some(prefix) = parent.parent() {
        match fs::symlink_metadata(parent) {
            Ok(meta) if !meta.is_dir() => return Err(invalid()),
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::NotFound => parent = prefix,
            Err(error) => return Err(error),
        }
    }
    Ok(root)
}
