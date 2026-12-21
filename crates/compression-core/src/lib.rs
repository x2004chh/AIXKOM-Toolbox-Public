#![forbid(unsafe_code)]

mod copy;
pub use copy::{copy_size, fit, scaled};
use serde::Deserialize;

#[derive(Deserialize)]
pub struct Catalog {
    pub platforms: Vec<Platform>,
}

#[derive(Deserialize)]
pub struct Platform {
    pub code: String,
    pub name: String,
    pub rules: Vec<Rule>,
}

#[derive(Deserialize)]
pub struct Rule {
    pub folder_name: String,
    pub image_type: String,
    #[serde(deserialize_with = "dimension")]
    pub width: u32,
    #[serde(deserialize_with = "dimension")]
    pub height: u32,
    pub max_file_kb: Option<u32>,
    #[serde(default)]
    pub min_source_width: u32,
    #[serde(default)]
    pub min_source_height: u32,
    #[serde(default)]
    #[serde(deserialize_with = "flag")]
    pub use_subject_detection: bool,
    #[serde(default)]
    #[serde(deserialize_with = "flag")]
    pub preserve_full_body: bool,
    #[serde(default)]
    #[serde(deserialize_with = "flag")]
    pub preserve_garment_shape: bool,
}

fn dimension<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    let n = value
        .as_i64()
        .and_then(|x| i32::try_from(x).ok())
        .or_else(|| value.as_str()?.trim().parse().ok());
    n.filter(|&x| x > 0)
        .map(|x| x as u32)
        .ok_or_else(|| serde::de::Error::custom("invalid rule dimensions"))
}

fn flag<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_bool().unwrap_or_else(|| {
        value
            .as_str()
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("true"))
    }))
}

impl Rule {
    pub fn stable_key(&self, code: &str) -> String {
        format!("{code}|{}|{}", self.image_type, self.folder_name)
    }

    pub fn matches(&self, code: &str, key: &str) -> bool {
        self.stable_key(code) == key
            || format!(
                "{code}:{}:{}:{}x{}",
                self.image_type, self.folder_name, self.width, self.height
            ) == key
    }
}

pub fn classify(path: &str, width: i64, height: i64) -> &'static str {
    let file = path.rsplit(['/', '\\']).next().unwrap_or("");
    let stem = file
        .rsplit_once('.')
        .map_or(file, |(s, _)| s)
        .to_lowercase();
    for (kind, keywords) in [
        ("白底图", &["白底", "white"][..]),
        ("SKU图", &["sku", "属性", "颜色", "色卡", "尺码", "规格"]),
        (
            "材质细节图",
            &["细节", "detail", "fabric", "材质", "面料", "走线"],
        ),
        ("使用指南图", &["使用", "指南", "洗护", "说明", "guide"]),
        ("搜索推荐图", &["搜索", "推荐", "feed", "封面"]),
        ("详情图", &["详情", "介绍"]),
        ("宝贝长图", &["长图", "long"]),
        ("3比4导购图", &["导购", "上身", "模特", "look", "穿搭"]),
    ] {
        if keywords.iter().any(|word| stem.contains(word)) {
            return kind;
        }
    }
    let ratio = if height == 0 {
        1.0
    } else {
        width as f64 / height as f64
    };
    match ratio {
        0.95..=1.05 => "1比1主图",
        0.72..=0.78 => "3比4主图",
        0.64..=0.69 => "宝贝长图",
        r if r < 0.72 => "3比4导购图",
        _ => "详情图",
    }
}

/// No limit is represented by None. Platform variants always respect their rule cap.
pub fn target_bytes(
    mode: &str,
    original: u64,
    percent: f64,
    manual_kb: u32,
    rule_kb: Option<u32>,
    copy: bool,
) -> Option<u64> {
    let kb = |value: u32| (value > 0).then_some(u64::from(value) * 1024);
    let cap = rule_kb.and_then(kb);
    let manual = kb(manual_kb);
    let requested = match mode {
        "percent" => Some(((original as f64 * percent / 100.).floor() as u64).max(1)),
        "kb" => manual,
        _ if copy => manual,
        _ => None,
    };
    match (copy, requested, cap) {
        (false, Some(a), Some(b)) => Some(a.min(b)),
        _ => requested.or(cap),
    }
}

