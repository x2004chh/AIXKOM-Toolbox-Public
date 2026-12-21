use std::{mem::MaybeUninit, ptr};

use freetype_sys_nopng as ft;
use image::{Rgba, RgbaImage};

use crate::pixels::recolor;
use crate::{Error, Result, Settings, python_trim};

struct Face<'a> {
    library: ft::FT_Library,
    face: ft::FT_Face,
    _font_bytes: &'a [u8],
}

impl<'a> Face<'a> {
    fn new(font_bytes: &'a [u8], size_px: u8) -> Result<Self> {
        let length = ft::FT_Long::try_from(font_bytes.len()).map_err(|_| Error::Font)?;
        let mut library = ptr::null_mut();
        // SAFETY: The out-pointer is writable. FreeType initializes it on success.
        if unsafe { ft::FT_Init_FreeType(&mut library) } != 0 {
            return Err(Error::Font);
        }
        let mut font = Self {
            library,
            face: ptr::null_mut(),
            _font_bytes: font_bytes,
        };
        let mut size = ft::FT_Size_RequestRec {
            size_request_type: ft::FT_SIZE_REQUEST_TYPE_NOMINAL,
            width: ft::FT_Long::from(size_px) * 64,
            height: ft::FT_Long::from(size_px) * 64,
            horiResolution: 0,
            vertResolution: 0,
        };
        // SAFETY: The library is live, both output records are writable, and
        // font_bytes covers length readable bytes for the life of the face.
        unsafe {
            if ft::FT_New_Memory_Face(library, font_bytes.as_ptr(), length, 0, &mut font.face) != 0
                || ft::FT_Request_Size(font.face, &mut size) != 0
            {
                return Err(Error::Font);
            }
        }
        Ok(font)
    }

    fn load(&mut self, index: u32, flags: i32) -> Result<&mut ft::FT_GlyphSlotRec> {
        // SAFETY: The face is live. A successful load leaves a valid glyph
        // slot, and the returned borrow prevents another load or face drop.
        unsafe {
            if ft::FT_Load_Glyph(self.face, index, flags) != 0 {
                return Err(Error::Font);
            }
            Ok(&mut *(*self.face).glyph)
        }
    }
}

impl Drop for Face<'_> {
    fn drop(&mut self) {
        // SAFETY: This owner destroys the initialized face once, while the
        // library and font bytes are still live, then destroys its library.
        unsafe {
            if !self.face.is_null() {
                ft::FT_Done_Face(self.face);
            }
            ft::FT_Done_FreeType(self.library);
        }
    }
}

const EMPTY_TEXT: Error = Error::Invalid("文字水印没有可显示的内容。");

#[allow(
    clippy::unnecessary_cast,
    reason = "FT_Pos is C long, which is 64-bit on LP64"
)]
fn position(value: ft::FT_Pos) -> i32 {
    value as i32
}

fn round_26_6(value: i32) -> i32 {
    (value + 32) >> 6
}

