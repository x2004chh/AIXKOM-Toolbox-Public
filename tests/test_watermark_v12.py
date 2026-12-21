"""v1.2 resize, lossless pixels, migration, estimates and variant-aware jobs."""
import base64
import copy
import hashlib
import io
import json
import random
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest.mock import patch

from PIL import Image, ImageChops

PROJECT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PROJECT / 'source'))
import desktop
from watermark_core import Settings, apply_watermark, open_source, prepare_watermark, watermark_dimensions


def image_url(url):
    return Image.open(io.BytesIO(base64.b64decode(url.split(',', 1)[1]))).convert('RGBA')


class V12Tests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='aixkom-v12-')
        self.root = Path(self.temp.name)
        self.sources = self.root / '8805'
        self.sources.mkdir()
        self.source = self.sources / '正面.jpg'
        rng = random.Random(2026)
        raw = Image.frombytes('RGB', (400, 300), rng.randbytes(400 * 300 * 3))
        raw.save(self.source, quality=92)
        self.mark = self.root / '品牌.png'
        Image.new('RGBA', (80, 40), (245, 30, 25, 255)).save(self.mark)
        self.api = desktop.AppApi(data_root=self.root / 'settings')
        self.api.import_paths([str(self.sources)])
        self.item = self.api.bootstrap()['items'][0]
        self.output = self.root / 'AIXKOM输出'
        self.wm = {'image_path': str(self.mark), 'width_percent': 20.5, 'height_percent': None,
                   'position': '右下', 'opacity': 100, 'margin': 0}

    def tearDown(self):
        if self.api._worker and self.api._worker.is_alive():
            self.api.stop_export(); self.api._worker.join(20)
        self.temp.cleanup()

    def finish(self):
        self.api._worker.join(30)
        self.assertFalse(self.api._worker.is_alive())
        return self.api.progress()

    def config(self, **updates):
        rules = [r['key'] for r in self.api.bootstrap()['rules'] if r['platform_code'] == 'douyin'][:2]
        return {'rule_keys': rules, 'output_mode': 'platform', 'watermark': self.wm,
                'watermark_mode': 'both', 'compression_target': 'percent', 'target_percent': 50,
                'item_ids': [self.item['id']], **updates}

    def test_independent_fractional_resize_and_natural_aspect(self):
        mark = Image.open(self.mark)
        s = Settings(**dict(self.wm, width_percent=12.75))
        self.assertEqual(watermark_dimensions((400, 300), mark, s), (51, 26))
        s = Settings(**dict(self.wm, width_percent=12.75, height_percent=9.25))
        self.assertEqual(watermark_dimensions((400, 300), mark, s), (51, 28))
        stretched = apply_watermark(Image.new('RGBA', (400, 300)), mark, s)
        self.assertEqual(stretched.getbbox(), (349, 272, 400, 300))
        self.assertEqual(self.api._watermark_settings(dict(self.wm, width_percent=0.5)).width_percent, 0.5)

    def test_preview_contains_unrotated_full_alpha_source_and_raw_geometry(self):
        config = dict(self.wm, width_percent=25.25, height_percent=10.5, angle=35, opacity=37)
        preview = self.api.preview(self.item['id'], 'watermark', config)
        mark = preview['mark']
        source = image_url(mark['source_url'])
        self.assertEqual(source.size, (80, 40))
        self.assertEqual(source.getpixel((40, 20))[3], 255)
        self.assertEqual(mark['source_aspect'], 2)
        self.assertAlmostEqual(mark['raw_width'], 101 / 400)
        self.assertAlmostEqual(mark['raw_height'], 32 / 300)
        self.assertAlmostEqual(mark['center_x'], mark['left'] + mark['width'] / 2)
        self.assertLessEqual(image_url(mark['url']).getextrema()[3][1], 95)

    def test_default_jpeg_to_png_preserves_dimensions_and_uncovered_decoded_pixels(self):
        original_digest = hashlib.sha256(self.source.read_bytes()).hexdigest()
        original, _ = open_source(str(self.source))
        self.assertEqual(self.api.start_export('watermark', self.wm, str(self.output)), {'ok': True})
        result = self.finish()['results'][0]
        path = Path(result['path'])
        self.assertEqual(path.parent, self.output / '批量添加水印' / '品牌' / '8805')
        with Image.open(path) as saved:
            self.assertEqual(saved.format, 'PNG')
            self.assertEqual(saved.size, original.size)
            actual = saved.convert('RGBA')
        # The entire left 300 pixels are outside the bottom-right watermark.
        self.assertIsNone(ImageChops.difference(actual.crop((0, 0, 300, 300)), original.crop((0, 0, 300, 300))).getbbox())
        expected = apply_watermark(original, prepare_watermark(Settings(**self.wm)), Settings(**self.wm))
        self.assertEqual(actual.tobytes(), expected.tobytes())
        self.assertEqual(hashlib.sha256(self.source.read_bytes()).hexdigest(), original_digest)

    def test_lossless_exif_orientation_and_explicit_legacy_jpeg(self):
        im = Image.new('RGB', (60, 100), (20, 80, 120)); exif = im.getexif(); exif[274] = 6
        im.save(self.source, exif=exif)
        self.api.start_export('watermark', self.wm, str(self.output))
        path = self.finish()['results'][0]['path']
        with Image.open(path) as saved:
            self.assertEqual(saved.size, (100, 60)); self.assertNotIn(274, saved.getexif())
        self.api.start_export('watermark', dict(self.wm, output_format='保持原格式'), str(self.output))
        path = self.finish()['results'][0]['path']
        with Image.open(path) as saved:
            self.assertEqual(saved.format, 'JPEG')

    def test_session_migration_happens_once_and_preserves_explicit_new_choices(self):
        state = self.root / 'settings' / 'session.json'
        legacy = {'watermark': dict(self.wm, output_format='保持原格式', jpeg_quality=95),
                  'compressor': {'watermark': {'enabled': False}, 'rule_keys': ['saved-rule']}}
        desktop.atomic_json(state, {'session': legacy})
        migrated = desktop.AppApi(data_root=state.parent).bootstrap()['session']
        self.assertEqual(migrated['schema_version'], 2)
        self.assertEqual(migrated['watermark']['output_format'], '无损 PNG（原尺寸）')
        self.assertEqual(migrated['compressor']['watermark_mode'], 'with')
        self.assertEqual(migrated['compressor']['rule_keys'], ['saved-rule'])
        migrated['watermark']['output_format'] = '统一为 JPG'
        migrated['compressor']['watermark_mode'] = 'without'
        self.api.save_session(migrated)
        self.assertEqual(desktop.AppApi(data_root=state.parent).bootstrap()['session'], migrated)
        explicit_old = desktop.AppApi._migrate_session({'watermark': {'output_format': '保持原格式', 'jpeg_quality': 88}})
        self.assertEqual(explicit_old['watermark']['output_format'], '保持原格式')

    def test_compressor_defaults_to_latest_watermark_and_new_layout(self):
        self.api.save_session({'watermark': dict(self.wm, width_percent=15.5), 'schema_version': 2})
        request = self.api._engine_request([self.item], {'output_mode': 'compression'}, str(self.output))
        self.assertEqual(request['settings']['watermark_mode'], 'with')
        self.assertEqual(request['settings']['output_layout'], 'commerce_v12')
        self.assertEqual(request['watermark']['width_percent'], 15.5)
        self.assertEqual(request['items'][0]['sku'], '8805')
        self.assertTrue(request['watermark']['enabled'])

    def test_estimate_uses_actual_largest_selected_file_and_caches_without_visual_side_effect(self):
        second = self.sources / '更大.png'
        Image.new('RGB', (2000, 2000), 'white').save(second)
        items = self.api.import_paths([str(second)])['items']
        cfg = self.config(item_ids=[i['id'] for i in items])
        calls = []
        def engine(request, *_):
            calls.append(request)
            return [{'type': 'result', 'watermark_variant': 'with', 'size_kb': 30,
                     'width': 1080, 'height': 1080, 'rule_key': cfg['rule_keys'][0], 'compliant': True}]
        self.api._preview_revision = 19
        with patch.object(self.api, '_execute_engine', side_effect=engine):
            first = self.api.compression_estimate(cfg)
            second_result = self.api.compression_estimate(cfg)
        self.assertEqual(first, second_result)
        self.assertEqual(len(calls), 1)
        self.assertEqual(calls[0]['operation'], 'estimate')
        self.assertEqual(first['source']['path'], str(self.source))
        self.assertEqual(first['original_kb'], self.source.stat().st_size / 1024)
        self.assertEqual(first['target_kb'], first['original_kb'] / 2)
        self.assertEqual(self.api._preview_revision, 19)
        self.assertFalse(self.output.exists())

    def test_real_engine_estimate_has_all_rule_variants_and_matches_export_limits(self):
        cfg = self.config()
        estimate = self.api.compression_estimate(cfg)
        self.assertNotIn('error', estimate, estimate)
        self.assertEqual(len(estimate['results']), 4)
        self.assertEqual({r['watermark_variant'] for r in estimate['results']}, {'with', 'without'})
        self.assertTrue(all(r['limit_kb'] <= estimate['target_kb'] for r in estimate['results']))
        self.assertFalse(self.output.exists())
        self.assertEqual(self.api.start_export('compressor', cfg, str(self.output)), {'ok': True})
        results = self.finish()['results']
        self.assertEqual(len(results), 4)
        for result in results:
            relative = Path(result['path']).relative_to(self.output)
            self.assertEqual(relative.parts[:2], ('商品图压缩', '品牌'))
            self.assertIn(relative.parts[2], ('有水印', '无水印'))
            self.assertEqual(relative.parts[3], '8805')
            estimated = next(r for r in estimate['results'] if r['rule_key'] == result['rule_key'] and r['watermark_variant'] == result['watermark_variant'])
            self.assertEqual(estimated['limit_kb'], result['limit_kb'])
            self.assertEqual(estimated['size_kb'], result['size_kb'])

    def test_percent_and_size_validation_rejects_nonfinite_values(self):
        for value in (0, 101, float('nan')):
            with self.assertRaises(ValueError): self.api._validate_compressor(self.config(target_percent=value))
        for value in (0, 101, float('inf')):
            with self.assertRaises(ValueError): self.api._watermark_settings(dict(self.wm, height_percent=value))

    def test_estimates_skip_obsolete_queued_changes_without_cancelling_preview(self):
        entered, release = threading.Event(), threading.Event()
        calls, responses = [], {}
        def engine(request, *_):
            calls.append(request['settings']['target_percent'])
            if len(calls) == 1:
                entered.set()
                if not release.wait(8): raise TimeoutError('estimate test gate')
            return [{'type': 'result', 'size_kb': 12, 'watermark_variant': 'with'}]
        def run(percent):
            responses[percent] = self.api.compression_estimate(self.config(target_percent=percent))
        threads = [threading.Thread(target=run, args=(p,)) for p in (50, 40, 30)]
        self.api._preview_revision = 24
        with patch.object(self.api, '_execute_engine', side_effect=engine):
            try:
                threads[0].start(); self.assertTrue(entered.wait(8))
                threads[1].start()
                deadline = time.monotonic() + 5
                while self.api._estimate_revision < 2 and time.monotonic() < deadline: time.sleep(.005)
                threads[2].start()
                deadline = time.monotonic() + 5
                while self.api._estimate_revision < 3 and time.monotonic() < deadline: time.sleep(.005)
            finally:
                release.set()
            for thread in threads: thread.join(10)
        self.assertEqual(calls, [50, 30])
        self.assertEqual(responses[50], {'cancelled': True})
        self.assertEqual(responses[40], {'cancelled': True})
        self.assertEqual(responses[30]['percent'], 30)
        self.assertEqual(self.api._preview_revision, 24)

    def test_real_percent_target_below_one_kb_keeps_precision_and_reports_unmet(self):
        Image.new('RGB', (40, 40), 'white').save(self.source, quality=92)
        cfg = self.config(output_mode='compression', watermark_mode='without', target_percent=1)
        estimate = self.api.compression_estimate(cfg)
        self.assertNotIn('error', estimate, estimate)
        expected = self.source.stat().st_size / 1024 / 100
        self.assertLess(expected, 1)
        self.assertAlmostEqual(estimate['target_kb'], expected)
        result = estimate['results'][0]
        self.assertLess(result['limit_kb'], 1)
        self.assertGreater(result['size_kb'], result['limit_kb'])
        self.assertFalse(result['compliant'])


if __name__ == '__main__':
    unittest.main()
