use std::f64::consts::PI;

use image::{Rgba, RgbaImage, imageops};

use crate::{Error, Layout, Rect, Result, Settings, placements, rotation_matrix, watermark_layout};

const EMPTY: Error = Error::Invalid("水印完全透明，请检查素材或关闭‘去除白底’。");

fn alpha_bounds(mark: &RgbaImage) -> Option<(u32, u32, u32, u32)> {
    let (mut left, mut top) = mark.dimensions();
    let (mut right, mut bottom) = (0, 0);
    for (x, y, _) in mark.enumerate_pixels().filter(|(_, _, p)| p[3] != 0) {
        left = left.min(x);
        top = top.min(y);
        right = right.max(x + 1);
        bottom = bottom.max(y + 1);
    }
    (right > left).then(|| (left, top, right - left, bottom - top))
}

pub(crate) fn recolor(mark: &mut RgbaImage, color: &str) {
    let value = match color {
        "纯白" => 255,
        "纯黑" => 0,
        _ => return,
    };
    for pixel in mark.pixels_mut() {
        pixel.0[..3].fill(value);
    }
}

/// Prepare oriented image pixels for reuse with multiple sources.
pub fn prepare_image(mut mark: RgbaImage, settings: &Settings) -> Result<RgbaImage> {
    if settings.remove_white {
        for pixel in mark.pixels_mut() {
            let darkest = i32::from(pixel[0].min(pixel[1]).min(pixel[2]));
            let keep = ((250 - darkest) * 255 / 20).clamp(0, 255) as u16;
            pixel[3] = (u16::from(pixel[3]) * keep / 255) as u8;
        }
    }
    let (left, top, width, height) = alpha_bounds(&mark).ok_or(EMPTY)?;
    if settings.trim {
        mark = imageops::crop_imm(&mark, left, top, width, height).to_image();
    }
    recolor(&mut mark, &settings.color);
    Ok(mark)
}

fn div255(value: u32) -> u32 {
    (value + (value >> 8)) >> 8
}

fn premultiply(pixel: &mut Rgba<u8>) {
    let alpha = u32::from(pixel[3]);
    for channel in &mut pixel.0[..3] {
        *channel = div255(u32::from(*channel) * alpha + 128) as u8;
    }
}

fn unpremultiply(pixel: &mut Rgba<u8>) {
    let alpha = u32::from(pixel[3]);
    if alpha != 0 && alpha != 255 {
        for channel in &mut pixel.0[..3] {
            *channel = (u32::from(*channel) * 255 / alpha).min(255) as u8;
        }
    }
}

// Pillow quantizes each axis to signed 22-bit fixed-point weights and clamps between
// passes. Filtering straight RGBA or rounding only once produces different edges.
const WEIGHT_BITS: u32 = 22;

fn lanczos(x: f64) -> f64 {
    let sinc = |x: f64| {
        if x == 0.0 {
            1.0
        } else {
            (x * PI).sin() / (x * PI)
        }
    };
    if (-3.0..3.0).contains(&x) {
        sinc(x) * sinc(x / 3.0)
    } else {
        0.0
    }
}

fn weights(input: u32, output: u32) -> Vec<(u32, Vec<i32>)> {
    let scale = f64::from(input) / f64::from(output);
    let stretch = scale.max(1.0);
    let support = 3.0 * stretch;
    (0..output)
        .map(|p| {
            let center = (f64::from(p) + 0.5) * scale;
            let low = (center - support + 0.5).max(0.0) as u32;
            let high = (center + support + 0.5).min(f64::from(input)) as u32;
            let taps: Vec<_> = (low..high)
                .map(|i| lanczos((f64::from(i) - center + 0.5) * (1.0 / stretch)))
                .collect();
            let sum = taps.iter().sum::<f64>();
            let taps = taps
                .into_iter()
                .map(|weight| (weight / sum * f64::from(1 << WEIGHT_BITS)).round() as i32)
                .collect();
            (low, taps)
        })
        .collect()
}

