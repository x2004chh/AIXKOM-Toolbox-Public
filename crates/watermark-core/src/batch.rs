use std::{collections::HashSet, path::PathBuf};

use sha2::{Digest, Sha256};
use unicode_casefold::UnicodeCaseFold;

use crate::{Entry, Error, Result, Settings, python_trim};

fn invalid_component_char(c: char) -> bool {
    matches!(
        c,
        '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\0'..='\u{1f}'
    )
}

fn reserved_component(value: &str, include_clock: bool) -> bool {
    let name = value
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    matches!(name.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (include_clock && name == "CLOCK$")
        || name
            .strip_prefix("COM")
            .or_else(|| name.strip_prefix("LPT"))
            .is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
}

pub fn safe_folder_name(value: &str, fallback: &str) -> String {
    let trimmed = python_trim(value);
    let raw = if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    };
    let mut clean: String = raw
        .chars()
        .map(|c| if invalid_component_char(c) { '_' } else { c })
        .collect();
    clean.truncate(clean.trim_end_matches([' ', '.']).len());
    if clean.is_empty() {
        clean = fallback.to_owned();
    }
    if reserved_component(&clean, false) {
        clean.insert(0, '_');
    }
    if let Some((end, _)) = clean.char_indices().nth(70) {
        clean.truncate(end);
    }
    clean.truncate(clean.trim_end_matches([' ', '.']).len());
    if clean != raw {
        let digest = format!("{:x}", Sha256::digest(raw.as_bytes()));
        clean.push('_');
        clean.push_str(&digest[..8]);
    }
    clean
}

pub fn safe_import_folder_group(value: &str) -> String {
    if !value.is_empty()
        && value.chars().count() <= 120
        && !value.ends_with([' ', '.'])
        && !value.chars().any(invalid_component_char)
        && !reserved_component(value, true)
    {
        value.to_owned()
    } else {
        safe_folder_name(value, "导入文件夹")
    }
}

pub fn output_group(mark_name: &str, import_folder: Option<&str>, category: &str) -> PathBuf {
    let mut group = PathBuf::from("批量添加水印").join(safe_folder_name(mark_name, "水印"));
    if let Some(folder) = import_folder.filter(|v| !v.is_empty()) {
        group.push(safe_import_folder_group(folder));
    }
    if !python_trim(category).is_empty() {
        group.push(safe_folder_name(category, "未分类"));
    }
    group
}

pub fn validate_name(value: &str) -> Result<&str> {
    let clean = python_trim(value);
    if clean.is_empty() || clean.chars().count() > 80 {
        return Err(Error::Invalid("名称请填写 1–80 个字符。"));
    }
    Ok(clean)
}

/// Choose the same display name suffix used when importing colliding assets.
pub fn available_asset_name(
    value: &str,
    existing: impl IntoIterator<Item = impl AsRef<str>>,
) -> Result<String> {
    let title = validate_name(value)?;
    let used: HashSet<String> = existing
        .into_iter()
        .map(|name| name.as_ref().case_fold().collect())
        .collect();
    let base: String = title.chars().take(70).collect();
    let mut candidate = title.to_owned();
    for attempt in 2.. {
        if !used.contains(&candidate.case_fold().collect::<String>()) {
            return Ok(candidate);
        }
        candidate = format!("{base} ({attempt})");
    }
    unreachable!()
}

#[derive(Debug, Clone)]
pub struct BatchSource {
    pub entry: Entry,
    pub import_folder_group: Option<String>,
    pub category: String,
}

#[derive(Debug, Clone)]
pub struct BatchMark {
    pub id: String,
    pub name: String,
    pub settings: Settings,
}

/// App state owns this catalog, including its built-in record.
#[derive(Debug, Clone)]
pub struct Asset {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
}

/// Freeze asset names and paths, retaining selection order. Repeated IDs in the
/// shared-settings mode are deduplicated; duplicate independent configs are errors.
pub enum Selection<'a> {
    Shared {
        ids: &'a [String],
        settings: &'a Settings,
    },
    Independent(&'a [(String, Settings)]),
}

pub fn resolve_selection(selection: Selection<'_>, assets: &[Asset]) -> Result<Vec<BatchMark>> {
    let (pairs, independent): (Vec<(&String, &Settings)>, _) = match selection {
        Selection::Shared { ids, settings } => {
            (ids.iter().map(|id| (id, settings)).collect(), false)
        }
        Selection::Independent(configs) => (
            configs
                .iter()
                .map(|(id, settings)| (id, settings))
                .collect(),
            true,
        ),
    };
    if pairs.is_empty() {
        return Err(Error::Invalid("请至少选择一个水印。"));
    }
    let mut seen = HashSet::new();
    let mut resolved = Vec::new();
    for (id, settings) in pairs {
        if id.is_empty() {
            return Err(Error::Invalid("每套水印参数都必须选择素材库中的水印。"));
        }
        if !seen.insert(id) {
            if independent {
                return Err(Error::Invalid(
                    "同一个水印只能选择一次，请合并该水印的参数。",
                ));
            }
            continue;
        }
        if settings.kind != "图片水印" {
            return Err(Error::Invalid("分别导出多个水印仅支持素材库中的图片水印。"));
        }
        let asset = assets
            .iter()
            .find(|asset| asset.id == *id)
            .ok_or(Error::Invalid("选中的水印素材不存在，请重新选择。"))?;
        let mut settings = settings.clone();
        settings.image_path.clone_from(&asset.path);
        settings.validate()?;
        resolved.push(BatchMark {
            id: id.clone(),
            name: asset.name.clone(),
            settings,
        });
    }
    Ok(resolved)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Pair {
    pub source: PathBuf,
    pub watermark_id: String,
}
