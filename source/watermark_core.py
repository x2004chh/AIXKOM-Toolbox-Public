"""Image operations for the local batch watermark application."""

from __future__ import annotations

import errno
import os
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Optional

from PIL import Image, ImageChops, ImageDraw, ImageFont, ImageOps

SUPPORTED_EXTENSIONS = {".jpg", ".jpeg", ".png", ".webp"}
FORMAT_NAMES = {".jpg": "JPEG", ".jpeg": "JPEG", ".png": "PNG", ".webp": "WEBP"}


@dataclass(frozen=True)
class Settings:
    kind: str = "图片水印"
    image_path: str = ""
    text: str = "AIXKOM"
    color: str = "保持原色"
    remove_white: bool = False
    trim: bool = True
    width_percent: float = 30
    height_percent: Optional[float] = None
    opacity: int = 65
    margin: int = 4
    angle: int = 0
    position: str = "右下"
    x_percent: float = 50
    y_percent: float = 50
    tiled: bool = False
    output_format: str = "无损 PNG（原尺寸）"
    jpeg_quality: int = 95


@dataclass(frozen=True)
class Entry:
    path: str
    relative_dir: str = ""


def _chinese_font(size: int) -> ImageFont.FreeTypeFont:
    if sys.platform == "darwin":
        directory = Path("/System/Library/Fonts")
        names = ("PingFang.ttc", "STHeiti Light.ttc", "Supplemental/Songti.ttc", "Supplemental/Arial Unicode.ttf")
    else:
        directory = Path(os.environ.get("WINDIR", r"C:\Windows")) / "Fonts"
        names = ("msyh.ttc", "msyh.ttf", "simhei.ttf", "simsun.ttc", "arial.ttf")
    for name in names:
        path = directory / name
        if path.exists():
            try:
                return ImageFont.truetype(str(path), size)
            except OSError:
                pass
    raise ValueError("找不到中文水印字体，请检查系统中文字体。")


