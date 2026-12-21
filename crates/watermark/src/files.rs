use std::{
    fs,
    io::{BufWriter, Cursor, Write},
    path::{Component, Path, PathBuf},
};

use image::{
    AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbaImage,
    codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder},
    metadata::Orientation,
};

use crate::{
    Entry, Error, Layout, Result, Settings, apply_watermark, destination_name, io_error,
    output_suffix, prepare_image, prepare_text, thumbnail,
};

const ANIMATED: &str = "暂不支持动态图片，请使用静态图片。";

#[derive(Debug, Default)]
pub struct Metadata {
    pub icc_profile: Option<Vec<u8>>,
    /// TIFF bytes, without the JPEG APP1 prefix.
    pub exif: Option<Vec<u8>>,
    pub dpi: Option<(f64, f64)>,
}

pub struct Source {
    pub pixels: RgbaImage,
    pub metadata: Metadata,
}

fn read_image(path: &Path) -> Result<Source> {
    let bytes = fs::read(path).map_err(|e| io_error("读取图片", path, e))?;
    let format = image::guess_format(&bytes)?;
    let cursor = Cursor::new(&bytes);
    let mut decoder: Box<dyn ImageDecoder> = match format {
        ImageFormat::Png => {
            let decoder = PngDecoder::new(cursor)?;
            if decoder.is_apng()? {
                return Err(Error::Invalid(ANIMATED));
            }
            Box::new(decoder)
        }
        ImageFormat::WebP => {
            let decoder = WebPDecoder::new(cursor)?;
            if decoder.has_animation() {
                return Err(Error::Invalid(ANIMATED));
            }
            Box::new(decoder)
        }
        ImageFormat::Gif => {
            let mut decoder = GifDecoder::new(cursor)?;
            let profile = decoder.icc_profile().ok().flatten();
            let mut frames = decoder.into_frames();
            let frame = frames
                .next()
                .transpose()?
                .ok_or(Error::Invalid("图片尺寸无效。"))?;
            if frames.next().is_some() {
                return Err(Error::Invalid(ANIMATED));
            }
            return Ok(Source {
                pixels: frame.into_buffer(),
                metadata: Metadata {
                    icc_profile: profile,
                    ..Metadata::default()
                },
            });
        }
        _ => Box::new(ImageReader::with_format(cursor, format).into_decoder()?),
    };
    decoder.set_limits(image::Limits::default())?;
    let exif = decoder.exif_metadata()?.map(|mut bytes| {
        // JPEG's decoder already strips the APP1 prefix. Some WebP EXIF
        // chunks include it, so normalize all decoded metadata to TIFF bytes.
        if bytes.starts_with(b"Exif\0\0") {
            bytes.drain(..6);
        }
        bytes
    });
    let orientation = exif.as_ref().and_then(|data| {
        let tags = exif::Reader::new().read_raw(data.clone()).ok()?;
        let field = tags.get_field(exif::Tag::Orientation, exif::In::PRIMARY)?;
        Orientation::from_exif(u8::try_from(field.value.get_uint(0)?).ok()?)
    });
    let metadata = Metadata {
        icc_profile: decoder.icc_profile()?,
        exif: if orientation.is_some_and(|value| value != Orientation::NoTransforms) {
            exif.and_then(strip_orientation)
        } else {
            exif
        },
        dpi: dpi(&bytes, format),
    };
    let mut pixels = DynamicImage::from_decoder(decoder)?;
    if let Some(orientation) = orientation {
        pixels.apply_orientation(orientation);
    }
    Ok(Source {
        pixels: pixels.into_rgba8(),
        metadata,
    })
}

/// Remove the primary orientation entry while keeping the relative offsets to other TIFF data.
fn strip_orientation(mut data: Vec<u8>) -> Option<Vec<u8>> {
    let little = data.get(..2)? == b"II";
    let read16 = |bytes: &[u8]| {
        if little {
            u16::from_le_bytes([bytes[0], bytes[1]])
        } else {
            u16::from_be_bytes([bytes[0], bytes[1]])
        }
    };
    let read32 = |bytes: &[u8]| {
        let bytes = [bytes[0], bytes[1], bytes[2], bytes[3]];
        if little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        }
    };
    let offset = read32(data.get(4..8)?) as usize;
    let count = read16(data.get(offset..offset.checked_add(2)?)?);
    let start = offset + 2;
    let end = start.checked_add(count as usize * 12)?;
    let next = read32(data.get(end..end.checked_add(4)?)?);
    let Some(entry) = (start..end)
        .step_by(12)
        .find(|entry| read16(&data[*entry..*entry + 2]) == 0x0112)
    else {
        return Some(data);
    };
    if count == 1 && next == 0 {
        return None;
    }
    data.copy_within(entry + 12..end + 4, entry);
    let count = count - 1;
    data[offset..start].copy_from_slice(&if little {
        count.to_le_bytes()
    } else {
        count.to_be_bytes()
    });
    Some(data)
}

