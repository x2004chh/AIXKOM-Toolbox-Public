use super::DialogParent;
use std::{
    io,
    path::{Path, PathBuf},
    ptr,
};
use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};

pub(super) fn pick_images(parent: &impl DialogParent) -> Option<Vec<PathBuf>> {
    rfd::FileDialog::new()
        .set_parent(parent)
        .add_filter("商品图片", &["jpg", "jpeg", "png", "webp"])
        .pick_files()
}

pub(super) fn pick_folder(parent: &impl DialogParent) -> Option<PathBuf> {
    rfd::FileDialog::new().set_parent(parent).pick_folder()
}

pub(super) fn pick_qianchuan_file(parent: &impl DialogParent, plan: bool) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_parent(parent)
        .add_filter(
            if plan {
                "千川商品计划关系表 (*.csv;*.tsv;*.xlsx)"
            } else {
                "抖店商品表 (*.csv;*.tsv;*.xlsx)"
            },
            &["csv", "tsv", "xlsx"],
        )
        .pick_file()
}

pub(super) fn save_template_json(parent: &impl DialogParent, filename: &str) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_parent(parent)
        .add_filter("处理模板 (*.json)", &["json"])
        .set_file_name(filename)
        .save_file()
}

pub(super) fn open_template_json(parent: &impl DialogParent) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_parent(parent)
        .add_filter("处理模板 (*.json)", &["json"])
        .pick_file()
}

pub(super) fn copy_path(path: &Path) -> io::Result<()> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|_| io::Error::other("无法访问剪贴板。"))?;
    clipboard
        .set_text(path.to_string_lossy())
        .map_err(|_| io::Error::other("无法复制素材路径。"))
}

pub(super) fn open_folder(target: &[u16]) -> io::Result<()> {
    // SAFETY: The verb is a static NUL-terminated wide string and target is
    // a validated NUL-terminated directory path that lives through this call.
    // Optional parameters and the parent window are null.
    let result = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            windows_sys::w!("explore"),
            target.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if result as usize <= 32 {
        return Err(io::Error::other("无法打开文件夹。"));
    }
    Ok(())
}