def prepare_watermark(settings: Settings) -> Image.Image:
    """Load a reusable RGBA watermark; the returned pixels are never modified."""
    if settings.kind == "文字水印":
        text = settings.text.strip()
        if not text:
            raise ValueError("请输入文字水印内容。")
        if len(text) > 100:
            raise ValueError("文字水印不能超过 100 个字符。")
        font = _chinese_font(160)
        box = ImageDraw.Draw(Image.new("RGBA", (1, 1))).textbbox((0, 0), text, font=font)
        if not box or box[2] <= box[0] or box[3] <= box[1]:
            raise ValueError("文字水印没有可显示的内容。")
        wm = Image.new("RGBA", (box[2] - box[0], box[3] - box[1]), (0, 0, 0, 0))
        ImageDraw.Draw(wm).text((-box[0], -box[1]), text, font=font, fill=(255, 255, 255, 255))
    else:
        if not settings.image_path or not Path(settings.image_path).is_file():
            raise ValueError("水印图片不存在，请重新选择水印素材。")
        with Image.open(settings.image_path) as source:
            if getattr(source, "is_animated", False):
                raise ValueError("水印图片请使用非动图。")
            wm = ImageOps.exif_transpose(source).convert("RGBA")
            wm.load()
        if settings.remove_white:
            r, g, b, alpha = wm.split()
            lightest_neutral = ImageChops.darker(ImageChops.darker(r, g), b)
            # Pixels close to white fade out smoothly, which retains antialiasing.
            keep = lightest_neutral.point(lambda v: max(0, min(255, (250 - v) * 255 // 20)))
            wm.putalpha(ImageChops.multiply(alpha, keep))
        if settings.trim:
            bbox = wm.getchannel("A").getbbox()
            if not bbox:
                raise ValueError("水印完全透明，请检查素材或关闭‘去除白底’。")
            wm = wm.crop(bbox)

    if not wm.getchannel("A").getbbox():
        raise ValueError("水印完全透明，请检查素材或关闭‘去除白底’。")
    if settings.color in ("纯白", "纯黑"):
        value = 255 if settings.color == "纯白" else 0
        recolored = Image.new("RGBA", wm.size, (value, value, value, 0))
        recolored.putalpha(wm.getchannel("A"))
        wm = recolored
    return wm


def watermark_dimensions(size, base: Image.Image, settings: Settings):
    """Unrotated width/height in pixels; explicit height stretches independently."""
    width, height = size
    if not width or not height:
        raise ValueError("图片尺寸无效。")
    width_percent = max(0.1, min(100, float(settings.width_percent)))
    mark_width = max(1, round(width * width_percent / 100))
    mark_height = (max(1, round(height * max(0.1, min(100, float(settings.height_percent))) / 100))
                   if settings.height_percent is not None else max(1, round(base.height * mark_width / base.width)))
    if mark_height > max(width, height) * 8:
        raise ValueError("水印图片过于狭长，请先裁切素材。")
    return mark_width, mark_height


def watermark_layout(size, base: Image.Image, settings: Settings):
    """Return the actual rotated layer and position used in preview and final output."""
    width, height = size
    mark_width, mark_height = watermark_dimensions(size, base, settings)
    mark = base.resize((mark_width, mark_height), Image.Resampling.LANCZOS)
    if settings.angle:
        mark = mark.rotate(-max(-90, min(90, int(settings.angle))), expand=True, resample=Image.Resampling.BICUBIC)
    opacity = max(0, min(100, int(settings.opacity)))
    mark.putalpha(mark.getchannel("A").point(lambda a: round(a * opacity / 100)))
    mw, mh = mark.size
    inset = round(min(width, height) * max(0, min(25, int(settings.margin))) / 100)
    positions = {
        "左上": (inset, inset), "上中": ((width - mw) // 2, inset),
        "右上": (width - mw - inset, inset), "左中": (inset, (height - mh) // 2),
        "居中": ((width - mw) // 2, (height - mh) // 2),
        "右中": (width - mw - inset, (height - mh) // 2),
        "左下": (inset, height - mh - inset),
        "下中": ((width - mw) // 2, height - mh - inset),
        "右下": (width - mw - inset, height - mh - inset),
    }
    if settings.position == "自由":
        x = round(width * float(settings.x_percent) / 100 - mw / 2)
        y = round(height * float(settings.y_percent) / 100 - mh / 2)
        x = max(0, min(width - mw, x)) if mw <= width else (width - mw) // 2
        y = max(0, min(height - mh, y)) if mh <= height else (height - mh) // 2
    else:
        x, y = positions.get(settings.position, positions["右下"])
    return mark, x, y


def apply_watermark(image: Image.Image, base: Image.Image, settings: Settings) -> Image.Image:
    """Use the same proportional layout for the preview and the final image."""
    result = image.convert("RGBA")
    width, height = result.size
    mark, x, y = watermark_layout(result.size, base, settings)
    mw, mh = mark.size

    if settings.tiled:
        x_step = max(1, mw + round(max(width * 0.06, mw * 0.22)))
        y_step = max(1, mh + round(width * 0.12), round(width * 0.19))
        y, row = -mh // 2, 0
        while y < height:
            x = -mw // 2 + (x_step // 2 if row % 2 else 0)
            while x < width:
                result.alpha_composite(mark, (x, y))
                x += x_step
            y += y_step
            row += 1
    else:
        result.alpha_composite(mark, (x, y))
    return result


def open_source(path: str, preview_max: Optional[int] = None):
    """Read one still image, honoring camera orientation and preserving useful metadata."""
    with Image.open(path) as source:
        if getattr(source, "is_animated", False):
            raise ValueError("暂不支持动态图片，请使用静态图片。")
        original_mode = source.mode
        oriented = ImageOps.exif_transpose(source)
        oriented.load()
        metadata = {}
        if original_mode in ("RGB", "RGBA", "P", "L", "LA") and oriented.info.get("icc_profile"):
            metadata["icc_profile"] = oriented.info["icc_profile"]
        exif = oriented.getexif()
        if exif:
            metadata["exif"] = exif.tobytes()
        if oriented.info.get("dpi"):
            metadata["dpi"] = oriented.info["dpi"]
        if preview_max:
            oriented.thumbnail((preview_max, preview_max), Image.Resampling.LANCZOS)
        return oriented.convert("RGBA"), metadata


def _publish_posix(temp, path):
    try:
        os.link(temp, path)
    except OSError as error:
        if error.errno not in (errno.EPERM, errno.ENOTSUP, errno.EOPNOTSUPP, errno.ENOSYS):
            raise
        # exFAT and some network volumes accept rename but cannot create hard links.
        # Reserve a unique name before replacing our own empty file with the finished image.
        with path.open("xb"):
            pass
        try:
            os.replace(temp, path)
        except OSError:
            path.unlink(missing_ok=True)
            raise
    else:
        temp.unlink()


def _commit_destination(temp: Path, directory: Path, stem: str, suffix: str):
    """Publish a complete image atomically, without replacing an existing file."""
    n = 1
    while n < 1000000:
        extra = "" if n == 1 else f"_{n}"
        path = directory / f"{stem}_水印{extra}{suffix}"
        try:
            if os.name == "nt":
                os.rename(temp, path)  # Windows rename refuses an existing destination.
            else:
                _publish_posix(temp, path)
            return path
        except FileExistsError:
            n += 1
    raise OSError("同名导出文件过多，无法创建新文件。")


def export_one(entry: Entry, output_root: str, base: Image.Image, settings: Settings) -> Path:
    source = Path(entry.path)
    input_suffix = source.suffix.lower()
    if input_suffix not in SUPPORTED_EXTENSIONS:
        raise ValueError("仅支持 JPG、PNG 和 WebP 静态图片。")
    image, metadata = open_source(str(source))
    result = apply_watermark(image, base, settings)
    if settings.output_format == "保持原格式":
        suffix = input_suffix
    else:
        suffix = {"统一为 JPG": ".jpg", "统一为 PNG": ".png", "无损 PNG（原尺寸）": ".png"}.get(settings.output_format)
        if not suffix:
            raise ValueError("导出格式无效。")
    image_format = FORMAT_NAMES[suffix]
    save_params = dict(metadata)
    if image_format == "JPEG":
        # JPEG has no transparency: flatten it explicitly on white.
        background = Image.new("RGB", result.size, "white")
        background.paste(result, mask=result.getchannel("A"))
        result = background
        save_params.update(quality=max(60, min(100, int(settings.jpeg_quality))), subsampling=0)
    elif image_format == "WEBP":
        save_params.update(quality=max(60, min(100, int(settings.jpeg_quality))), method=4)
    elif image_format == "PNG":
        save_params.update(compress_level=6)

    relative = Path(entry.relative_dir) if entry.relative_dir else Path()
    if relative.is_absolute() or ".." in relative.parts:
        raise ValueError("输入目录结构无效。")
    directory = Path(output_root) / relative
    directory.mkdir(parents=True, exist_ok=True)
    descriptor, temporary = tempfile.mkstemp(prefix=".aixkom-", suffix=".tmp", dir=directory)
    temporary = Path(temporary)
    try:
        with os.fdopen(descriptor, "wb") as output:
            result.save(output, format=image_format, **save_params)
            output.flush()
            os.fsync(output.fileno())
        return _commit_destination(temporary, directory, source.stem, suffix)
    finally:
        temporary.unlink(missing_ok=True)
