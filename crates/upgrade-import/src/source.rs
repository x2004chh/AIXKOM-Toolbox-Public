use aixkom_store::{Error, Result};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
#[cfg(test)]
#[path = "source_parity_tests.rs"]
mod parity_tests;
#[path = "source_selection.rs"]
mod selection;

impl crate::Upgrade {
    /// Pure gate: explicit injection always wins; validation never discovers.
    pub fn automatic_source_enabled(
        release: bool,
        doubles: bool,
        self_test: bool,
        cli_root: bool,
        env_root: bool,
        explicit: bool,
    ) -> bool {
        release && !doubles && !self_test && !cli_root && !env_root && !explicit
    }

    /// The sole source-only exception to the production storage prohibition.
    /// Never creates a directory, opens a Store, or requests write access.
    pub fn read_source(source: &Path, rust_root: &Path) -> Result<PathBuf> {
        use std::path::Component;
        let raw = source.to_string_lossy().replace('/', "\\");
        let lower = raw.to_lowercase();
        if lower.starts_with(r"\\?\unc\")
            || lower.starts_with(r"\\.\")
            || (lower.starts_with(r"\\") && !lower.starts_with(r"\\?\"))
        {
            return Err(Error::Invalid("network source rejected"));
        }
        let plain = PathBuf::from(raw.strip_prefix(r"\\?\").unwrap_or(&raw));
        if !plain.is_absolute() {
            return Err(Error::Invalid("absolute source required"));
        }
        #[cfg(windows)]
        {
            use std::{os::windows::ffi::OsStrExt, path::Prefix};
            let Some(Component::Prefix(prefix)) = plain.components().next() else {
                return Err(Error::Invalid("local source required"));
            };
            if !matches!(prefix.kind(), Prefix::Disk(_)) {
                return Err(Error::Invalid("local source required"));
            }
            let mut drive: Vec<u16> = prefix.as_os_str().encode_wide().collect();
            drive.extend([u16::from(b'\\'), 0]);
            // SAFETY: terminated drive root; reject mapped network volumes before metadata I/O.
            if unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(drive.as_ptr()) }
                == 4
            {
                return Err(Error::Invalid("network source rejected"));
            }
        }
        let mut normalized = PathBuf::new();
        for part in plain.components() {
            match part {
                Component::ParentDir => {
                    normalized.pop();
                }
                Component::CurDir => {}
                Component::Normal(name) => {
                    aixkom_store::validate_relative(Path::new(name))?;
                    normalized.push(name);
                }
                _ => normalized.push(part),
            }
        }
        let mut prefix = PathBuf::new();
        for part in normalized.components() {
            prefix.push(part);
            if !matches!(part, Component::Normal(_)) {
                continue;
            }
            let m = std::fs::symlink_metadata(&prefix)?;
            #[cfg(windows)]
            let reparse = {
                use std::os::windows::fs::MetadataExt;
                m.file_attributes() & 0x400 != 0
            };
            #[cfg(not(windows))]
            let reparse = m.file_type().is_symlink();
            if !m.is_dir() || reparse {
                return Err(Error::Invalid("plain source directory required"));
            }
        }
        let source = std::fs::canonicalize(normalized)?;
        #[cfg(windows)]
        local_mutex_path(&source)?;
        let target = aixkom_store::checked_root(rust_root)?;
        let key = |p: &Path| {
            p.to_string_lossy()
                .trim_start_matches(r"\\?\")
                .replace('/', "\\")
                .to_lowercase()
        };
        for target in [
            target.clone(),
            target.join("upgrade-import"),
            target.join("qianchuan"),
        ] {
            let a = key(&source);
            let b = key(&target);
            if a == b || a.starts_with(&(b.clone() + "\\")) || b.starts_with(&(a + "\\")) {
                return Err(Error::Invalid("overlapping upgrade roots"));
            }
        }
        Ok(source)
    }
}

/// Development builds reject before any probe. Release discovery validates the
/// portable marker first, then passes only the selected root to the guard.
pub fn default_source(guard: impl Fn(&Path) -> Result<PathBuf>) -> Result<PathBuf> {
    if cfg!(debug_assertions) {
        return Err(Error::Invalid(
            "automatic legacy discovery disabled in development",
        ));
    }
    let executable = std::env::current_exe()?;
    let executable = std::fs::canonicalize(executable)?;
    let base = executable
        .parent()
        .ok_or(Error::Invalid("executable parent unavailable"))?;
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| {
            let mut drive = std::env::var_os("HOMEDRIVE")?;
            drive.push(std::env::var_os("HOMEPATH")?);
            Some(drive)
        })
        .map(PathBuf::from);
    selection::discover(base, local.as_deref(), home.as_deref(), guard)
}

#[cfg(windows)]
fn local_mutex_path(path: &Path) -> Result<String> {
    let text = path
        .to_str()
        .ok_or(Error::Invalid("invalid mutex source path"))?
        .replace('/', "\\");
    let lower = text.to_lowercase();
    if lower.starts_with(r"\\?\unc\") || (lower.starts_with(r"\\") && !lower.starts_with(r"\\?\")) {
        return Err(Error::Invalid(
            "network mutex source paths are not supported",
        ));
    }
    Ok(text.strip_prefix(r"\\?\").unwrap_or(&text).to_lowercase())
}

#[cfg(windows)]
pub fn mutex_name(root: &Path) -> Result<String> {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        Security::{GetLengthSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser},
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    // Reject UNC spellings before canonicalize so no network path is probed.
    local_mutex_path(root)?;
    let path = local_mutex_path(&std::fs::canonicalize(root)?)?;
    let mut token = std::ptr::null_mut();
    // SAFETY: output handle and buffer pointers are valid for each Windows call.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut size = 0;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut size);
        if (size as usize) < std::mem::size_of::<TOKEN_USER>() {
            CloseHandle(token);
            return Err(Error::Invalid("SID unavailable"));
        }
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        if GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size,
            &mut size,
        ) == 0
        {
            CloseHandle(token);
            return Err(std::io::Error::last_os_error().into());
        }
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let sid = std::slice::from_raw_parts(
            user.User.Sid.cast::<u8>(),
            GetLengthSid(user.User.Sid) as usize,
        );
        let mut digest = Sha256::new();
        digest.update(sid);
        digest.update([0]);
        digest.update(path.as_bytes());
        CloseHandle(token);
        Ok(format!(
            "Local\\AIXKOM.Toolbox.{}.instance",
            crate::hex(&digest.finalize())
        ))
    }
}
#[cfg(not(windows))]
pub fn mutex_name(root: &Path) -> Result<String> {
    Ok(format!(
        "test-{}",
        crate::hex(&Sha256::digest(root.to_string_lossy().as_bytes()))
    ))
}

#[cfg(windows)]
pub fn running(root: &Path, name: &str) -> Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, GetLastError},
        Storage::FileSystem::{
            LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx, UnlockFileEx,
        },
        System::{IO::OVERLAPPED, Threading::OpenMutexW},
    };
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: a terminated name is passed; a returned handle is closed without
    // waiting, acquiring or releasing the original application's mutex.
    unsafe {
        let handle = OpenMutexW(0x00100000, 0, wide.as_ptr());
        if !handle.is_null() {
            CloseHandle(handle);
            return Ok(true);
        }
        if GetLastError() != ERROR_FILE_NOT_FOUND {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    let lock = root.join("workbench.lock");
    if !aixkom_store::check_plain_file(&lock)? {
        return Ok(false);
    }
    let file = match std::fs::File::open(lock) {
        Ok(file) => file,
        Err(_) => return Ok(true),
    };
    let mut overlap: OVERLAPPED = unsafe { std::mem::zeroed() };
    // SAFETY: file owns this handle and the synchronous OVERLAPPED lives through
    // both operations. No data bytes are read or written.
    unsafe {
        if LockFileEx(
            file.as_raw_handle(),
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut overlap,
        ) == 0
        {
            return Ok(true);
        }
        UnlockFileEx(file.as_raw_handle(), 0, 1, 0, &mut overlap);
    }
    Ok(false)
}
#[cfg(not(windows))]
pub fn running(_: &Path, _: &str) -> Result<bool> {
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn readonly_guard_rejects_network_missing_file_and_overlapping_roots() {
        let t = tempfile::tempdir().unwrap();
        let rust = t.path().join("rust");
        let source = t.path().join("legacy");
        std::fs::create_dir(&source).unwrap();
        let file = t.path().join("file");
        std::fs::write(&file, b"synthetic").unwrap();
        for p in [
            PathBuf::from(r"\\server\share\never-probe"),
            PathBuf::from(r"\\?\UNC\server\share\never-probe"),
            file,
            t.path().join("missing"),
            rust.clone(),
            t.path().to_owned(),
        ] {
            assert!(crate::Upgrade::read_source(&p, &rust).is_err());
        }
        assert!(crate::Upgrade::read_source(&source, &rust).is_ok());
        assert!(crate::Upgrade::read_source(&source, &source).is_err());
        assert!(!rust.exists());
    }
    #[test]
    fn discovery_gate_all_64_combinations() {
        for bits in 0..64 {
            let b = |i| bits & (1 << i) != 0;
            assert_eq!(
                crate::Upgrade::automatic_source_enabled(b(0), b(1), b(2), b(3), b(4), b(5)),
                bits == 1
            );
        }
    }
    #[cfg(windows)]
    #[test]
    fn busy_workbench_byte_lock_is_treated_as_running() {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::{
            Storage::FileSystem::{
                LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx, UnlockFileEx,
            },
            System::IO::OVERLAPPED,
        };
        let dir = tempfile::tempdir().unwrap();
        let file = std::fs::File::create(dir.path().join("workbench.lock")).unwrap();
        let name = format!(
            "Local\\AIXKOM.Toolbox.lock-test-{}",
            dir.path().file_name().unwrap().to_string_lossy()
        );
        let mut overlap: OVERLAPPED = unsafe { std::mem::zeroed() };
        // SAFETY: this test owns the synthetic lock file and OVERLAPPED.
        unsafe {
            assert_ne!(
                LockFileEx(
                    file.as_raw_handle(),
                    LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                    0,
                    1,
                    0,
                    &mut overlap
                ),
                0
            );
            assert!(running(dir.path(), &name).unwrap());
            assert_ne!(UnlockFileEx(file.as_raw_handle(), 0, 1, 0, &mut overlap), 0);
        }
        assert!(!running(dir.path(), &name).unwrap());
    }
    #[test]
    fn development_rejects_before_any_production_probe() {
        if cfg!(debug_assertions) {
            assert!(default_source(|_| panic!("must not probe production")).is_err());
        }
    }
    #[cfg(windows)]
    #[test]
    fn detects_random_test_mutex_without_creating_original() {
        use windows_sys::Win32::{Foundation::CloseHandle, System::Threading::CreateMutexW};
        let dir = tempfile::tempdir().unwrap();
        let name = format!(
            "Local\\AIXKOM.Toolbox.r18-test-{}.instance",
            dir.path().file_name().unwrap().to_string_lossy()
        );
        let wide: Vec<_> = name.encode_utf16().chain(Some(0)).collect();
        assert!(!running(dir.path(), &name).unwrap());
        // SAFETY: unique synthetic test name; only this test owns the handle.
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 0, wide.as_ptr());
            assert!(!handle.is_null());
            assert!(running(dir.path(), &name).unwrap());
            CloseHandle(handle);
        }
        assert!(!running(dir.path(), &name).unwrap());
    }
}