fn resample_axis(image: &RgbaImage, output: u32, horizontal: bool) -> RgbaImage {
    let input = if horizontal {
        image.width()
    } else {
        image.height()
    };
    let taps = weights(input, output);
    let (w, h) = if horizontal {
        (output, image.height())
    } else {
        (image.width(), output)
    };
    RgbaImage::from_fn(w, h, |x, y| {
        let (start, weights) = &taps[if horizontal { x } else { y } as usize];
        let mut sum = [1 << (WEIGHT_BITS - 1); 4];
        for (index, &weight) in weights.iter().enumerate() {
            let axis = start + index as u32;
            let pixel = if horizontal {
                image.get_pixel(axis, y)
            } else {
                image.get_pixel(x, axis)
            };
            for (value, channel) in sum.iter_mut().zip(pixel.0) {
                *value += weight * i32::from(channel);
            }
        }
        Rgba(sum.map(|value| (value >> WEIGHT_BITS).clamp(0, 255) as u8))
    })
}

fn resize(mut image: RgbaImage, (width, height): (u32, u32)) -> RgbaImage {
    if image.dimensions() == (width, height) {
        return image;
    }
    image.pixels_mut().for_each(premultiply);
    // Pillow 13 takes the vertical pass first when it reduces the intermediate
    // height substantially. The per-pass quantization makes the order observable.
    let dw = i64::from(image.width()) - i64::from(width);
    let dh = i64::from(image.height()) - i64::from(height);
    let vertical_first = dh > 0 && dh > dw * 2;
    let axes = if vertical_first {
        [(dh, height, false), (dw, width, true)]
    } else {
        [(dw, width, true), (dh, height, false)]
    };
    for (delta, target, horizontal) in axes {
        if delta != 0 {
            image = resample_axis(&image, target, horizontal);
        }
    }
    image.pixels_mut().for_each(unpremultiply);
    image
}

fn cubic([a, b, c, d]: [f64; 4], t: f64) -> f64 {
    b + t * ((c - a) + t * (2.0 * (a - b) + c - d + t * (-a + b - c + d)))
}

fn bicubic(image: &RgbaImage, x: f64, y: f64) -> Rgba<u8> {
    let (w, h) = (i64::from(image.width()), i64::from(image.height()));
    if x < 0.0 || x >= w as f64 || y < 0.0 || y >= h as f64 {
        return Rgba([0; 4]);
    }
    let (x, y) = (x - 0.5, y - 0.5);
    let (ix, iy) = (x.floor(), y.floor());
    let horizontal = [0, 1, 2, 3].map(|i| (ix as i64 - 1 + i).clamp(0, w - 1) as u32);
    let vertical = [0, 1, 2, 3].map(|i| (iy as i64 - 1 + i).clamp(0, h - 1) as u32);
    Rgba([0, 1, 2, 3].map(|c| {
        let values = vertical.map(|v| {
            cubic(
                horizontal.map(|u| f64::from(image.get_pixel(u, v)[c])),
                x - ix,
            )
        });
        cubic(values, y - iy).clamp(0.0, 255.0) as u8
    }))
}

fn rotate(mut image: RgbaImage, angle: i32, target: Rect) -> RgbaImage {
    match angle.clamp(-90, 90) {
        0 => return image,
        90 => return imageops::rotate90(&image),
        -90 => return imageops::rotate270(&image),
        _ => {}
    }
    image.pixels_mut().for_each(premultiply);
    let (c, s) = rotation_matrix(angle);
    let (w, h) = (f64::from(image.width()), f64::from(image.height()));
    let (rw, rh) = (f64::from(target.width), f64::from(target.height));
    let (cx, cy) = (w / 2.0, h / 2.0);
    let (dx, dy) = ((w - rw) / 2.0, (h - rh) / 2.0);
    let tx = c * dx + s * dy + (c * -cx + s * -cy + cx);
    let ty = -s * dx + c * dy + (-s * -cx + c * -cy + cy);
    RgbaImage::from_fn(target.width, target.height, |x, y| {
        let (x, y) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
        let mut sample = bicubic(&image, c * x + s * y + tx, -s * x + c * y + ty);
        unpremultiply(&mut sample);
        sample
    })
}