fn dpi(data: &[u8], format: ImageFormat) -> Option<(f64, f64)> {
    if format == ImageFormat::Png {
        let mut decoder = png::Decoder::new(Cursor::new(data));
        let p = decoder.read_header_info().ok()?.pixel_dims;
        // pHYs comes after IHDR. read_info parses through the first image data chunk.
        let reader = decoder.read_info().ok()?;
        let p = p.or(reader.info().pixel_dims)?;
        return (p.unit == png::Unit::Meter)
            .then(|| (f64::from(p.xppu) * 0.0254, f64::from(p.yppu) * 0.0254));
    }
    if format == ImageFormat::Jpeg {
        let mut rest = data.get(2..)?;
        while rest.len() >= 4 && rest[0] == 0xff && rest[1] != 0xda {
            if rest[1] == 0xff {
                rest = &rest[1..];
                continue;
            }
            let len = u16::from_be_bytes([rest[2], rest[3]]) as usize;
            let segment = rest.get(4..2 + len)?;
            if rest[1] == 0xe0 && segment.starts_with(b"JFIF\0") && segment.len() >= 12 {
                let ratio = match segment[7] {
                    1 => 1.0,
                    2 => 2.54,
                    _ => return None,
                };
                let x = u16::from_be_bytes([segment[8], segment[9]]);
                let y = u16::from_be_bytes([segment[10], segment[11]]);
                return Some((f64::from(x) * ratio, f64::from(y) * ratio));
            }
            rest = &rest[2 + len..];
        }
    }
    None
}

/// Decode a still image, normalize orientation, and optionally downscale.
pub fn open_source(path: &Path, preview_max: Option<u32>) -> Result<Source> {
    let mut source = read_image(path)?;
    if let Some(side) = preview_max {
        source.pixels = thumbnail(source.pixels, side);
    }
    Ok(source)
}

/// Caller snapshots the selected library path and supplies font bytes for text marks.
pub fn prepare_watermark(settings: &Settings, font: Option<&[u8]>) -> Result<RgbaImage> {
    if settings.kind == "文字水印" {
        return prepare_text(settings, font.unwrap_or_default());
    }
    if !settings.image_path.is_file() {
        return Err(Error::Invalid("水印图片不存在，请重新选择水印素材。"));
    }
    let source = read_image(&settings.image_path).map_err(|error| {
        if matches!(error, Error::Invalid(message) if message == ANIMATED) {
            Error::Invalid("水印图片请使用非动图。")
        } else {
            error
        }
    })?;
    prepare_image(source.pixels, settings)
}

pub(crate) fn validate_relative(path: &Path) -> Result<()> {
    if path
        .components()
        .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
    {
        return Err(Error::Invalid("输入目录结构无效。"));
    }
    Ok(())
}

fn encode_png(writer: impl Write, pixels: &RgbaImage, metadata: &Metadata) -> Result<()> {
    let mut info = png::Info::with_size(pixels.width(), pixels.height());
    info.color_type = png::ColorType::Rgba;
    info.icc_profile = metadata.icc_profile.as_deref().map(Into::into);
    info.exif_metadata = metadata.exif.as_deref().map(Into::into);
    info.pixel_dims = metadata.dpi.map(|(x, y)| png::PixelDimensions {
        xppu: (x / 0.0254).round() as u32,
        yppu: (y / 0.0254).round() as u32,
        unit: png::Unit::Meter,
    });
    let encoder = png::Encoder::with_info(writer, info).map_err(encode_error)?;
    let mut writer = encoder.write_header().map_err(encode_error)?;
    writer
        .write_image_data(pixels.as_raw())
        .map_err(encode_error)?;
    writer.finish().map_err(encode_error)?;
    Ok(())
}

/// Encode an RGBA preview in memory. Preserve the source color profile when present.
pub fn preview_png(pixels: &RgbaImage, icc_profile: Option<&[u8]>) -> Result<Vec<u8>> {
    let metadata = Metadata {
        icc_profile: icc_profile.map(<[u8]>::to_vec),
        ..Metadata::default()
    };
    let mut output = Vec::new();
    encode_png(&mut output, pixels, &metadata)?;
    Ok(output)
}

fn encode_error(error: impl std::fmt::Debug) -> Error {
    Error::Encode(format!("{error:?}"))
}

fn push_chunk(buffer: &mut Vec<u8>, name: &[u8; 4], bytes: &[u8]) {
    buffer.extend_from_slice(name);
    buffer.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    buffer.extend_from_slice(bytes);
    if !bytes.len().is_multiple_of(2) {
        buffer.push(0);
    }
}

