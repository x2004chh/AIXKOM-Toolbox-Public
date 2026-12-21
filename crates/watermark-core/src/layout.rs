use crate::{Error, Result, Settings};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i64,
    pub y: i64,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
    pub unrotated_width: u32,
    pub unrotated_height: u32,
    pub mark: Rect,
}

/// Proportional size before rotation. A supplied height independently stretches the mark.
pub fn watermark_dimensions(
    canvas: (u32, u32),
    base: (u32, u32),
    settings: &Settings,
) -> Result<(u32, u32)> {
    let (width, height) = (f64::from(canvas.0), f64::from(canvas.1));
    if canvas.0 == 0 || canvas.1 == 0 || base.0 == 0 || base.1 == 0 {
        return Err(Error::Invalid("图片尺寸无效。"));
    }
    let percentage = |value: f64| {
        if value.is_nan() {
            100.0
        } else {
            value.clamp(0.1, 100.0)
        }
    };
    let mw = (width * percentage(settings.width_percent) / 100.0)
        .round_ties_even()
        .max(1.0);
    let mh = settings
        .height_percent
        .map_or(f64::from(base.1) * mw / f64::from(base.0), |value| {
            height * percentage(value) / 100.0
        })
        .round_ties_even()
        .max(1.0);
    if mh > 8.0 * width.max(height) || mh > f64::from(u32::MAX) {
        return Err(Error::Invalid("水印图片过于狭长，请先裁切素材。"));
    }
    Ok((mw as u32, mh as u32))
}

pub(crate) fn is_position(value: &str) -> bool {
    matches!(
        value,
        "左上" | "上中" | "右上" | "左中" | "居中" | "右中" | "左下" | "下中" | "右下" | "自由"
    )
}

/// Inverse transform for sampling the rotated image. Positive angles are clockwise.
#[doc(hidden)]
pub fn rotation_matrix(angle: i32) -> (f64, f64) {
    let radians = f64::from(angle.clamp(-90, 90)).to_radians();
    let precision = 1e15;
    (
        (radians.cos() * precision).round() / precision,
        (radians.sin() * precision).round() / precision,
    )
}

fn rotated_dimensions((width, height): (u32, u32), angle: i32) -> Result<(u32, u32)> {
    match angle.clamp(-90, 90) {
        0 => return Ok((width, height)),
        -90 | 90 => return Ok((height, width)),
        _ => {}
    }
    let (c, s) = rotation_matrix(angle);
    let (w, h) = (f64::from(width), f64::from(height));
    let (cx, cy) = (w / 2.0, h / 2.0);
    let (tx, ty) = (c * -cx + s * -cy + cx, -s * -cx + c * -cy + cy);
    let axis = |values: [f64; 4]| {
        values.into_iter().fold(f64::NEG_INFINITY, f64::max).ceil()
            - values.into_iter().fold(f64::INFINITY, f64::min).floor()
    };
    let rw = axis([tx, c * w + tx, c * w + s * h + tx, s * h + tx]);
    let rh = axis([ty, -s * w + ty, -s * w + c * h + ty, c * h + ty]);
    if rw.max(rh) > f64::from(u32::MAX) {
        return Err(Error::Invalid("图片尺寸无效。"));
    }
    Ok((rw as u32, rh as u32))
}

/// Compute proportional size and the signed pixel rectangle shared by preview and export.
pub fn watermark_layout(
    canvas: (u32, u32),
    base: (u32, u32),
    settings: &Settings,
) -> Result<Layout> {
    let (unrotated_width, unrotated_height) = watermark_dimensions(canvas, base, settings)?;
    let (width, height) = rotated_dimensions((unrotated_width, unrotated_height), settings.angle)?;
    let (w, h) = (i64::from(canvas.0), i64::from(canvas.1));
    let (dx, dy) = (w - i64::from(width), h - i64::from(height));
    let inset = (w.min(h) as f64 * f64::from(settings.margin.clamp(0, 25)) / 100.0)
        .round_ties_even() as i64;
    let (cx, cy) = (dx.div_euclid(2), dy.div_euclid(2));
    let free_axis = |size: i64, mark: u32, left: i64, percent: f64| {
        if !percent.is_finite() {
            return Err(Error::Invalid("水印坐标必须在 0–100% 之间。"));
        }
        Ok(if left >= 0 {
            (size as f64 * percent / 100.0 - f64::from(mark) / 2.0)
                .round_ties_even()
                .clamp(0.0, left as f64) as i64
        } else {
            left.div_euclid(2)
        })
    };
    let (x, y) = match settings.position.as_str() {
        "自由" => (
            free_axis(w, width, dx, settings.x_percent)?,
            free_axis(h, height, dy, settings.y_percent)?,
        ),
        "左上" => (inset, inset),
        "上中" => (cx, inset),
        "右上" => (dx - inset, inset),
        "左中" => (inset, cy),
        "居中" => (cx, cy),
        "右中" => (dx - inset, cy),
        "左下" => (inset, dy - inset),
        "下中" => (cx, dy - inset),
        _ => (dx - inset, dy - inset),
    };
    Ok(Layout {
        unrotated_width,
        unrotated_height,
        mark: Rect {
            x,
            y,
            width,
            height,
        },
    })
}

/// Enumerate rectangles in drawing order, including tiles clipped by the four image edges.
pub fn placements(canvas: (u32, u32), layout: Layout, tiled: bool) -> impl Iterator<Item = Rect> {
    let mark = layout.mark;
    let w = f64::from(canvas.0);
    let (mw, mh) = (i64::from(mark.width), i64::from(mark.height));
    let tiles = move || {
        let x_step = (mw + (w * 0.06).max(mw as f64 * 0.22).round_ties_even() as i64).max(1);
        let y_step = (mh + (w * 0.12).round_ties_even() as i64)
            .max((w * 0.19).round_ties_even() as i64)
            .max(1);
        ((-mh).div_euclid(2)..i64::from(canvas.1))
            .step_by(y_step as usize)
            .enumerate()
            .flat_map(move |(row, y)| {
                let offset = if row % 2 == 0 { 0 } else { x_step / 2 };
                (((-mw).div_euclid(2) + offset)..i64::from(canvas.0))
                    .step_by(x_step as usize)
                    .map(move |x| Rect { x, y, ..mark })
            })
    };
    (!tiled)
        .then_some(mark)
        .into_iter()
        .chain(tiled.then(tiles).into_iter().flatten())
}
