use std::{
    fs, io,
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf, Prefix},
};

const REPARSE_POINT: u32 = 0x400;

pub fn recording_directory(workspace: &Path) -> io::Result<PathBuf> {
    let filesystem_root = matches!(
        workspace.components().next(),
        Some(Component::Prefix(prefix)) if matches!(
            prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_) | Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _)
        )
    );
    if !filesystem_root
        || !workspace.is_absolute()
        || workspace
            .components()
            .any(|part| part == Component::ParentDir)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid LiveClip workspace",
        ));
    }
    let directory = workspace.join("recordings");
    let mut current = PathBuf::new();
    for component in directory.components() {
        current.push(component);
        if matches!(component, Component::Prefix(_)) {
            continue;
        }
        let metadata = fs::symlink_metadata(&current)?;
        if metadata.file_attributes() & REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "LiveClip directory is redirected",
            ));
        }
        if !metadata.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "LiveClip directory is not a folder",
            ));
        }
    }
    Ok(directory)
}

pub fn open_recording_directory(workspace: &Path) -> io::Result<()> {
    crate::open_folder(&recording_directory(workspace)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_existing_recordings_directory_below_workspace() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let base = temp.path().join("直播 工具箱");
        fs::create_dir(&base)?;
        assert_eq!(
            recording_directory(&base).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        let recordings = base.join("recordings");
        fs::write(&recordings, b"not a folder")?;
        assert_eq!(
            recording_directory(&base).unwrap_err().kind(),
            io::ErrorKind::NotADirectory
        );
        fs::remove_file(&recordings)?;
        fs::create_dir(&recordings)?;
        assert_eq!(recording_directory(&base)?, recordings);
        assert_eq!(
            recording_directory(Path::new("relative"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            recording_directory(&base.join("..")).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        Ok(())
    }

    #[test]
    fn rejects_junction_at_any_level() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let target = temp.path().join("target");
        fs::create_dir_all(target.join("recordings"))?;
        let redirected = temp.path().join("redirected");
        let status = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&redirected)
            .arg(&target)
            .output()?;
        assert!(status.status.success(), "{status:?}");
        assert_eq!(
            recording_directory(&redirected).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        fs::remove_dir(redirected)?;
        assert!(target.join("recordings").is_dir());
        Ok(())
    }
}