#[derive(Clone, Copy, Default)]
struct Bounds {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl Bounds {
    fn include(&mut self, other: Self) {
        self.left = self.left.min(other.left);
        self.top = self.top.min(other.top);
        self.right = self.right.max(other.right);
        self.bottom = self.bottom.max(other.bottom);
    }
}

fn layout_line(face: &mut Face<'_>, text: &str) -> Result<(Bounds, Vec<(u32, i32)>)> {
    let mut bounds = Bounds::default();
    let mut glyphs = Vec::new();
    let mut previous = 0;
    let mut pen = 0;
    for ch in text.chars() {
        // SAFETY: The face is live and ch is a Unicode scalar value.
        let index = unsafe { ft::FT_Get_Char_Index(face.face, ch as ft::FT_ULong) };
        let mut delta = ft::FT_Vector { x: 0, y: 0 };
        if previous != 0
            && index != 0
            // SAFETY: The face is live, both indices came from its charmap,
            // and delta is writable for the duration of the call.
            && unsafe {
                ft::FT_HAS_KERNING(face.face)
                    && ft::FT_Get_Kerning(
                        face.face,
                        previous,
                        index,
                        ft::FT_KERNING_DEFAULT,
                        &mut delta,
                    ) == 0
            }
        {
            // Pillow BASIC adds the pixel-rounded adjustment to the 26.6 advance.
            pen += round_26_6(position(delta.x));
        }
        let slot = face.load(index, ft::FT_LOAD_DEFAULT)?;
        let advance = position(slot.metrics.horiAdvance);
        let mut glyph = ptr::null_mut();
        let mut bbox = MaybeUninit::uninit();
        // SAFETY: The slot is live and exclusively borrowed. FT_Get_Glyph
        // reads outline slots but can transfer ownership of a bitmap slot's
        // buffer. Its result is owned here, and Get_CBox initializes bbox.
        let bbox = unsafe {
            if ft::FT_Get_Glyph(ptr::from_mut(slot), &mut glyph) != 0 {
                return Err(Error::Font);
            }
            ft::FT_Glyph_Get_CBox(glyph, ft::FT_GLYPH_BBOX_PIXELS, bbox.as_mut_ptr());
            ft::FT_Done_Glyph(glyph);
            bbox.assume_init()
        };
        let x = round_26_6(pen);
        glyphs.push((index, x));
        pen += advance;
        bounds.include(Bounds {
            left: x + position(bbox.xMin),
            top: -(position(bbox.yMax)),
            right: (x + position(bbox.xMax)).max(round_26_6(pen)),
            bottom: -(position(bbox.yMin)),
        });
        previous = index;
    }
    Ok((bounds, glyphs))
}

/// # Safety
/// If the bitmap passes the layout checks, each row must be readable through
/// its last pixel, in one live allocation, for the duration of this call.
unsafe fn paint_bitmap(
    mark: &mut RgbaImage,
    bitmap: &ft::FT_Bitmap,
    x: i32,
    y: i32,
    clip: Bounds,
) -> Result<()> {
    if bitmap.width == 0 || bitmap.rows == 0 {
        return Ok(());
    }
    if bitmap.buffer.is_null() || bitmap.width < 0 || bitmap.rows < 0 || bitmap.pitch <= 0 {
        return Err(Error::Font);
    }
    let depth = match bitmap.pixel_mode as u32 {
        ft::FT_PIXEL_MODE_MONO => 1,
        ft::FT_PIXEL_MODE_GRAY2 => 2,
        ft::FT_PIXEL_MODE_GRAY4 => 4,
        ft::FT_PIXEL_MODE_GRAY => 8,
        _ => return Err(Error::Font),
    };
    let pitch = bitmap.pitch as usize;
    let row_bytes = (bitmap.width as usize)
        .checked_mul(depth)
        .ok_or(Error::Font)?
        .div_ceil(8);
    if pitch < row_bytes || bitmap.rows as usize > isize::MAX as usize / pitch {
        return Err(Error::Font);
    }
    let mask = (1u16 << depth) - 1;
    for row in (clip.top - y).max(0)..(clip.bottom - y).min(bitmap.rows) {
        // SAFETY: The caller supplies a live allocation. This row is within
        // the checked positive pitch span, and its pixel bytes fit in the row.
        let bytes = unsafe {
            std::slice::from_raw_parts(bitmap.buffer.add(row as usize * pitch), row_bytes)
        };
        for column in (clip.left - x).max(0)..(clip.right - x).min(bitmap.width) {
            let bit = column as usize * depth;
            let packed = u16::from(bytes[bit / 8]);
            let coverage = ((packed >> (8 - depth - bit % 8)) & mask) * (255 / mask);
            if coverage > 0 {
                let pixel = mark.get_pixel_mut((x + column) as u32, (y + row) as u32);
                let alpha = coverage + (u16::from(pixel[3]) * (255 - coverage) + 127) / 255;
                *pixel = Rgba([255, 255, 255, alpha as u8]);
            }
        }
    }
    Ok(())
}

/// Rasterize text with the supplied font (face 0 for font collections).
pub fn prepare_text(settings: &Settings, font_bytes: &[u8]) -> Result<RgbaImage> {
    prepare_text_at_size(settings, font_bytes, 160)
}

/// Rasterize text at a nonzero nominal pixel size before scaling the watermark.
pub fn prepare_text_at_size(
    settings: &Settings,
    font_bytes: &[u8],
    size_px: u8,
) -> Result<RgbaImage> {
    let text = python_trim(&settings.text);
    if text.is_empty() {
        return Err(Error::Invalid("请输入文字水印内容。"));
    }
    if text.chars().count() > 100 {
        return Err(Error::Invalid("文字水印不能超过 100 个字符。"));
    }
    if size_px == 0 {
        return Err(Error::Font);
    }
    let mut face = Face::new(font_bytes, size_px)?;
    // SAFETY: The live face has an active size after successful FT_Request_Size.
    let ascent = round_26_6(position(unsafe { (*(*face.face).size).metrics.ascender }));
    let line_step = ascent + layout_line(&mut face, "A")?.0.bottom + 4;
    let mut bounds: Option<Bounds> = None;
    let mut lines = Vec::new();
    for (row, line) in text.split('\n').enumerate() {
        let (mut rect, glyphs) = layout_line(&mut face, line)?;
        let baseline = row as i32 * line_step + if glyphs.is_empty() { 0 } else { ascent };
        rect.top += baseline;
        rect.bottom += baseline;
        let combined = bounds.get_or_insert(rect);
        combined.include(rect);
        lines.push((rect, glyphs));
    }
    let bounds = bounds.ok_or(EMPTY_TEXT)?;
    if bounds.right <= bounds.left || bounds.bottom <= bounds.top {
        return Err(EMPTY_TEXT);
    }
    let mut mark = RgbaImage::new(
        (bounds.right - bounds.left) as u32,
        (bounds.bottom - bounds.top) as u32,
    );
    for (rect, glyphs) in lines {
        let mut bitmaps_left = 0;
        let mut bitmaps_top = 0;
        for &(index, x) in &glyphs {
            let slot = face.load(index, ft::FT_LOAD_RENDER)?;
            bitmaps_left = bitmaps_left.min(x + slot.bitmap_left);
            bitmaps_top = bitmaps_top.min(-slot.bitmap_top);
        }
        let clip = Bounds {
            left: rect.left - bounds.left,
            top: rect.top - bounds.top,
            right: rect.right - bounds.left,
            bottom: rect.bottom - bounds.top,
        };
        for (index, x) in glyphs {
            let slot = face.load(index, ft::FT_LOAD_RENDER)?;
            // SAFETY: After FT_LOAD_RENDER, FreeType owns the valid bitmap
            // rows until the next load or face drop, neither of which can run here.
            unsafe {
                paint_bitmap(
                    &mut mark,
                    &slot.bitmap,
                    clip.left + x + slot.bitmap_left - bitmaps_left,
                    clip.top - slot.bitmap_top - bitmaps_top,
                    clip,
                )?;
            }
        }
    }
    if !mark.pixels().any(|pixel| pixel[3] != 0) {
        return Err(Error::Invalid("水印完全透明，请检查素材或关闭‘去除白底’。"));
    }
    recolor(&mut mark, &settings.color);
    Ok(mark)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paint_with_pitch(pitch: i32) -> Result<()> {
        let mut storage = [255; 4];
        let bitmap = ft::FT_Bitmap {
            rows: 2,
            width: 2,
            pitch,
            buffer: storage.as_mut_ptr(),
            num_grays: 256,
            pixel_mode: ft::FT_PIXEL_MODE_GRAY as _,
            palette_mode: 0,
            palette: ptr::null_mut(),
        };
        let clip = Bounds {
            right: 2,
            bottom: 2,
            ..Bounds::default()
        };
        // SAFETY: Storage is live and can hold both rows of two gray pixels.
        // The tested invalid pitches must be rejected before reading storage.
        unsafe { paint_bitmap(&mut RgbaImage::new(2, 2), &bitmap, 0, 0, clip) }
    }

    #[test]
    fn rejects_nonpositive_pitch() {
        assert!(matches!(paint_with_pitch(-2), Err(Error::Font)));
        assert!(matches!(paint_with_pitch(0), Err(Error::Font)));
    }

    #[test]
    fn rejects_pitch_shorter_than_pixel_row() {
        assert!(matches!(paint_with_pitch(1), Err(Error::Font)));
    }
}
