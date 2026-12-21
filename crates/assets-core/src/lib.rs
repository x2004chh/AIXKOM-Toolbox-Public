#![deny(unsafe_code)]

mod paths;
#[cfg(windows)]
mod windows;

pub use paths::{digest, display_path, folder_name, path_key, relative_directory};

use std::{ops::Range, path::Path};

pub fn image_mime(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

pub fn byte_range(value: &str, length: usize) -> Option<Range<usize>> {
    fn number(value: &str) -> Option<usize> {
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        Some(value.parse().unwrap_or(usize::MAX))
    }
    if length == 0 {
        return None;
    }
    let (start, end) = value.strip_prefix("bytes=")?.split_once('-')?;
    if start.is_empty() {
        let suffix = number(end)?;
        return (suffix > 0).then(|| length.saturating_sub(suffix)..length);
    }
    let start = number(start)?;
    let end = if end.is_empty() {
        length
    } else {
        number(end)?.saturating_add(1).min(length)
    };
    (start < end).then_some(start..end)
}
