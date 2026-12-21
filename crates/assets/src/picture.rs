use base64::{Engine, engine::general_purpose::STANDARD};
use image::{
    DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits,
    codecs::{png::PngDecoder, webp::WebPDecoder},
    imageops::FilterType,
    metadata::Orientation,
};
use std::{
    fs::File,
    io::{self, BufReader, Cursor},
    path::Path,
};

pub(crate) fn open(path: &Path) -> io::Result<File> {
    let file = File::open(path).map_err(|_| io::Error::other("无法打开素材文件。"))?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("素材路径不再指向文件。"));
    }
    #[cfg(windows)]
    {
        use std::{
            ffi::OsString,
            os::windows::{ffi::OsStringExt, io::AsRawHandle},
            path::PathBuf,
        };
        use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
        let mut buffer = vec![0; 32768];
        // SAFETY: File owns the live Windows handle and buffer is writable for its full length.
        let len = unsafe {
            GetFinalPathNameByHandleW(file.as_raw_handle(), buffer.as_mut_ptr(), 32768, 0)
        } as usize;
        if len == 0 || len >= buffer.len() {
            return Err(io::Error::other("无法核验素材文件位置。"));
        }
        let actual = PathBuf::from(OsString::from_wide(&buffer[..len]));
        if crate::path_key(&actual) != crate::path_key(path) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "素材文件位置已变化，请重新导入。",
            ));
        }
    }
    Ok(file)
}

fn decoder(file: File, animation_error: &str) -> io::Result<Box<dyn ImageDecoder>> {
    fn unreadable(_: image::ImageError) -> io::Error {
        io::Error::other("无法读取图片。")
    }
    let reader = ImageReader::new(BufReader::new(file)).with_guessed_format()?;
    let mut decoder: Box<dyn ImageDecoder> = match reader.format() {
        Some(ImageFormat::Png) => {
            let png = PngDecoder::new(reader.into_inner()).map_err(unreadable)?;
            if png.is_apng().map_err(unreadable)? {
                return Err(io::Error::other(animation_error.to_owned()));
            }
            Box::new(png)
        }
        Some(ImageFormat::WebP) => {
            let webp = WebPDecoder::new(reader.into_inner()).map_err(unreadable)?;
            if webp.has_animation() {
                return Err(io::Error::other(animation_error.to_owned()));
            }
            Box::new(webp)
        }
        Some(ImageFormat::Jpeg) => Box::new(reader.into_decoder().map_err(unreadable)?),
        _ => return Err(io::Error::other("无法读取图片。")),
    };
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > 100_000_000 {
        return Err(io::Error::other("图片像素超过素材预览限制。"));
    }
    decoder.set_limits(Limits::default()).map_err(unreadable)?;
    Ok(decoder)
}

pub(crate) fn dimensions(file: File) -> io::Result<(u32, u32)> {
    let mut decoder = decoder(file, "暂不支持动态图片。")?;
    let (w, h) = decoder.dimensions();
    Ok(match decoder.orientation().ok() {
        Some(
            Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH,
        ) => (h, w),
        _ => (w, h),
    })
}

fn render(path: &Path, size: u32, animation_error: &str) -> io::Result<Vec<u8>> {
    let mut decoder = decoder(open(path)?, animation_error)?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image =
        DynamicImage::from_decoder(decoder).map_err(|_| io::Error::other("无法解码图片。"))?;
    image.apply_orientation(orientation);
    if image.width() > size || image.height() > size {
        image = image.resize(size, size, FilterType::Lanczos3);
    }
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(image.into_rgba8())
        .write_to(&mut bytes, ImageFormat::Png)
        .map_err(|_| io::Error::other("无法生成图片预览。"))?;
    Ok(bytes.into_inner())
}

pub fn thumbnail(path: &Path, size: u32) -> io::Result<String> {
    let bytes = render(path, size.clamp(64, 512), "缩略图仅支持静态图片。")?;
    Ok(format!("data:image/png;base64,{}", STANDARD.encode(bytes)))
}

pub fn preview_png(path: &Path) -> io::Result<Vec<u8>> {
    render(path, 1400, "暂不支持动态图片。")
}
