use std::ffi::CStr;
use std::io::Write;
use std::ptr;

use image::RgbaImage;
use turbojpeg_sys as tj;

use crate::{Error, Metadata, Result};

// SAFETY: These declarations match turbojpeg.h. Do not use the same-named
// tj:: functions: turbojpeg-sys 1.2.0 maps size_t to unsigned long, which
// is 32-bit on Windows x64 while size_t is 64-bit.
unsafe extern "C" {
    fn tj3SetICCProfile(handle: tj::tjhandle, icc: *mut u8, size: usize) -> i32;
    fn tj3Compress8(
        handle: tj::tjhandle,
        source: *const u8,
        width: i32,
        pitch: i32,
        height: i32,
        pixel_format: i32,
        jpeg: *mut *mut u8,
        size: *mut usize,
    ) -> i32;
}

struct Compressor(tj::tjhandle);

impl Drop for Compressor {
    fn drop(&mut self) {
        // SAFETY: This is the live handle uniquely owned by this Compressor.
        unsafe { tj::tj3Destroy(self.0) };
    }
}

struct JpegBuffer(*mut u8);

impl Drop for JpegBuffer {
    fn drop(&mut self) {
        // SAFETY: The pointer is null or an owned allocation returned by
        // tj3Compress8, including when compression fails.
        unsafe { tj::tj3Free(self.0.cast()) };
    }
}

fn jpeg_error(handle: tj::tjhandle) -> Error {
    // SAFETY: A live handle or null selects a NUL-terminated TurboJPEG error
    // string, which we copy before the next library call.
    let message = unsafe { CStr::from_ptr(tj::tj3GetErrorStr(handle)) };
    Error::Encode(message.to_string_lossy().into_owned())
}

impl Compressor {
    fn set(&self, parameter: tj::TJPARAM, value: i32) -> Result<()> {
        // SAFETY: The handle is live and only borrowed by this synchronous call.
        if unsafe { tj::tj3Set(self.0, parameter as i32, value) } != 0 {
            return Err(jpeg_error(self.0));
        }
        Ok(())
    }
}

pub(crate) fn encode(
    mut writer: impl Write,
    pixels: &RgbaImage,
    metadata: &Metadata,
    quality: u8,
) -> Result<()> {
    let dimension =
        |value: u32| i32::try_from(value).map_err(|error| Error::Encode(error.to_string()));
    let width = dimension(pixels.width())?;
    let height = dimension(pixels.height())?;
    let exif = metadata.exif.as_deref().filter(|exif| !exif.is_empty());
    // APP1 length includes the two length bytes and the six-byte EXIF prefix.
    if exif.is_some_and(|exif| exif.len() > usize::from(u16::MAX) - 8) {
        return Err(Error::Invalid("EXIF data is too long"));
    }
    // SAFETY: TJINIT_COMPRESS is a valid init flag. We own a non-null result.
    let handle = unsafe { tj::tj3Init(tj::TJINIT_TJINIT_COMPRESS as i32) };
    if handle.is_null() {
        return Err(jpeg_error(handle));
    }
    let compressor = Compressor(handle);
    compressor.set(tj::TJPARAM_TJPARAM_QUALITY, i32::from(quality))?;
    compressor.set(tj::TJPARAM_TJPARAM_SUBSAMP, tj::TJSAMP_TJSAMP_444)?;
    compressor.set(tj::TJPARAM_TJPARAM_FASTDCT, 0)?;
    compressor.set(tj::TJPARAM_TJPARAM_OPTIMIZE, 0)?;
    compressor.set(tj::TJPARAM_TJPARAM_PROGRESSIVE, 0)?;
    if let Some((x, y)) = metadata.dpi
        && x.round_ties_even() > 0.0
        && y.round_ties_even() > 0.0
    {
        compressor.set(
            tj::TJPARAM_TJPARAM_XDENSITY,
            i32::from(x.round_ties_even() as u16),
        )?;
        compressor.set(
            tj::TJPARAM_TJPARAM_YDENSITY,
            i32::from(y.round_ties_even() as u16),
        )?;
        compressor.set(tj::TJPARAM_TJPARAM_DENSITYUNITS, 1)?;
    }
    if let Some(icc) = metadata
        .icc_profile
        .as_deref()
        .filter(|icc| !icc.is_empty())
    {
        // SAFETY: The handle is live and icc covers icc.len() readable bytes.
        // TurboJPEG copies these bytes without writing through the pointer.
        if unsafe { tj3SetICCProfile(handle, icc.as_ptr().cast_mut(), icc.len()) } != 0 {
            return Err(jpeg_error(handle));
        }
    }
    let rgb: Vec<_> = pixels
        .pixels()
        .flat_map(|p| {
            let a = u16::from(p[3]);
            [0, 1, 2].map(|c| ((u16::from(p[c]) * a + 255 * (255 - a) + 127) / 255) as u8)
        })
        .collect();
    let mut output = JpegBuffer(ptr::null_mut());
    let mut size = 0;
    // SAFETY: The live handle is set up for compression. rgb contains
    // width * height packed RGB pixels, and both out-pointers are writable.
    // The null output pointer lets TurboJPEG allocate, then JpegBuffer frees.
    let code = unsafe {
        tj3Compress8(
            handle,
            rgb.as_ptr(),
            width,
            0,
            height,
            tj::TJPF_TJPF_RGB,
            &mut output.0,
            &mut size,
        )
    };
    if code != 0 {
        return Err(jpeg_error(handle));
    }
    // SAFETY: On success output is a live buffer of size initialized bytes.
    let jpeg = unsafe { std::slice::from_raw_parts(output.0, size) };
    let result = if let Some(exif) = exif {
        let length = (exif.len() + 8) as u16;
        // The TurboJPEG YCbCr output starts with SOI and a JFIF APP0 marker.
        // Pillow places EXIF immediately after that header and before ICC.
        let header = jpeg
            .get(..6)
            .filter(|header| header.starts_with(&[0xff, 0xd8, 0xff, 0xe0]))
            .ok_or_else(|| Error::Encode("missing JPEG JFIF header".into()))?;
        let end = 4 + usize::from(u16::from_be_bytes([header[4], header[5]]));
        let prefix = jpeg
            .get(..end)
            .ok_or_else(|| Error::Encode("truncated JPEG JFIF header".into()))?;
        writer
            .write_all(prefix)
            .and_then(|()| writer.write_all(&[0xff, 0xe1]))
            .and_then(|()| writer.write_all(&length.to_be_bytes()))
            .and_then(|()| writer.write_all(b"Exif\0\0"))
            .and_then(|()| writer.write_all(exif))
            .and_then(|()| writer.write_all(&jpeg[end..]))
    } else {
        writer.write_all(jpeg)
    };
    result.map_err(|error| Error::Encode(error.to_string()))
}
