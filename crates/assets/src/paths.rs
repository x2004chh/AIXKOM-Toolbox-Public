use aixkom_assets_core::display_path;
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use walkdir::DirEntry;

pub fn canonical_path(path: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(path).map(|path| display_path(&path))
}

pub(crate) fn root_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || {
            let drive = path.to_string_lossy();
            let drive = drive.trim_end_matches([':', '\\', '/']);
            if drive.is_empty() {
                "导入文件夹".into()
            } else {
                drive.into()
            }
        },
        |name| name.to_string_lossy().into_owned(),
    )
}

pub(crate) fn casefold(value: &str) -> String {
    use unicode_casefold::UnicodeCaseFold;
    value.case_fold().collect()
}

pub(crate) fn is_reparse_point(entry: &DirEntry) -> bool {
    if entry.depth() == 0 {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        entry.metadata().map_or(true, |metadata| {
            metadata.file_attributes() & REPARSE_POINT != 0
        })
    }
    #[cfg(not(windows))]
    entry.path_is_symlink()
}