pub struct RenderedLayer {
    pub pixels: RgbaImage,
    pub layout: Layout,
}

pub fn render_layer(
    canvas: (u32, u32),
    base: &RgbaImage,
    settings: &Settings,
) -> Result<RenderedLayer> {
    let layout = watermark_layout(canvas, base.dimensions(), settings)?;
    // Pillow limits decoded image area too. Independently cap expanded intermediate layers.
    for (width, height) in [
        (layout.unrotated_width, layout.unrotated_height),
        (layout.mark.width, layout.mark.height),
    ] {
        if u64::from(width) * u64::from(height) > 178_956_970 {
            return Err(Error::Invalid("水印图层尺寸过大。"));
        }
    }
    let mut pixels = rotate(
        resize(
            base.clone(),
            (layout.unrotated_width, layout.unrotated_height),
        ),
        settings.angle,
        layout.mark,
    );
    let opacity = f64::from(settings.opacity.clamp(0, 100));
    let alpha =
        std::array::from_fn::<_, 256, _>(|a| (a as f64 * opacity / 100.0).round_ties_even() as u8);
    for pixel in pixels.pixels_mut() {
        pixel[3] = alpha[pixel[3] as usize];
    }
    Ok(RenderedLayer { pixels, layout })
}

fn composite(dst: &mut Rgba<u8>, src: &Rgba<u8>) {
    let alpha = u32::from(src[3]);
    if alpha == 0 {
        return;
    }
    if alpha == 255 || dst[3] == 0 {
        *dst = *src;
        return;
    }
    let out_alpha = alpha * 255 + u32::from(dst[3]) * (255 - alpha);
    let src_factor = alpha * 255 * 255 * 128 / out_alpha;
    let dst_factor = 255 * 128 - src_factor;
    for channel in 0..3 {
        dst[channel] = (div255(
            u32::from(src[channel]) * src_factor
                + u32::from(dst[channel]) * dst_factor
                + (128 << 7),
        ) >> 7) as u8;
    }
    dst[3] = div255(out_alpha + 128) as u8;
}

/// Composite onto the canvas in place. The prepared mark is reusable and unmodified.
pub fn apply_watermark(
    image: &mut RgbaImage,
    base: &RgbaImage,
    settings: &Settings,
) -> Result<Layout> {
    let canvas = image.dimensions();
    let layer = render_layer(canvas, base, settings)?;
    for rect in placements(canvas, layer.layout, settings.tiled) {
        let right = (rect.x + i64::from(rect.width)).min(i64::from(canvas.0));
        let bottom = (rect.y + i64::from(rect.height)).min(i64::from(canvas.1));
        for y in rect.y.max(0)..bottom {
            for x in rect.x.max(0)..right {
                composite(
                    image.get_pixel_mut(x as u32, y as u32),
                    layer
                        .pixels
                        .get_pixel((x - rect.x) as u32, (y - rect.y) as u32),
                );
            }
        }
    }
    Ok(layer.layout)
}

/// Fit inside a square without enlarging the source.
pub fn thumbnail(image: RgbaImage, max_side: u32) -> RgbaImage {
    let (width, height) = image.dimensions();
    if max_side == 0 || width.max(height) <= max_side || width.min(height) == 0 {
        return image;
    }
    let aspect = f64::from(width) / f64::from(height);
    let side = f64::from(max_side);
    let best = |value: f64, error: &dyn Fn(f64) -> f64| {
        let low = value.floor();
        let high = value.ceil();
        let low = low.max(1.0);
        if error(low) <= error(high) {
            low as u32
        } else {
            high as u32
        }
    };
    let fit = if width <= height {
        (
            best(side * aspect, &|n| (aspect - n / side).abs()),
            max_side,
        )
    } else {
        (
            max_side,
            best(side / aspect, &|n| (aspect - side / n).abs()),
        )
    };
    resize(image, fit)
}
