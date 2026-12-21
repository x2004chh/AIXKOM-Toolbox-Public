"""Check the actual pixels from the batch-watermark editor and the published compressor."""
import base64
import io
import sys
import tempfile
import unittest
from pathlib import Path

from PIL import Image, ImageChops

PROJECT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PROJECT / 'source'))
from desktop import AppApi


def red_bounds(image):
    red, green, _ = image.convert('RGB').split()
    return ImageChops.subtract(red, green).point(lambda v: 255 if v > 110 else 0).getbbox()


class WatermarkContentFrameTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix='aixkom-content-frame-')
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.api = AppApi(data_root=self.root / 'settings')
        source = self.root / '商品竖图.png'
        Image.new('RGB', (300, 400), (65, 65, 65)).save(source)
        self.item_id = self.api.import_paths([str(source)])['items'][0]['id']
        logo = self.root / '红标.png'
        Image.new('RGBA', (80, 40), (238, 20, 20, 255)).save(logo)
        self.brand = self.api._import_watermarks([logo], '红标')['selected_id']
        square = next(r for r in self.api.bootstrap()['rules']
                      if r['platform_code'] == 'douyin' and r['width'] == r['height'])
        self.assertIn('rules', self.api.update_rule(square['key'], 800, 800, 2000))
        self.options = {'rule_keys': [square['key']], 'output_mode': 'platform',
                        'watermark_mode': 'both', 'fit_mode': 'contain', 'padding': 'solid'}

    def preview(self, tool, config):
        result = self.api.preview(self.item_id, tool, config)
        self.assertNotIn('error', result)
        raw = base64.b64decode(result['url'].split(',', 1)[1])
        with Image.open(io.BytesIO(raw)) as bitmap:
            return bitmap.convert('RGB')

    def check_position(self, position, **settings):
        mark = {'watermark_id': self.brand, 'width_percent': 20, 'height_percent': 8,
                'aspect_locked': False, 'margin': 3, 'position': position, 'opacity': 100, **settings}
        batch = self.preview('watermark', mark)
        left, top, right, bottom = red_bounds(batch)
        # A 300x400 photo is displayed at 600x800 in the 800x800 square.
        expected = (100 + 2 * left, 2 * top, 100 + 2 * right, 2 * bottom)
        self.api.save_session({'watermark': mark})
        preview = self.preview('compressor', self.options)
        self.assertEqual(preview.size, (800, 800))
        start = self.api.start_export('compressor', self.options, str(self.root / '输出'))
        self.assertEqual(start, {'ok': True})
        self.api._worker.join(30)
        progress = self.api.progress()
        self.assertFalse(progress['running'])
        self.assertEqual(progress['failures'], [])
        self.assertEqual(len(progress['results']), 2)
        variants = {r['watermark_variant']: Path(r['path']) for r in progress['results']}
        with Image.open(variants['without']) as clean:
            self.assertIsNone(red_bounds(clean))
            self.assertGreater(min(clean.convert('RGB').getpixel((10, 400))), 240)
            self.assertLess(max(clean.convert('RGB').getpixel((400, 400))), 90)
        with Image.open(variants['with']) as marked:
            export_bounds = red_bounds(marked)
            self.assertEqual(marked.size, (800, 800))
        self.assertIsNotNone(export_bounds)
        self.assertEqual(red_bounds(preview), export_bounds, 'Cached preview and actual export must agree')
        for side, actual in zip(expected, export_bounds):
            self.assertAlmostEqual(side, actual, delta=2, msg=f'{position}: expected {expected}, got {export_bounds}')
        self.assertGreaterEqual(export_bounds[0], 100)
        self.assertLessEqual(export_bounds[2], 700)

    def test_left_then_right_uses_latest_batch_settings_for_preview_and_export(self):
        # Intentionally reuse the same photo and compressor options so a stale preview cache fails.
        for position in ['左中', '右中']:
            with self.subTest(position=position):
                self.check_position(position)

    def test_dragged_mark_at_right_edge_keeps_source_relative_clamping(self):
        self.check_position('自由', x_percent=98, y_percent=72)
