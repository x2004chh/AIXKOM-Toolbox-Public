use std::path::PathBuf;

use crate::{Error, Result};

const UNSUPPORTED: Error = Error::Invalid("仅支持 JPG、PNG 和 WebP 静态图片。");

#[derive(Debug, Clone)]
pub struct Entry {
    pub path: PathBuf,
    pub relative_dir: PathBuf,
}

/// Output extension includes the leading dot. Input suffix is matched case-insensitively.
pub fn output_suffix(input_suffix: &str, output_format: &str) -> Result<&'static str> {
    let input = match input_suffix.to_ascii_lowercase().as_str() {
        ".jpg" => ".jpg",
        ".jpeg" => ".jpeg",
        ".png" => ".png",
        ".webp" => ".webp",
        _ => return Err(UNSUPPORTED),
    };
    match output_format {
        "保持原格式" => Ok(input),
        "统一为 JPG" => Ok(".jpg"),
        "统一为 PNG" | "无损 PNG（原尺寸）" => Ok(".png"),
        _ => Err(Error::Invalid("导出格式无效。")),
    }
}

/// Generate the candidate filename for the given publication attempt (one-based).
pub fn destination_name(stem: &str, suffix: &str, attempt: u32) -> Result<String> {
    if !(1..1_000_000).contains(&attempt) {
        return Err(Error::NameExhausted);
    }
    let extra = if attempt == 1 {
        String::new()
    } else {
        format!("_{attempt}")
    };
    Ok(format!("{stem}_水印{extra}{suffix}"))
}
