"""Generate synthetic fixtures and Pillow goldens, then compare Rust RGBA output.

Run with the R4 Python interpreter and -I; no app window or network is used.
"""
import argparse
import ctypes
from ctypes import wintypes
from dataclasses import replace
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
from unittest.mock import patch

from PIL import Image, ImageChops, ImageCms, ImageDraw, ImageFont, ImageStat, UnidentifiedImageError

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
FIXTURES = HERE / "fixtures"
GOLDEN = HERE / "golden"
REPORT = HERE / "report"
TARGET = HERE / "target"
sys.path.insert(0, str(ROOT / "source"))


def json_file(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n", encoding="utf-8", newline="\n")


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def gradient(size, seed=0, alpha=True):
    w, h = size
    image = Image.new("RGBA" if alpha else "RGB", size)
    def pixel(x, y):
        rgb = ((x + 2 * y + seed) % 251, (2 * x + y // 3 + seed * 3) % 239,
               (x // 2 + 3 * y + seed) % 233)
        return rgb + ((0 if x < 5 else 80 + (x + y) % 170),) if alpha else rgb
    image.putdata([pixel(x, y) for y in range(h) for x in range(w)])
    return image


def make_fixtures():
    photo = FIXTURES / "男装" / "款式甲" / "商品.png"
    photo.parent.mkdir(parents=True, exist_ok=True)
    gradient((245, 137)).save(photo)
    gradient((83, 1201), 11).save(FIXTURES / "长图.png")
    logo = Image.new("RGBA", (49, 27), (211, 24, 129, 0))
    draw = ImageDraw.Draw(logo)
    draw.rounded_rectangle((4, 3, 45, 23), radius=6, fill=(238, 31, 72, 187))
    draw.rectangle((10, 9, 35, 18), fill=(21, 190, 77, 255))
    draw.line((5, 4, 42, 21), fill=(242, 232, 219, 25), width=2)
    logo.save(FIXTURES / "logo.png")
    Image.new("RGBA", (25, 25), (202, 5, 30, 0)).save(FIXTURES / "透明标.png")
    white = Image.new("RGBA", (55, 33), (255, 255, 255, 255))
    draw = ImageDraw.Draw(white)
    draw.ellipse((4, 4, 50, 28), fill=(245, 247, 250, 173), outline=(12, 37, 144, 255), width=3)
    draw.rectangle((21, 10, 40, 21), fill=(246, 247, 248, 255))
    white.save(FIXTURES / "白底标.png")
    exif = Image.Exif()
    exif[274], exif[271] = 6, "R4 Synthetic Camera"
    profile = bytearray(ImageCms.ImageCmsProfile(ImageCms.createProfile("sRGB")).tobytes())
    profile[24:36] = struct.pack(">6H", 2026, 1, 1, 0, 0, 0)
    landscape = gradient((146, 91), 7, alpha=False)
    landscape.save(FIXTURES / "方向6.JPG", exif=exif, quality=91, subsampling=0,
                   dpi=(144, 120), icc_profile=bytes(profile))
    landscape.save(FIXTURES / "照片.webp", quality=90, icc_profile=bytes(profile))
    first = Image.new("RGBA", (48, 32), "red")
    first.save(FIXTURES / "动图.png", save_all=True, append_images=[Image.new("RGBA", first.size, "blue")],
               duration=80, loop=0)
    (FIXTURES / "坏图.png").write_bytes(b"R4 intentionally invalid image\n")
    (FIXTURES / "扩展名.txt").write_text("Intentional unsupported extension\n", encoding="utf-8", newline="\n")

    source = photo.relative_to(FIXTURES).as_posix()
    common = dict(image_path="logo.png", trim=False, width_percent=20, opacity=67, margin=5)
    def case(id_, source_=source, exact=False, **settings):
        return dict(id=id_, source=source_, settings=dict(common, **settings), exact=exact)
    cases = [
        dict(case("fixed_transparent", exact=True), repeat=2, relative="男装/黑色"),
        case("top_left", exact=True, position="左上"),
        case("top_middle", exact=True, position="上中"),
        case("top_right", exact=True, position="右上"),
        case("middle_left", exact=True, position="左中"),
        case("center", exact=True, position="居中"),
        case("middle_right", exact=True, position="右中"),
        case("bottom_left", exact=True, position="左下"),
        case("bottom_middle", exact=True, position="下中"),
        case("free_clamped", exact=True, position="自由", x_percent=100, y_percent=0),
        case("tiled_odd", exact=True, tiled=True),
        case("right_angle", exact=True, angle=90),
        case("stretch_lanczos", width_percent=44.5, height_percent=5.5, position="下中"),
        case("rotate_bicubic", angle=-37, width_percent=43.8, position="自由", x_percent=98, y_percent=78),
        case("rotate_tiled", angle=29, width_percent=13.1, tiled=True, color="纯白"),
        case("white_removal", image_path="白底标.png", trim=True, remove_white=True, width_percent=32.7, color="纯黑"),
        case("tall", "长图.png", width_percent=49.8, height_percent=10.7, position="右中"),
        case("exif_to_png", "方向6.JPG", opacity=82, width_percent=30.8),
        case("lossy_jpeg", output_format="统一为 JPG", jpeg_quality=74, width_percent=55, angle=12),
        case("webp_metadata", "照片.webp", output_format="保持原格式", width_percent=32, jpeg_quality=89),
        case("text", kind="文字水印", text="AIXKOM Ag 2026", width_percent=71.5, position="居中", color="纯白", opacity=92),
        dict(id="thumbnail", source=source, preview_max=128),
        dict(id="thumbnail_exif", source="方向6.JPG", preview_max=96),
        dict(id="multi", source=source, relative="细节", folder="款式甲", category="备选/图",
             marks=[
                 dict(id="cyan", name="品牌/A", exact=True, settings=dict(common, position="左上", opacity=100)),
                 dict(id="black", name="品牌_A", settings=dict(common, position="自由", x_percent=79, y_percent=60,
                                                             width_percent=39, height_percent=21, color="纯黑", image_path="白底标.png", remove_white=True)),
             ]),
        case("unsupported", "扩展名.txt"),
        case("animated", "动图.png"),
        case("broken", "坏图.png"),
        case("transparent_mark", image_path="透明标.png"),
        case("missing_mark", image_path="不存在.png"),
        dict(case("invalid_relative"), relative="../outside"),
    ]
    json_file(FIXTURES / "cases.json", cases)


def make_supplement(fixtures):
    fixtures.mkdir()
    for name in ("logo.png", "DejaVuSans.ttf"):
        shutil.copyfile(FIXTURES / name, fixtures / name)
    gradient((801, 601)).save(fixtures / "text.png")
    exif = Image.Exif()
    exif[271] = "R4c Synthetic Camera"
    assert exif.tobytes().startswith(b"Exif\0\0")
    icc = bytearray(ImageCms.ImageCmsProfile(ImageCms.createProfile("sRGB")).tobytes())
    icc[24:36] = struct.pack(">6H", 2026, 1, 1, 0, 0, 0)
    source = gradient((801, 601), seed=23)
    common = dict(image_path="logo.png", trim=False, width_percent=27, opacity=67, margin=5)
    cases = []
    for label, quality, metadata in (
        ("exif", 60, {}),
        ("exif_icc", 85, dict(icc_profile=bytes(icc))),
        ("exif_icc_dpi", 100, dict(icc_profile=bytes(icc), dpi=(144, 120))),
    ):
        path = f"{label}.png"
        source.save(fixtures / path, exif=exif, **metadata)
        cases.append(dict(id=f"jpeg_{label}_q{quality}", source=path, file_exact=True,
                          settings=dict(common, output_format="统一为 JPG", jpeg_quality=quality)))
    large = Image.Exif()
    large[37510] = b"x" * 65502
    assert len(large.tobytes()) == 65534
    Image.new("RGBA", (31, 25), (33, 75, 90, 177)).save(fixtures / "large_exif.png", exif=large)
    cases.append(dict(id="jpeg_exif_too_long", source="large_exif.png",
                      settings=dict(common, output_format="统一为 JPG", jpeg_quality=85)))

    hundred = "012345!?-." * 10
    assert len(hundred) == 100
    for label, text, size, width in (
        ("multiline", "AVAWAY To\nLine 2: 09!?\nFinal, 3.14", 96, 30),
        ("kerning", "AVAWAY To", 160, 56),
        ("punctuation", "09:58 / 3.14!? (A-Z)", 96, 44),
        ("hundred", hundred, 160, 90),
    ):
        cases.append(dict(id=f"text_{label}_{size}", source="text.png", font_size=size,
                          settings=dict(common, kind="文字水印", text=text, width_percent=width,
                                        color="纯白", position="居中")))
    json_file(fixtures / "cases.json", cases)


def case_rows(output, data_root, fixtures=FIXTURES):
    import desktop
    import watermark_core as core

    cases = json.loads((fixtures / "cases.json").read_text(encoding="utf-8"))
    rows = []

    def settings(values):
        values = dict(values)
        if "image_path" in values:
            values["image_path"] = str(fixtures / values["image_path"])
        return core.Settings(**values)

    def report(id_, path, layout=None):
        with Image.open(path) as saved:
            row = dict(id=id_, path=path.relative_to(output).as_posix(), size=list(saved.size))
        if layout is not None:
            mark, x, y = layout
            row["layout"] = [x, y, *mark.size]
        rows.append(row)

    def blocked(*_args, **_kwargs):
        raise AssertionError("Network unavailable in R4 fixture run")

    def failure(exc):
        if isinstance(exc, UnidentifiedImageError):
            return "decode"
        for fragment, code in (
            ("仅支持 JPG", "unsupported"), ("不支持动态", "animated"), ("完全透明", "transparent"),
            ("水印图片不存在", "missing_mark"), ("输入目录结构无效", "relative_dir"),
        ):
            if fragment in str(exc):
                return code
        if isinstance(exc, OSError):
            return "io"
        raise exc

    font = fixtures / "DejaVuSans.ttf"
    with patch.dict(os.environ, {"LOCALAPPDATA": str(data_root), "APPDATA": str(data_root)}), \
         patch.object(socket.socket, "connect", blocked), patch.object(socket.socket, "connect_ex", blocked), \
         patch.object(desktop, "BUILTIN", fixtures / "logo.png"), \
         patch.object(core, "_chinese_font", lambda size: ImageFont.truetype(str(font), size)):
        api = desktop.AppApi(data_root=data_root, engine_path=data_root / "no-engine")
        for case in cases:
            id_ = case["id"]
            target = output / id_
            source = fixtures / case["source"]
            entry = core.Entry(str(source), case.get("relative", ""))
            if "preview_max" in case:
                image, _ = core.open_source(entry.path, case["preview_max"])
                target.mkdir(parents=True)
                path = target / "缩略图.png"
                image.save(path)
                report(id_, path)
                continue
            if "marks" in case:
                inputs = []
                for mark in case["marks"]:
                    imported = api._import_watermarks([fixtures / mark["settings"]["image_path"]], mark["name"])
                    library_id = imported["selected_id"]
                    inputs.append(dict(mark["settings"], watermark_id=library_id))
                resolved = api._batch_watermark_configs(dict(watermark_configs=inputs))
                for mark, values in zip(case["marks"], resolved, strict=True):
                    s = api._watermark_settings(values)
                    base = core.prepare_watermark(s)
                    group = api._output_group(dict(import_root="synthetic", import_folder_group=case["folder"],
                                                   category=case["category"]), values)
                    path = core.export_one(entry, str(target / group), base, s)
                    image, _ = core.open_source(entry.path)
                    report(f"{id_}:{mark['id']}", path, core.watermark_layout(image.size, base, s))
                continue
            repeat = case.get("repeat")
            if repeat:
                directory = target / entry.relative_dir
                directory.mkdir(parents=True)
                sentinel = directory / (source.stem + "_水印.png")
                sentinel.write_bytes(b"KEEP EXISTING")
            for n in range(repeat or 1):
                key = f"{id_}:{n + 1}" if repeat else id_
                try:
                    s = settings(case["settings"])
                    with patch.object(core, "_chinese_font",
                                      lambda size: ImageFont.truetype(str(font), case.get("font_size", size))):
                        base = core.prepare_watermark(s)
                    path = core.export_one(entry, str(target), base, s)
                    image, _ = core.open_source(entry.path)
                    report(key, path, core.watermark_layout(image.size, base, s))
                except (ValueError, OSError) as exc:
                    if str(exc) == "EXIF data is too long":
                        rows.append(dict(id=key, error=type(exc).__name__, message=str(exc)))
                    else:
                        rows.append(dict(id=key, error=failure(exc)))
            if repeat:
                rows.append(dict(id=f"{id_}:existing", preserved=sentinel.read_bytes() == b"KEEP EXISTING"))
    return rows


def golden():
    make_fixtures()
    with tempfile.TemporaryDirectory(dir=TARGET, prefix="baseline-") as temp:
        temp = Path(temp)
        output = temp / "output"
        rows = case_rows(output, temp / "app-data")
        for row in rows:
            if "path" not in row:
                continue
            relative = row["path"]
            path = output / relative
            row["sha256"] = digest(path)
            row["bytes"] = path.stat().st_size
            row["committed"] = row["bytes"] <= 2 * 1024 * 1024
            if row["committed"]:
                dest = GOLDEN / relative
                dest.parent.mkdir(exist_ok=True, parents=True)
                shutil.copyfile(path, dest)
        json_file(GOLDEN / "outputs.json", rows)
    fixtures = sorted(p for p in FIXTURES.rglob("*") if p.is_file() and "benchmark" not in p.parts)
    json_file(GOLDEN / "inputs.json", {
        "baseline": "ee4e1a7",
        "python": sys.version.split()[0],
        "pillow": Image.__version__,
        "fixtures": {str(path.relative_to(FIXTURES).as_posix()): digest(path) for path in fixtures},
    })


def rgba(path):
    with Image.open(path) as image:
        return image.convert("RGBA"), (image.getexif().get(274), image.getexif().get(271),
                                       image.info.get("icc_profile"), image.info.get("dpi"))



def psnr(reference, decoded):
    channel_rms = ImageStat.Stat(ImageChops.difference(reference, decoded)).rms
    mse = sum(value**2 for value in channel_rms) / len(channel_rms)
    return 10 * math.log10(255**2 / mse) if mse else math.inf


def text_ssim(left, right):
    """Mean channel SSIM, with an 11-pixel Gaussian window and edge extension."""
    width, height = left.size
    window = [(dx, dy, math.exp(-(dx*dx + dy*dy) / (2 * 1.5**2)))
              for dy in range(-5, 6) for dx in range(-5, 6)]
    weight_sum = sum(weight for _, _, weight in window)
    window = [(dx, dy, weight / weight_sum) for dx, dy, weight in window]
    c1, c2 = (0.01 * 255)**2, (0.03 * 255)**2
    values = []
    for channel_a, channel_b in zip(left.split(), right.split(), strict=True):
        a, b = channel_a.load(), channel_b.load()
        for y in range(height):
            for x in range(width):
                ma = mb = aa = ab = bb = 0.0
                for dx, dy, weight in window:
                    point = (max(0, min(width - 1, x + dx)), max(0, min(height - 1, y + dy)))
                    v, w = a[point], b[point]
                    ma += weight * v
                    mb += weight * w
                    aa += weight * v * v
                    ab += weight * v * w
                    bb += weight * w * w
                values.append(((2 * ma * mb + c1) * (2 * (ab - ma * mb) + c2)) /
                              ((ma*ma + mb*mb + c1) * (aa - ma*ma + bb - mb*mb + c2)))
    return sum(values) / len(values)


def text_preview(left, right, box, font, report):
    gap, header, scale = 12, 32, 3
    left, right = (image.crop(box) for image in (left, right))
    width, height = (value * scale for value in left.size)
    preview = Image.new("RGB", (2 * width + 3 * gap, height + header + gap), "#252a34")
    draw = ImageDraw.Draw(preview)
    for index, (image, label) in enumerate(((left, "Pillow 13.0.0"), (right, "Rust + FreeType"))):
        panel = Image.new("RGBA", image.size, "white")
        panel.alpha_composite(image)
        x = gap + index * (width + gap)
        draw.text((x, 6), label, fill="white", font=ImageFont.truetype(str(font), 15))
        preview.paste(panel.convert("RGB").resize((width, height), Image.Resampling.NEAREST), (x, header))
    preview.save(report / "text-side-by-side.png")


def alternative(case, fixtures, report, output, left, right, expected_path, other_path):
    import watermark_core as core

    font = fixtures / "DejaVuSans.ttf"
    values = dict(case["settings"])
    if "image_path" in values:
        values["image_path"] = str(fixtures / values["image_path"])
    settings = core.Settings(**values)
    clean, _ = core.open_source(str(fixtures / case["source"]))
    with patch.object(core, "_chinese_font",
                      lambda size: ImageFont.truetype(str(font), case.get("font_size", size))):
        base = core.prepare_watermark(settings)
    rust, _ = rgba(output / case["id"] / "comparison-rgba.png")
    if expected_path.suffix == ".jpg":
        reference = core.apply_watermark(clean, base, settings)
        rgba_equal = reference.size == rust.size and reference.tobytes() == rust.tobytes()
        flatten = Image.new("RGB", reference.size, "white")
        flatten.paste(reference, mask=reference.getchannel("A"))
        python_psnr, rust_psnr = (psnr(flatten, image.convert("RGB")) for image in (left, right))
        psnr_delta = 0.0 if python_psnr == rust_psnr else abs(python_psnr - rust_psnr)
        python_bytes, rust_bytes = (path.stat().st_size for path in (expected_path, other_path))
        size_delta = (rust_bytes - python_bytes) / python_bytes
        return dict(id=case["id"], status="pass" if rgba_equal and psnr_delta <= 0.5 and abs(size_delta) <= 0.10 else "fail",
                    pre_encode_rgba_equal=rgba_equal, psnr_python_db=python_psnr, psnr_rust_db=rust_psnr,
                    psnr_delta_db=psnr_delta, bytes_python=python_bytes, bytes_rust=rust_bytes,
                    relative_size_delta=size_delta)
    reference = core.apply_watermark(Image.new("RGBA", clean.size), base, settings)
    python_box, rust_box = reference.getbbox(), rust.getbbox()
    if not python_box or not rust_box:
        return dict(id=case["id"], status="fail", glyph_box_python=python_box, glyph_box_rust=rust_box)
    box_error = max(abs(a - b) for a, b in zip(python_box, rust_box, strict=True))
    union = tuple((min if index < 2 else max)(a, b)
                  for index, (a, b) in enumerate(zip(python_box, rust_box, strict=True)))
    left_crop, right_crop = left.crop(union), right.crop(union)
    score = 1.0 if left_crop.tobytes() == right_crop.tobytes() else text_ssim(left_crop, right_crop)
    preview = {}
    if case["id"] == "text":
        text_preview(left, right, union, font, report)
        preview["side_by_side"] = "text-side-by-side.png"
    return dict(id=case["id"], status="pass" if box_error <= 1 and score >= 0.98 else "fail",
                glyph_box_python=python_box, glyph_box_rust=rust_box, glyph_box_error_px=box_error,
                comparison_region=union, ssim=score, **preview)


def compare(binary, report, supplement=False):
    import watermark_core as core
    report.mkdir(parents=True, exist_ok=True)
    evidence = []
    alternatives = []
    with tempfile.TemporaryDirectory(dir=TARGET, prefix="rust-") as work:
        work = Path(work)
        output = work / "output"
        if supplement:
            fixtures = work / "fixtures"
            make_supplement(fixtures)
            golden_dir = work / "pillow"
            expected = case_rows(golden_dir, work / "app-data", fixtures)
            for row in expected:
                if "path" in row:
                    row.update(sha256=digest(golden_dir / row["path"]), committed=True)
            assert next(row for row in expected if row["id"] == "jpeg_exif_too_long") == {
                "id": "jpeg_exif_too_long", "error": "ValueError", "message": "EXIF data is too long",
            }
        else:
            fixtures = FIXTURES
            golden_dir = GOLDEN
            inputs = json.loads((golden_dir / "inputs.json").read_text(encoding="utf-8"))
            for relative, expected_hash in inputs["fixtures"].items():
                if digest(fixtures / relative) != expected_hash:
                    raise RuntimeError(f"Fixture digest mismatch: {relative}")
            expected = json.loads((golden_dir / "outputs.json").read_text(encoding="utf-8"))
        cases = {case["id"]: case for case in json.loads((fixtures / "cases.json").read_text(encoding="utf-8"))}
        capture = subprocess.check_output([binary, "cases", fixtures, output], encoding="utf-8")
        rows = json.loads(capture)
        actual = {row["id"]: row for row in rows}
        if len(actual) != len(rows) or set(actual) != {row["id"] for row in expected}:
            raise RuntimeError("Missing, duplicate, or unexpected Rust cases")
        for expected_row in expected:
            id_ = expected_row["id"]
            row = actual[id_]
            if "path" not in expected_row:
                status = "match" if row == expected_row else "fail"
                evidence.append(dict(id=id_, status=status, python=expected_row, rust=row))
                continue
            if "path" not in row or row["size"] != expected_row["size"]:
                evidence.append(dict(id=id_, status="fail", python=expected_row, rust=row))
                continue
            case = cases[id_.split(":")[0]]
            expected_path = golden_dir / expected_row["path"]
            if not expected_row["committed"]:
                regen = work / "regenerated"
                if not regen.exists():
                    case_rows(regen, work / "app-data", fixtures)
                expected_path = regen / expected_row["path"]
            if digest(expected_path) != expected_row["sha256"]:
                raise RuntimeError(f"Golden file digest mismatch: {expected_path}")
            other_path = output / row["path"]
            left, left_meta = rgba(expected_path)
            right, right_meta = rgba(other_path)
            if left.size != tuple(expected_row["size"]) or right.size != left.size:
                evidence.append(dict(id=id_, status="fail", python=expected_row, rust=row, decoded_size=list(right.size)))
                continue
            exif_matches = left_meta[:2] == right_meta[:2]
            icc_matches = left_meta[2] == right_meta[2]
            dpi_matches = (left_meta[3] == right_meta[3] or (
                left_meta[3] is not None and right_meta[3] is not None
                and max(abs(a - b) for a, b in zip(left_meta[3], right_meta[3], strict=True)) <= 0.03))
            delta = ImageChops.difference(left, right)
            max_delta = delta.getchannel("R")
            for channel in ("G", "B", "A"):
                max_delta = ImageChops.lighter(max_delta, delta.getchannel(channel))
            histogram = max_delta.histogram()
            fraction = sum(histogram[:3]) / sum(histogram)
            exact = histogram[0] == sum(histogram)
            position = None
            if "layout" in row:
                position = max(abs(a - b) for a, b in zip(expected_row["layout"], row["layout"], strict=True))
            bounds = None
            if expected_path.suffix == ".png" and "layout" in row:
                clean, _ = core.open_source(str(fixtures / case["source"]))
                boxes = [ImageChops.difference(image, clean).getbbox(alpha_only=False) for image in (left, right)]
                bounds = max(abs(a - b) for a, b in zip(*boxes, strict=True)) if all(boxes) else (0 if boxes[0] == boxes[1] else None)
                # A codec can change the unchanged JPEG background. Use the layout
                # rectangle for that case and report decoded difference bounds separately.
                if Path(case["source"]).suffix.lower() == ".png":
                    position = max(position, bounds) if bounds is not None else float("inf")
            aligned = ("layout" in expected_row) == ("layout" in row) and (position is None or position <= 1)
            requires_exact = case.get("exact", False)
            if "marks" in case:
                requires_exact = any(id_.endswith(":" + mark["id"]) and mark.get("exact", False) for mark in case["marks"])
            metadata_matches = exif_matches and icc_matches and dpi_matches
            name_matches = row["path"] == expected_row["path"]
            ok = aligned and name_matches and metadata_matches and (exact if requires_exact else fraction >= 0.999)
            status = ("exact" if exact else "within") if ok else "fail"
            check = dict(id=id_, status=status, size=row["size"], path=row["path"],
                         layout_python=expected_row.get("layout"), layout_rust=row.get("layout"),
                         position_error=position if position != float("inf") else "missing bounds", changed_bounds_error=bounds,
                         rgba_le_2=fraction, max_channel_error=max_delta.getextrema()[1],
                         name_matches=name_matches, exif_matches=exif_matches, icc_matches=icc_matches,
                         dpi_matches=dpi_matches, rust_sha256=digest(other_path))
            if case.get("file_exact"):
                check["pillow_sha256"] = expected_row["sha256"]
                check["file_sha256_matches"] = check["rust_sha256"] == check["pillow_sha256"]
                ok = ok and check["file_sha256_matches"]
                check["status"] = status if ok else "fail"
            heatmap = f"{id_.replace(':', '_')}-heatmap.png"
            if ok:
                (report / heatmap).unlink(missing_ok=True)
            else:
                shade = max_delta.point(lambda value: min(255, value * 5))
                Image.merge("RGB", (shade, max_delta, Image.new("L", shade.size))).save(report / heatmap)
                check["heatmap"] = heatmap
            evidence.append(check)
            if id_ in {"lossy_jpeg", "text"} or supplement:
                alternatives.append(alternative(case, fixtures, report, output, left, right, expected_path, other_path))
    prefix = "comparison-r4c" if supplement else "comparison"
    json_file(report / f"{prefix}.json", evidence)
    json_file(report / f"{prefix}-alternative.json", alternatives)
    for row in evidence:
        print(f"{row['id']}: {row['status']}" + (f" ({row['rgba_le_2']:.4%} <= 2)" if "rgba_le_2" in row else ""))


    return all(row["status"] != "fail" for row in evidence) and (
        not supplement or all(row["status"] == "pass" for row in alternatives)
    )


def peak_bytes():
    if os.name != "nt":
        return None
    class Counters(ctypes.Structure):
        _fields_ = [("size", wintypes.DWORD), ("faults", wintypes.DWORD)] + [
            (name, ctypes.c_size_t) for name in ("peak", "current", "peak_paged", "paged", "peak_pool",
                                                "pool", "pagefile", "peak_pagefile")
        ]
    handle = ctypes.windll.kernel32.GetCurrentProcess
    handle.restype = wintypes.HANDLE
    proc = ctypes.windll.psapi.GetProcessMemoryInfo
    proc.argtypes = [wintypes.HANDLE, ctypes.POINTER(Counters), wintypes.DWORD]
    proc.restype = wintypes.BOOL
    counters = Counters()
    counters.size = ctypes.sizeof(counters)
    return counters.peak if proc(handle(), ctypes.byref(counters), counters.size) else None


def bench_python(output):
    import watermark_core as core
    settings = replace(core.Settings(), image_path=str(FIXTURES / "logo.png"), width_percent=26.7, opacity=73)
    start = time.perf_counter()
    base = core.prepare_watermark(settings)
    for n in range(100):
        core.export_one(core.Entry(str(FIXTURES / "benchmark" / f"样本{n:03}.png")), str(output), base, settings)
    print(json.dumps(dict(count=100, seconds=time.perf_counter() - start, peak_bytes=peak_bytes())))


def benchmark(binary):
    import platform
    folder = FIXTURES / "benchmark"
    folder.mkdir(exist_ok=True)
    for number in range(100):
        gradient((800, 600), number).save(folder / f"样本{number:03}.png")
    report = dict(machine=platform.platform(), dimensions=[800, 600], count=100,
                  python_version=sys.version.split()[0], pillow=Image.__version__,
                  input_bytes=sum(p.stat().st_size for p in folder.glob("*.png")), samples=[])
    with tempfile.TemporaryDirectory(dir=TARGET, prefix="bench-") as tmp:
        tmp = Path(tmp)
        for number in range(3):
            run = {}
            commands = [("python", [sys.executable, "-I", "-B", __file__, "bench-python", tmp / f"py-{number}"]),
                        ("rust", [binary, "bench", FIXTURES, tmp / f"rs-{number}"])]
            for name, command in commands[::(-1 if number % 2 else 1)]:
                run[name] = json.loads(subprocess.check_output(command, encoding="utf-8"))
            report["samples"].append(run)
            print(run)
    json_file(REPORT / "performance.json", report)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("mode", choices=("golden", "compare", "supplement", "bench", "bench-python"))
    parser.add_argument("path", nargs="?", type=Path, default=TARGET / "x86_64-pc-windows-msvc" / "release" / "examples" / "r04_compare.exe")
    parser.add_argument("--report-dir", type=Path, default=REPORT)
    args = parser.parse_args()
    for directory in (TARGET, GOLDEN, REPORT):
        directory.mkdir(exist_ok=True)
    if args.mode == "golden":
        golden()
    elif args.mode in {"compare", "supplement"}:
        if not compare(args.path.resolve(), args.report_dir.resolve(), supplement=args.mode == "supplement"):
            raise SystemExit(1)
    elif args.mode == "bench":
        benchmark(args.path.resolve())
    else:
        bench_python(args.path)


if __name__ == "__main__":
    main()
