use crate::{Error, Item, Request, WorkRule};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

fn reserved(s: &str) -> bool {
    let upper = s
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$")
        || upper
            .strip_prefix("COM")
            .or_else(|| upper.strip_prefix("LPT"))
            .is_some_and(|n| n.chars().count() == 1 && "123456789¹²³".contains(n))
}
fn invalid(c: char) -> bool {
    c < ' ' || r#"\/:"*?<>|"#.contains(c)
}
fn segment(s: &str, default: &str) -> String {
    let clean = s.replace(invalid, "_");
    let trimmed = clean.trim().trim_end_matches(['.', ' ']);
    let mut name = if trimmed.is_empty() {
        default.to_owned()
    } else {
        trimmed.to_owned()
    };
    if reserved(&name) {
        name.insert(0, '_');
    }
    name = name.chars().take(80).collect();
    if name != s && !s.trim().is_empty() {
        name.push('_');
        name.push_str(&format!("{:x}", Sha256::digest(s.as_bytes()))[..8]);
    }
    name
}
fn safe_dir(root: &Path, parts: &[String]) -> Result<PathBuf, Error> {
    fs::create_dir_all(root)?;
    let mut dir = root.to_path_buf();
    for p in parts {
        if p.is_empty()
            || p == "."
            || p == ".."
            || p.ends_with([' ', '.'])
            || p.chars().any(invalid)
            || reserved(p)
            || p.encode_utf16().count() > 120
        {
            return Err("分类目录名称无效。".into());
        }
        dir.push(p);
        match fs::create_dir(&dir) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        };
        let meta = fs::symlink_metadata(&dir)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err("分类目录不能指向目录链接。".into());
            }
        }
        if !meta.is_dir() || meta.is_symlink() {
            return Err("分类目录无效。".into());
        }
    }
    Ok(dir)
}
fn ratio((mut a, mut b): (u32, u32)) -> String {
    let (w, h) = (a, b);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    format!("{}比{}", w / a, h / a)
}
pub fn commit(
    job: &Request,
    item: &Item,
    r: &WorkRule,
    copy: bool,
    img: &crate::render::Encoded,
    cancel: &dyn Fn() -> bool,
) -> Result<PathBuf, Error> {
    commit_variant(job, item, r, copy, img, cancel, "without")
}

pub(super) fn commit_variant(
    job: &Request,
    item: &Item,
    r: &WorkRule,
    copy: bool,
    img: &crate::render::Encoded,
    cancel: &dyn Fn() -> bool,
    variant: &str,
) -> Result<PathBuf, Error> {
    let stem = item
        .path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("图片");
    let sku = segment(&item.sku, "商品");
    let ext = r.ext();
    let commerce = job.settings.output_layout == "commerce_v12";
    let group = if commerce {
        let name = format!("{}{}", r.rule.image_type, r.rule.folder_name);
        let mut folder = if name.contains("详情") {
            "详情图".to_owned()
        } else {
            ratio((r.rule.width, r.rule.height))
                + if name.contains("白底") {
                    "白底图"
                } else if name.contains("导购") {
                    "导购图"
                } else {
                    ""
                }
        };
        if copy {
            if job.settings.output_mode == "both" {
                folder.push_str("-压缩副本")
            } else if job.settings.width > 0
                || job.settings.height > 0
                || job.settings.unify_ratio > 0.
            {
                folder = ratio(img.expected)
            } else {
                folder = "原尺寸".into()
            }
        }
        vec![
            "商品图压缩".into(),
            segment(
                job.watermark["watermark_name"].as_str().unwrap_or("AIXKOM"),
                "AIXKOM",
            ),
            if variant == "with" {
                "有水印"
            } else {
                "无水印"
            }
            .into(),
            sku.clone(),
            folder,
        ]
    } else {
        let mut parts = Vec::new();
        if !item.output_group.is_empty() {
            parts.extend(item.output_group.split(['/', '\\']).map(String::from));
        }
        parts.extend([
            r.platform.clone(),
            sku.clone(),
            format!(
                "{}{}",
                r.rule.folder_name,
                if copy { "-只压缩" } else { "" }
            ),
        ]);
        parts
    };
    let preview = job.operation == "preview";
    let dir = if preview {
        let parent = job.preview_path.parent().ok_or("预览路径无效。")?;
        fs::create_dir_all(parent)?;
        parent.to_owned()
    } else {
        safe_dir(&job.output_dir, &group)?
    };
    let mut file = NamedTempFile::new_in(&dir)?;
    file.write_all(&img.data)?;
    file.flush()?;
    if preview {
        let path = job.preview_path.with_extension(ext);
        if fs::canonicalize(&path).is_ok_and(|destination| {
            fs::canonicalize(&item.path).is_ok_and(|source| source == destination)
        }) {
            return Err("输出文件不能与原图相同。".into());
        }
        if cancel() {
            return Err("已取消".into());
        }
        file.persist(&path).map_err(|e| e.error)?;
        return Ok(path);
    }

    let start = r.raw["start_index"].as_u64().unwrap_or(1);
    for i in start..start.saturating_add(1_000_000) {
        if cancel() {
            return Err("已取消".into());
        }
        let path = if commerce {
            dir.join(format!("{}_{i:02}.{ext}", segment(stem, "图片")))
        } else {
            let template = r.text("naming_template", "{sku}_{folder}_{index:02d}.{ext}");
            let name = template
                .replace("{sku}", &sku)
                .replace("{folder}", group.last().ok_or("缺少目录")?)
                .replace("{index:02d}", &format!("{i:02}"))
                .replace("{index}", &i.to_string())
                .replace("{ext}", ext);
            dir.join(segment(&name, "图片"))
        };
        if path.exists() {
            continue;
        }
        match file.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => file = e.file,
            Err(e) => return Err(e.error.into()),
        }
    }
    Err("同名结果过多，请选择新的输出位置。".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::Encoded;
    use serde_json::json;

    #[test]
    fn cancellation_after_staging_removes_temporary_file() {
        let root = tempfile::tempdir().unwrap();
        let preview = root.path().join("preview.png");
        let job = Request {
            operation: "preview".into(),
            preview_path: preview.clone(),
            ..Request::default()
        };
        let item = Item {
            path: root.path().join("source.png"),
            ..Item::default()
        };
        let raw = json!({"width":32,"height":32,"image_type":"Main","folder_name":"main","output_format":"png"});
        let rule = WorkRule {
            rule: serde_json::from_value(raw.clone()).unwrap(),
            raw,
            platform: "Shop".into(),
            key: "shop|Main|main".into(),
        };
        let img = Encoded {
            data: vec![42; 4096],
            size: (32, 32),
            expected: (32, 32),
            warnings: vec![],
        };
        let cancel = || {
            let files = fs::read_dir(root.path())
                .unwrap()
                .collect::<io::Result<Vec<_>>>()
                .unwrap();
            assert_eq!(files.len(), 1);
            assert_eq!(fs::read(files[0].path()).unwrap(), img.data);
            assert!(!preview.exists());
            true
        };
        assert_eq!(
            commit(&job, &item, &rule, false, &img, &cancel)
                .unwrap_err()
                .to_string(),
            "已取消"
        );
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }
}
