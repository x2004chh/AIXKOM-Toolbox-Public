#![forbid(unsafe_code)]

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[cfg(windows)]
use crate::windows::windows_lowercase;

pub fn display_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(tail) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{tail}"));
    }
    if let Some(tail) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(tail);
    }
    path.to_owned()
}

pub fn path_key(path: &Path) -> String {
    if path.as_os_str().is_empty() {
        return String::new();
    }
    let path = display_path(path);
    let absolute = std::path::absolute(&path).unwrap_or(path);
    let text = absolute.to_string_lossy().replace('/', "\\");
    windows_lowercase(&text)
}

#[cfg(not(windows))]
fn windows_lowercase(text: &str) -> String {
    text.to_lowercase()
}

pub fn relative_directory<'a>(file: &'a Path, root: &Path) -> &'a Path {
    if root.as_os_str().is_empty() {
        return Path::new("");
    }
    file.parent()
        .and_then(|parent| parent.strip_prefix(root).ok())
        .unwrap_or(Path::new(""))
}

pub fn digest(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

pub fn folder_name(value: &str, fallback: &str) -> String {
    let value =
        value.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c));
    let raw = if value.is_empty() { fallback } else { value };
    let mapped: String = raw
        .chars()
        .map(|c| {
            if c <= '\u{1f}' || r#"<>:"/\|?*"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let clean = mapped.trim_end_matches([' ', '.']);
    let mut clean = if clean.is_empty() {
        fallback.to_owned()
    } else {
        clean.to_owned()
    };
    let stem = clean
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || matches!(
            stem.strip_prefix("COM")
                .or_else(|| stem.strip_prefix("LPT")),
            Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
        );
    if reserved {
        clean.insert(0, '_');
    }
    let prefix: String = clean.chars().take(70).collect();
    let clean = prefix.trim_end_matches([' ', '.']);
    if clean == raw {
        clean.to_owned()
    } else {
        format!("{clean}_{}", &digest(raw)[..8])
    }
}
