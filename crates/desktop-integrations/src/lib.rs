#[cfg(all(feature = "test-doubles", not(debug_assertions)))]
compile_error!("test-doubles requires a debug build");

// Both dependencies stay available in the manifest for the default backend.
#[cfg(feature = "test-doubles")]
use {arboard as _, rfd as _};

pub mod liveclip_directory;
pub mod liveclip_preview;
pub mod media;
#[cfg(feature = "test-doubles")]
pub mod test_doubles;

use std::{
    fs, io,
    os::windows::ffi::OsStrExt,
    path::{Component, Path, PathBuf, Prefix},
};
#[cfg(not(feature = "test-doubles"))]
mod native;
#[cfg(not(feature = "test-doubles"))]
use native as backend;
#[cfg(feature = "test-doubles")]
use test_doubles as backend;

pub trait DialogParent:
    raw_window_handle::HasWindowHandle + raw_window_handle::HasDisplayHandle
{
}
impl<T: raw_window_handle::HasWindowHandle + raw_window_handle::HasDisplayHandle> DialogParent
    for T
{
}

pub fn pick_images(parent: &impl DialogParent) -> Option<Vec<PathBuf>> {
    backend::pick_images(parent)
}

pub fn pick_folder(parent: &impl DialogParent) -> Option<PathBuf> {
    backend::pick_folder(parent)
}

pub fn save_template_json(parent: &impl DialogParent, filename: &str) -> Option<PathBuf> {
    backend::save_template_json(parent, filename)
}

pub fn open_template_json(parent: &impl DialogParent) -> Option<PathBuf> {
    backend::open_template_json(parent)
}

pub fn pick_qianchuan_file(parent: &impl DialogParent, plan: bool) -> Option<PathBuf> {
    backend::pick_qianchuan_file(parent, plan)
}

pub fn copy_path(path: &Path) -> io::Result<()> {
    backend::copy_path(path)
}

fn folder_target(path: &Path) -> io::Result<Vec<u16>> {
    let filesystem_prefix = matches!(
        path.components().next(),
        Some(Component::Prefix(prefix))
            if matches!(
                prefix.kind(),
                Prefix::Disk(_) | Prefix::VerbatimDisk(_) | Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _)
            )
    );
    if !path.is_absolute() || !filesystem_prefix || path.to_string_lossy().contains("://") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "请指定绝对文件夹路径。",
        ));
    }

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "文件夹路径包含空字符。",
        ));
    }
    if !fs::metadata(path)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "路径未指向文件夹。",
        ));
    }
    wide.push(0);
    Ok(wide)
}

pub fn open_folder(path: &Path) -> io::Result<()> {
    let target = folder_target(path)?;
    backend::open_folder(&target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "test-doubles")]
    #[test]
    fn folder_double_records_only_valid_directory_targets() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        test_doubles::initialize(root.path())?;
        let file = root.path().join("photo.png");
        fs::write(&file, b"test fixture")?;
        assert_eq!(
            open_folder(&file).unwrap_err().kind(),
            io::ErrorKind::NotADirectory
        );
        let log = root.path().join("desktop-test-doubles/folders.jsonl");
        assert!(!log.exists());
        open_folder(root.path())?;
        open_folder(root.path())?;
        let lines = fs::read_to_string(log)?;
        let targets: Result<Vec<String>, _> = lines.lines().map(serde_json::from_str).collect();
        assert_eq!(
            targets?,
            vec![root.path().to_string_lossy().into_owned(); 2]
        );
        Ok(())
    }

    #[test]
    fn folder_target_accepts_directories_regardless_of_extension() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        for name in ["素材", "x.exe"] {
            let path = root.path().join(name);
            fs::create_dir(&path)?;
            let expected: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
            assert_eq!(folder_target(&path)?, expected);
        }
        Ok(())
    }

    #[test]
    fn folder_target_rejects_files_and_missing_paths() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        for name in ["photo.png", "x.exe", "x.bat", "x.lnk"] {
            let path = root.path().join(name);
            fs::write(&path, b"test fixture")?;
            assert_eq!(
                folder_target(&path).unwrap_err().kind(),
                io::ErrorKind::NotADirectory
            );
        }
        assert_eq!(
            folder_target(&root.path().join("missing"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        Ok(())
    }

    #[test]
    fn folder_target_rejects_non_filesystem_targets() {
        for target in [
            ".",
            r"relative\folder",
            r"C:folder",
            r"\rooted",
            "https://example.invalid",
            "file:///C:/Windows",
            "shell:Downloads",
            "C://Windows",
            r"\\.\C:\Windows",
            "C:\\Windows\0ignored",
        ] {
            assert_eq!(
                folder_target(Path::new(target)).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{target:?}"
            );
        }
    }
}