fn encode_webp(
    writer: &mut impl Write,
    pixels: &RgbaImage,
    metadata: &Metadata,
    quality: u8,
) -> Result<()> {
    if pixels.width().max(pixels.height()) > 16_383 {
        return Err(Error::Invalid("WebP 图片尺寸超出格式限制。"));
    }
    let mut config = webp::WebPConfig::new().map_err(encode_error)?;
    config.quality = f32::from(quality);
    config.method = 4;
    let encoded = webp::Encoder::from_rgba(pixels.as_raw(), pixels.width(), pixels.height())
        .encode_advanced(&config)
        .map_err(encode_error)?;
    if metadata.icc_profile.is_none() && metadata.exif.is_none() {
        return writer.write_all(&encoded).map_err(encode_error);
    }
    // Extended WebP stores ICC before the image chunks and EXIF after. Reuse the
    // encoder's image payload, rebuilding VP8X with the corresponding feature bits.
    let mut flags = [0_u8; 10];
    if let Some(original) = encoded
        .get(20)
        .filter(|_| encoded.get(12..16) == Some(b"VP8X"))
    {
        flags[0] = *original;
    }
    let has_header = encoded.get(12..16) == Some(b"VP8X");
    flags[0] |= 0x20 * u8::from(metadata.icc_profile.is_some());
    flags[0] |= 0x08 * u8::from(metadata.exif.is_some());
    flags[4..7].copy_from_slice(&(pixels.width() - 1).to_le_bytes()[..3]);
    flags[7..10].copy_from_slice(&(pixels.height() - 1).to_le_bytes()[..3]);
    let mut buffer = Vec::from(&b"RIFF\0\0\0\0WEBP"[..]);
    push_chunk(&mut buffer, b"VP8X", &flags);
    if let Some(icc) = &metadata.icc_profile {
        push_chunk(&mut buffer, b"ICCP", icc);
    }
    buffer.extend_from_slice(&encoded[if has_header { 30 } else { 12 }..]);
    if let Some(exif) = &metadata.exif {
        push_chunk(&mut buffer, b"EXIF", exif);
    }
    let size = (buffer.len() - 8) as u32;
    buffer[4..8].copy_from_slice(&size.to_le_bytes());
    writer.write_all(&buffer).map_err(encode_error)
}

#[derive(Debug)]
pub struct Exported {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub layout: Layout,
}

/// Publish a complete file using an exclusive destination, retrying numbered names on collision.
pub fn export_one(
    entry: &Entry,
    output_root: &Path,
    base: &RgbaImage,
    settings: &Settings,
) -> Result<Exported> {
    let extension = entry
        .path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    let suffix = output_suffix(&format!(".{extension}"), &settings.output_format)?;
    let stem = entry
        .path
        .file_stem()
        .and_then(|value| value.to_str())
        .ok_or(Error::Invalid("输入文件名无效。"))?;
    validate_relative(&entry.relative_dir)?;
    let mut source = open_source(&entry.path, None)?;
    let layout = apply_watermark(&mut source.pixels, base, settings)?;
    let directory = output_root.join(&entry.relative_dir);
    fs::create_dir_all(&directory).map_err(|e| io_error("创建导出目录", &directory, e))?;
    let mut temp = tempfile::Builder::new()
        .prefix(".aixkom-")
        .suffix(".tmp")
        .tempfile_in(&directory)
        .map_err(|e| io_error("创建临时文件", &directory, e))?;
    {
        let mut writer = BufWriter::new(temp.as_file_mut());
        let quality = settings.jpeg_quality.clamp(60, 100) as u8;
        match suffix {
            ".jpg" | ".jpeg" => {
                crate::jpeg::encode(&mut writer, &source.pixels, &source.metadata, quality)?
            }
            ".webp" => encode_webp(&mut writer, &source.pixels, &source.metadata, quality)?,
            _ => encode_png(&mut writer, &source.pixels, &source.metadata)?,
        }
        writer
            .flush()
            .map_err(|e| io_error("写出图片", &directory, e))?;
    }
    temp.as_file()
        .sync_all()
        .map_err(|e| io_error("同步图片", &directory, e))?;
    let (width, height) = source.pixels.dimensions();
    let mut temp = temp.into_temp_path();
    for attempt in 1..1_000_000 {
        let path = directory.join(destination_name(stem, suffix, attempt)?);
        match temp.persist_noclobber(&path) {
            Ok(()) => {
                return Ok(Exported {
                    path,
                    width,
                    height,
                    layout,
                });
            }
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                temp = error.path
            }
            Err(error) => return Err(io_error("发布导出图片", &path, error.error)),
        }
    }
    Err(Error::NameExhausted)
}
