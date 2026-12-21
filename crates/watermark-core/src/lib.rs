//! Layout, settings, and naming primitives shared by the product and migration probe.
#![forbid(unsafe_code)]

mod batch;
mod files;
mod layout;

pub use batch::*;
pub use files::*;
pub use layout::*;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("{field} 超出允许范围。")]
    Range { field: &'static str },
    #[error("{operation} ({path}): {source}")]
    Io {
        operation: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("图像处理失败: {0}")]
    Image(#[from] image::ImageError),
    #[error("编码失败: {0}")]
    Encode(String),
    #[error("找不到中文水印字体，请检查系统中文字体。")]
    Font,
    #[error("同名导出文件过多，无法创建新文件。")]
    NameExhausted,
}

pub type Result<T> = std::result::Result<T, Error>;

/// The serialized values match the existing desktop settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub kind: String,
    pub image_path: PathBuf,
    pub text: String,
    pub color: String,
    pub remove_white: bool,
    pub trim: bool,
    pub width_percent: f64,
    pub height_percent: Option<f64>,
    pub opacity: i32,
    pub margin: i32,
    pub angle: i32,
    pub position: String,
    pub x_percent: f64,
    pub y_percent: f64,
    pub tiled: bool,
    pub output_format: String,
    pub jpeg_quality: i32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            kind: "图片水印".into(),
            image_path: PathBuf::new(),
            text: "AIXKOM".into(),
            color: "保持原色".into(),
            remove_white: false,
            trim: true,
            width_percent: 30.0,
            height_percent: None,
            opacity: 65,
            margin: 4,
            angle: 0,
            position: "右下".into(),
            x_percent: 50.0,
            y_percent: 50.0,
            tiled: false,
            output_format: "无损 PNG（原尺寸）".into(),
            jpeg_quality: 95,
        }
    }
}

impl Settings {
    /// Validate normalized settings at the application boundary, before batch writes.
    pub fn validate(&self) -> Result<()> {
        for (field, value, bounds) in [
            ("opacity", self.opacity, 1..=100),
            ("margin", self.margin, 0..=25),
            ("angle", self.angle, -90..=90),
            ("jpeg_quality", self.jpeg_quality, 60..=100),
        ] {
            if !bounds.contains(&value) {
                return Err(Error::Range { field });
            }
        }
        if [Some(self.width_percent), self.height_percent]
            .into_iter()
            .flatten()
            .any(|value| !(0.1..=100.0).contains(&value))
        {
            return Err(Error::Invalid("水印宽高占比必须在 0.1–100% 之间。"));
        }
        if [self.x_percent, self.y_percent]
            .into_iter()
            .any(|value| !(0.0..=100.0).contains(&value))
        {
            return Err(Error::Invalid("水印坐标必须在 0–100% 之间。"));
        }
        if !matches!(self.kind.as_str(), "图片水印" | "文字水印")
            || !matches!(self.color.as_str(), "保持原色" | "纯白" | "纯黑")
        {
            return Err(Error::Invalid("水印类型或颜色无效。"));
        }
        if !matches!(
            self.output_format.as_str(),
            "无损 PNG（原尺寸）" | "保持原格式" | "统一为 JPG" | "统一为 PNG"
        ) {
            return Err(Error::Invalid("水印导出格式无效。"));
        }
        if !layout::is_position(&self.position) {
            return Err(Error::Invalid("水印位置无效。"));
        }
        Ok(())
    }
}

#[doc(hidden)]
pub fn python_trim(value: &str) -> &str {
    value.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}
