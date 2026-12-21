import errno
import sys
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path
from unittest.mock import patch

from PIL import Image

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "source"))
from watermark_core import Entry, Settings, _publish_posix, apply_watermark, export_one, open_source, prepare_watermark


class WatermarkTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.mark_file = self.root / "logo.png"
        mark = Image.new("RGBA", (100, 60), (0, 0, 0, 0))
        mark.paste((255, 255, 255, 255), (20, 25, 80, 35))
        mark.save(self.mark_file)
        self.settings = Settings(image_path=str(self.mark_file), color="纯黑", width_percent=30,
                                 opacity=100, margin=5, position="右下")

    def tearDown(self):
        self.temp.cleanup()

    def test_publish_on_a_volume_without_hard_links_preserves_existing_images(self):
        temp = self.root / "working.tmp"
        temp.write_bytes(b"completed image")
        existing = self.root / "photo.png"
        existing.write_bytes(b"existing image")
        target = self.root / "photo_2.png"
        with patch('watermark_core.os.link', side_effect=OSError(errno.ENOTSUP, 'hard links unsupported')):
            with self.assertRaises(FileExistsError):
                _publish_posix(temp, existing)
            with patch('watermark_core.os.replace', side_effect=PermissionError()):
                with self.assertRaises(PermissionError):
                    _publish_posix(temp, target)
            self.assertFalse(target.exists())
            _publish_posix(temp, target)
        self.assertEqual(existing.read_bytes(), b'existing image')
        self.assertEqual(target.read_bytes(), b'completed image')
        self.assertFalse(temp.exists())

    def test_transparent_padding_position_and_relative_size(self):
        mark = prepare_watermark(self.settings)
        self.assertEqual(mark.size, (60, 10))
        img = Image.new("RGB", (200, 100), "white")
        result = apply_watermark(img, mark, self.settings)
        self.assertEqual(result.size, (200, 100))
        self.assertEqual(result.getpixel((140, 90)), (0, 0, 0, 255))
        self.assertEqual(result.getpixel((50, 50)), (255, 255, 255, 255))

    def test_tiled_and_centered_modes(self):
        mark = prepare_watermark(self.settings)
        image = Image.new("RGB", (300, 300), "white")
        tiled = apply_watermark(image, mark, replace(self.settings, tiled=True, angle=-20))
        self.assertNotEqual(tiled.tobytes(), image.convert("RGBA").tobytes())
        centered = apply_watermark(image, mark, replace(self.settings, position="居中"))
        self.assertEqual(centered.getpixel((150, 150)), (0, 0, 0, 255))

    def test_separate_output_collision_and_alpha_preserved(self):
        source = self.root / "商品.png"
        Image.new("RGBA", (120, 90), (100, 140, 180, 128)).save(source)
        before = source.read_bytes()
        logo = prepare_watermark(self.settings)
        entry = Entry(str(source), "男装/黑色")
        out1 = export_one(entry, str(self.root / "out"), logo, self.settings)
        out2 = export_one(entry, str(self.root / "out"), logo, self.settings)
        self.assertNotEqual(out1, out2)
        self.assertEqual(source.read_bytes(), before)
        self.assertEqual(out1.parent, self.root / "out" / "男装" / "黑色")
        with Image.open(out1) as saved:
            self.assertEqual(saved.size, (120, 90))
            self.assertEqual(saved.convert("RGBA").getpixel((0, 0))[3], 128)
        # Even if the source and output folder coincide, existing files are not overwritten.
        existing = self.root / "商品_水印.png"
        existing.write_bytes(b"do not overwrite")
        out3 = export_one(Entry(str(source)), str(self.root), logo, self.settings)
        self.assertEqual(existing.read_bytes(), b"do not overwrite")
        self.assertEqual(out3.name, "商品_水印_2.png")

    def test_exif_rotation_and_jpg_export(self):
        source = self.root / "侧向.jpg"
        exif = Image.Exif()
        exif[274] = 6
        Image.new("RGB", (80, 40), "#a9bfc1").save(source, exif=exif)
        image, metadata = open_source(str(source))
        self.assertEqual(image.size, (40, 80))
        mark = prepare_watermark(self.settings)
        legacy_settings = Settings(**{**self.settings.__dict__, 'output_format': '保持原格式'})
        result = export_one(Entry(str(source)), str(self.root / "out"), mark, legacy_settings)
        with Image.open(result) as saved:
            self.assertEqual(saved.size, (40, 80))
            self.assertNotIn(274, saved.getexif())
            self.assertEqual(saved.format, "JPEG")

    def test_white_background_removal_and_empty_watermark(self):
        bitmap = Image.new("RGB", (30, 20), "white")
        bitmap.paste("black", (10, 5, 20, 15))
        white_logo = self.root / "white-logo.jpg"
        bitmap.save(white_logo, quality=100)
        mark = prepare_watermark(replace(self.settings, image_path=str(white_logo), remove_white=True))
        self.assertLess(mark.width, 30)
        blank = self.root / "blank.png"
        Image.new("RGBA", (10, 10), (0, 0, 0, 0)).save(blank)
        with self.assertRaisesRegex(ValueError, "完全透明"):
            prepare_watermark(replace(self.settings, image_path=str(blank)))

    def test_chinese_text_watermark(self):
        settings = replace(self.settings, kind="文字水印", text="AIXKOM 男装")
        mark = prepare_watermark(settings)
        self.assertGreater(mark.width, mark.height)
        self.assertIsNotNone(mark.getchannel("A").getbbox())


if __name__ == "__main__":
    unittest.main()
