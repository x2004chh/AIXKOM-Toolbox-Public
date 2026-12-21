use crate::{Error, Setting, WorkRule};
use aixkom_compression_core::{Size, copy_size, fit, safe_crop, scaled, unified_crop};
use image::{
    DynamicImage, GenericImageView, ImageDecoder, ImageReader, Rgba, RgbaImage,
    codecs::jpeg::JpegEncoder,
    imageops::{self, FilterType},
};
use std::{io::Cursor, path::Path};

pub struct Encoded {
    pub data: Vec<u8>,
    pub size: Size,
    pub expected: Size,
    pub warnings: Vec<String>,
}
const FILTER: FilterType = FilterType::CatmullRom;
pub fn load(path: &Path) -> Result<DynamicImage, Error> {
    if !path.is_file() {
        return Err("图片文件不存在。".into());
    }
    let mut decoder = ImageReader::open(path)?
        .with_guessed_format()?
        .into_decoder()?;
    let (w, h) = decoder.dimensions();
    check_size((w, h))?;
    let orientation = decoder.orientation()?;
    let mut img = DynamicImage::from_decoder(decoder)?;
    img.apply_orientation(orientation);
    Ok(img)
}
fn check_size((w, h): Size) -> Result<(), Error> {
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 100_000_000 {
        return Err("图片尺寸无效或超过 1 亿像素。".into());
    }
    Ok(())
}

