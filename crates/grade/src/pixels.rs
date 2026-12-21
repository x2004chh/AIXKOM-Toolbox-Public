use base64::{Engine, engine::general_purpose::STANDARD};
use image::{
    DynamicImage, GrayImage, ImageDecoder, ImageEncoder, ImageReader,
    codecs::png::PngEncoder,
    imageops::{self, FilterType},
};
use serde_json::Value;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn encode(image: DynamicImage, icc: Option<Vec<u8>>) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut encoder = PngEncoder::new(&mut bytes);
    if let Some(profile) = icc {
        encoder.set_icc_profile(profile).map_err(err)?;
    }
    image.write_with_encoder(encoder).map_err(err)?;
    Ok(bytes)
}

pub fn display_size(path: &Path) -> Result<(u32, u32)> {
    use image::metadata::Orientation::*;
    let mut decoder = ImageReader::open(path)
        .map_err(err)?
        .with_guessed_format()
        .map_err(err)?
        .into_decoder()
        .map_err(err)?;
    let (w, h) = decoder.dimensions();
    Ok(match decoder.orientation().map_err(err)? {
        Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH => (h, w),
        _ => (w, h),
    })
}

pub fn prepare(path: &Path, proxy: u32, base: &Path) -> Result<(PathBuf, bool)> {
    let mut decoder = ImageReader::open(path)
        .map_err(err)?
        .with_guessed_format()
        .map_err(err)?
        .into_decoder()
        .map_err(err)?;
    let (w, h) = decoder.dimensions();
    let alpha = decoder.color_type().has_alpha();
    let resize = proxy > 0 && w.max(h) > proxy;
    if !alpha && !resize {
        return Ok((path.into(), false));
    }
    let orient = decoder.orientation().map_err(err)?;
    let icc = decoder.icc_profile().map_err(err)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(err)?;
    if resize {
        image = image.resize(proxy, proxy, FilterType::Lanczos3);
    }
    image.apply_orientation(orient);
    if alpha {
        let rgba = image.to_rgba8();
        let alpha = GrayImage::from_fn(rgba.width(), rgba.height(), |x, y| {
            image::Luma([rgba.get_pixel(x, y).0[3]])
        });
        alpha.save(base.with_extension("alpha.png")).map_err(err)?;
    }
    let output = base.with_extension("png");
    std::fs::write(&output, encode(image.into_rgb8().into(), icc)?).map_err(err)?;
    Ok((output, alpha))
}

pub fn load_alpha(path: &Path) -> Result<GrayImage> {
    Ok(image::open(path).map_err(err)?.into_luma8())
}

fn composite(bytes: &[u8], alpha: &GrayImage) -> Result<Vec<u8>> {
    let mut decoder = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(err)?
        .into_decoder()
        .map_err(err)?;
    let icc = decoder.icc_profile().map_err(err)?;
    let mut image = DynamicImage::from_decoder(decoder)
        .map_err(err)?
        .into_rgba8();
    let resized;
    let plane = if alpha.dimensions() == image.dimensions() {
        alpha
    } else {
        resized = imageops::resize(alpha, image.width(), image.height(), FilterType::Lanczos3);
        &resized
    };
    for (pixel, a) in image.pixels_mut().zip(plane.pixels()) {
        pixel.0[3] = a.0[0];
    }
    encode(image.into(), icc)
}

pub fn preview(image: &Value, alpha: Option<&GrayImage>) -> Result<String> {
    let data = image["data"].as_str().ok_or("预览数据无效。")?;
    let mime = image["mimeType"]
        .as_str()
        .filter(|m| matches!(*m, "image/png" | "image/jpeg"))
        .ok_or("预览格式无效。")?;
    if let Some(alpha) = alpha {
        let bytes = composite(&STANDARD.decode(data).map_err(err)?, alpha)?;
        return Ok(format!("data:image/png;base64,{}", STANDARD.encode(bytes)));
    }
    Ok(format!("data:{mime};base64,{data}"))
}

pub fn restore_file(alpha: &GrayImage, dest: &Path) -> Result<()> {
    let bytes = composite(&std::fs::read(dest).map_err(err)?, alpha)?;
    std::fs::write(dest, bytes).map_err(err)
}