pub type Size = (u32, u32);
pub type Rect = (u32, u32, u32, u32);

pub fn compliant(
    bytes: u64,
    limit: Option<u64>,
    output: Size,
    expected: Size,
    minimum: Size,
    copy: bool,
) -> bool {
    limit.is_none_or(|n| n == 0 || bytes <= n)
        && output == expected
        && (copy || (output.0 >= minimum.0 && output.1 >= minimum.1))
}

/// Return the source rectangle after applying a reference aspect ratio and anchor.
pub fn unified_crop((w, h): Size, ratio: f64, anchor: &str) -> Rect {
    let aspect = f64::from(w) / f64::from(h);
    if !(ratio > 0. && ratio.is_finite()) || (aspect - ratio).abs() < 0.015 || w == 0 || h == 0 {
        return (0, 0, w, h);
    }
    let (cw, ch) = if aspect > ratio {
        (
            (f64::from(h) * ratio)
                .round_ties_even()
                .clamp(1., f64::from(w)) as u32,
            h,
        )
    } else {
        (
            w,
            (f64::from(w) / ratio)
                .round_ties_even()
                .clamp(1., f64::from(h)) as u32,
        )
    };
    let x = match anchor {
        "center_left" | "top_left" | "bottom_left" => 0,
        "center_right" | "top_right" | "bottom_right" => w - cw,
        _ => (w - cw) / 2,
    };
    let y = match anchor {
        "top_center" | "top_left" | "top_right" => 0,
        "bottom_center" | "bottom_left" | "bottom_right" => h - ch,
        _ => (h - ch) / 2,
    };
    (x, y, cw, ch)
}

/// Transitional input from the legacy analyzer in oriented source coordinates.
pub fn safe_crop(
    (w, h): Size,
    target: Size,
    subject: Rect,
    face_height: u32,
    full_body: bool,
    garment: bool,
) -> Rect {
    if w == 0 || h == 0 || target.0 == 0 || target.1 == 0 {
        return (0, 0, w, h);
    }
    let (x, y, sw, sh) = subject;
    let (x, y, sw, sh) = if sw == 0 || sh == 0 {
        (0, 0, w, h)
    } else {
        let (x, y) = (x.min(w - 1), y.min(h - 1));
        (x, y, sw.min(w - x), sh.min(h - y))
    };
    let mx = (f64::from(sw) * if garment { 0.18 } else { 0.12 }) as u32;
    let my = ((f64::from(sh) * if full_body { 0.20 } else { 0.12 }) as u32)
        .max((f64::from(face_height) * 1.4) as u32);
    let (left, top) = (x.saturating_sub(mx), y.saturating_sub(my));
    let (mut cw, mut ch) = (
        (x + sw).saturating_add(mx).min(w) - left,
        (y + sh).saturating_add(my).min(h) - top,
    );
    let (cx, cy) = (
        f64::from(left) + f64::from(cw) / 2.,
        f64::from(top) + f64::from(ch) / 2.,
    );
    let aspect = f64::from(target.0) / f64::from(target.1);
    if f64::from(cw) / f64::from(ch) > aspect {
        ch = ((f64::from(cw) / aspect) as u32).max(1);
    } else {
        cw = ((f64::from(ch) * aspect) as u32).max(1);
    }
    if full_body {
        ch = ch.max((f64::from(sh) * 1.08) as u32).min(h);
    }
    if garment {
        cw = cw.max((f64::from(sw) * 1.08) as u32).min(w);
    }
    let offset = |center: f64, length: u32, bound: u32| {
        (center - f64::from(length) / 2.)
            .round_ties_even()
            .clamp(0., f64::from(bound.saturating_sub(length))) as u32
    };
    (offset(cx, cw, w), offset(cy, ch, h), cw.min(w), ch.min(h))
}