pub struct Geometry<'a> {
    pub mode: &'a str,
}
pub fn render(
    img: &DynamicImage,
    r: &WorkRule,
    s: &Setting,
    g: Geometry<'_>,
    copy: bool,
    limit: Option<u64>,
    cancel: &dyn Fn() -> bool,
) -> Result<Encoded, Error> {
    render_transformed(img, r, s, g, copy, limit, cancel, None)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_transformed(
    img: &DynamicImage,
    r: &WorkRule,
    s: &Setting,
    g: Geometry<'_>,
    copy: bool,
    limit: Option<u64>,
    cancel: &dyn Fn() -> bool,
    transform: Option<&crate::CanvasTransform<'_>>,
) -> Result<Encoded, Error> {
    let (x, y, w, h) = unified_crop(img.dimensions(), s.unify_ratio, &s.anchor);
    let src = img.crop_imm(x, y, w, h);
    let mut warnings = Vec::new();
    if (w, h) != img.dimensions() {
        let region = match s.anchor.as_str() {
            "top_center" => "顶部居中",
            "bottom_center" => "底部居中",
            "center_left" => "中部居左",
            "center_right" => "中部居右",
            "top_left" => "左上区域",
            "top_right" => "右上区域",
            "bottom_left" => "左下区域",
            "bottom_right" => "右下区域",
            _ => "中部居中",
        };
        let axis = if w != img.width() {
            "左右裁切"
        } else {
            "上下裁切"
        };
        warnings.push(format!(
            "已按参考图比例裁剪，裁剪区域：{region}，本次为{axis}"
        ));
    }
    let mut bounds = (r.rule.width, r.rule.height);
    if s.unify_ratio > 0.
        && matches!(
            r.rule.image_type.as_str(),
            "详情图" | "材质细节图" | "使用指南图"
        )
    {
        bounds = scaled((w, h), fit((w, h), bounds));
    }
    let expected = if copy {
        copy_size(
            (w, h),
            bounds,
            (r.rule.min_source_width, r.rule.min_source_height),
            (s.width, s.height),
            &mut warnings,
        )?
    } else {
        bounds
    };
    check_size(expected)?;
    let (tw, th) = expected;
    let target = f64::from(tw) / f64::from(th);
    let delta = (target - f64::from(w) / f64::from(h)).abs();
    let normalized_mode = g.mode.trim().to_ascii_lowercase();
    let mode = match normalized_mode.as_str() {
        "contain" | "white_bg" | "padding" => "padding",
        "safe_crop" => "safe",
        "center_crop" => "center",
        _ if (target - 1.).abs() < 0.015
            || (target - 0.75).abs() < 0.015
            || delta < 0.015
            || (r.text("fit_mode", "contain") == "contain"
                && r.flag("prefer_padding", true)
                && target > f64::from(w) / f64::from(h)) =>
        {
            "padding"
        }
        _ => "center",
    };
    let mut region = (0, 0, tw, th);
    let canvas = if copy || (mode == "padding" && delta < 0.015) {
        src.resize_exact(tw, th, FILTER)
    } else if mode == "safe" {
        let (cx, cy, cw, ch) = safe_crop(
            (w, h),
            expected,
            (0, 0, w, h),
            0,
            r.rule.preserve_full_body,
            r.rule.preserve_garment_shape,
        );
        src.crop_imm(cx, cy, cw, ch).resize_exact(tw, th, FILTER)
    } else if mode == "center" {
        src.resize_to_fill(tw, th, FILTER)
    } else {
        let (cw, ch) = scaled((w, h), fit((w, h), expected));
        let content = src.resize_exact(cw, ch, FILTER).into_rgba8();
        let ox = (tw - cw) / 2;
        let oy = (th - ch) / 2;
        region = (ox, oy, cw, ch);
        let force_white = (target - 1.).abs() < 0.02
            || (target - 0.75).abs() < 0.03
            || r.flag("require_white_bg", false);
        let padding = match s.padding.as_str() {
            "auto" | "" => r.text("padding_strategy", "solid"),
            p => p,
        };
        let mut bg = if !force_white && matches!(padding, "blur" | "blurred_extend") {
            let mut blurred = src.resize_to_fill(tw, th, FILTER).blur(24.).to_rgba8();
            for p in blurred.pixels_mut() {
                for c in &mut p.0[..3] {
                    *c = ((u16::from(*c) * 209 + 255 * 46) / 255) as u8;
                }
            }
            blurred
        } else if !force_white && matches!(padding, "mirror" | "mirror_extend") {
            let reflect = |v: i64, n: u32| {
                if n == 1 {
                    return 0;
                }
                let end = i64::from(n) - 1;
                let v = v.rem_euclid(2 * end);
                v.min(2 * end - v) as u32
            };
            RgbaImage::from_fn(tw, th, |x, y| {
                *content.get_pixel(
                    reflect(i64::from(x) - i64::from(ox), cw),
                    reflect(i64::from(y) - i64::from(oy), ch),
                )
            })
        } else {
            RgbaImage::from_pixel(tw, th, Rgba([255; 4]))
        };
        imageops::overlay(&mut bg, &content, i64::from(ox), i64::from(oy));
        DynamicImage::ImageRgba8(bg)
    };
    let canvas = if let Some(transform) = transform {
        if cancel() {
            return Err("已取消".into());
        }
        let mut pixels = canvas.into_rgba8();
        let (x, y, w, h) = region;
        if region == (0, 0, tw, th) {
            transform(&mut pixels)?;
        } else {
            let mut photo = imageops::crop_imm(&pixels, x, y, w, h).to_image();
            transform(&mut photo)?;
            imageops::replace(&mut pixels, &photo, i64::from(x), i64::from(y));
        }
        DynamicImage::ImageRgba8(pixels)
    } else {
        canvas
    };
    let mut flattened = RgbaImage::from_pixel(tw, th, Rgba([255; 4]));
    imageops::overlay(&mut flattened, &canvas, 0, 0);
    let canvas = if r.flag("require_white_bg", false) || r.ext() == "jpg" {
        DynamicImage::ImageRgba8(flattened)
    } else {
        canvas
    };
    if r.ext() == "png" {
        let mut out = Cursor::new(Vec::new());
        canvas.write_to(&mut out, image::ImageFormat::Png)?;
        return Ok(Encoded {
            data: out.into_inner(),
            size: expected,
            expected,
            warnings,
        });
    }
    let quality = |i: usize, default: u8| {
        r.raw["quality_range"]
            .get(i)
            .and_then(|v| v.as_u64())
            .map_or(default, |n| n.clamp(1, 100) as u8)
    };
    let high = quality(1, 95);
    let low = quality(0, 78).saturating_sub(18).max(55).min(high);
    let mut data = Vec::new();
    let mut size = expected;
    let mut last_quality = high;
    'encode: for &scale in if copy {
        &[1.][..]
    } else {
        &[
            1., 0.99, 0.975, 0.96, 0.945, 0.93, 0.915, 0.9, 0.875, 0.85, 0.825, 0.8, 0.775, 0.75,
            0.72, 0.7, 0.68,
        ]
    } {
        size = (
            ((f64::from(tw) * scale) as u32).max(1),
            ((f64::from(th) * scale) as u32).max(1),
        );
        let pixels = if size == expected {
            canvas.to_rgb8()
        } else {
            canvas.resize_exact(size.0, size.1, FILTER).into_rgb8()
        };
        for q in (low..=high).rev().step_by(2) {
            if cancel() {
                return Err("已取消".into());
            }
            last_quality = q;
            data.clear();
            JpegEncoder::new_with_quality(&mut data, q).encode_image(&pixels)?;
            if limit.is_none_or(|n| data.len() as u64 <= n) {
                break 'encode;
            }
        }
    }
    if size != expected {
        warnings.push("为满足平台上限已轻微缩小尺寸".into());
    }
    if last_quality < high {
        warnings.push("已按平台大小上限自动压缩到接近安全范围".into());
    }
    Ok(Encoded {
        data,
        size,
        expected,
        warnings,
    })
}
