"""v1.3 separate-brand exports, independent settings and exact failed-pair retries."""
import copy
import hashlib
import json
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import patch

from PIL import Image, ImageChops

PROJECT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PROJECT / 'source'))
import desktop


class MultiWatermarkTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='aixkom-multi-')
        self.root = Path(self.temp.name)
        self.api = desktop.AppApi(data_root=self.root / 'settings')
        self.output = self.root / '导出'
        self.source_a = self.picture('款式甲/商品.png')
        self.source_b = self.picture('款式乙/细节/商品.png')
        self.items = self.api.import_paths([str(self.source_a.parent), str(self.source_b.parent.parent)])['items']
        self.api.update_item_notes([self.items[1]['id']], '已选主图')
        self.red = self.mark('红品牌', 'red')
        self.blue = self.mark('蓝品牌', 'blue')
        self.config = {'kind': '图片水印', 'watermark_id': self.red,
                       'watermark_ids': [self.red, self.blue], 'width_percent': 20,
                       'height_percent': None, 'opacity': 100, 'color': '保持原色',
                       'position': '自由', 'x_percent': 25, 'y_percent': 30,
                       'output_format': '无损 PNG（原尺寸）'}
        self.release_events = []

    def tearDown(self):
        for event in self.release_events:
            event.set()
        if self.api._worker and self.api._worker.is_alive():
            self.api.stop_export()
            self.api._worker.join(15)
        self.temp.cleanup()

    def picture(self, path):
        path = self.root / path
        path.parent.mkdir(parents=True, exist_ok=True)
        Image.new('RGB', (200, 100), (30, 60, 90)).save(path)
        return path

    def mark(self, name, color):
        path = self.root / (name + '.png')
        Image.new('RGBA', (20, 10), color).save(path)
        return self.api._import_watermarks([path], name)['selected_id']

    def independent(self):
        first = {k: v for k, v in self.config.items() if k != 'watermark_ids'}
        second = dict(first, watermark_id=self.blue, width_percent=40,
                      height_percent=40, x_percent=75, y_percent=65, opacity=50)
        return {'watermark_configs': [first, second]}

    def finish(self):
        self.api._worker.join(15)
        self.assertFalse(self.api._worker.is_alive())
        status = self.api.progress()
        self.assertFalse(status['running'])
        return status

    def export(self, config=None):
        response = self.api.start_export('watermark', config if config is not None else self.config, str(self.output))
        self.assertEqual(response, {'ok': True}, response)
        return self.finish()

    def assert_mark_pixels(self, result, bbox, color):
        with Image.open(result['path']) as exported, Image.open(result['source']) as source:
            image, source = exported.convert('RGB'), source.convert('RGB')
            self.assertEqual(image.size, source.size)
            self.assertEqual(ImageChops.difference(image, source).getbbox(), bbox)
            self.assertEqual(image.getpixel(((bbox[0] + bbox[2]) // 2, (bbox[1] + bbox[3]) // 2)), color)

    def test_two_images_two_brands_export_four_separate_real_images_and_source_folders(self):
        before = {str(p): hashlib.sha256(p.read_bytes()).hexdigest() for p in (self.source_a, self.source_b)}
        status = self.export()
        self.assertEqual((status['total'], status['done'], status['success']), (4, 4, 4))
        self.assertFalse(status['failures'])
        self.assertEqual(len(list(self.output.rglob('*.png'))), 4)
        for result in status['results']:
            brand = '红品牌' if result['watermark_id'] == self.red else '蓝品牌'
            self.assertEqual(result['watermark_name'], brand)
            expected = self.output / '批量添加水印' / brand
            if result['source'] == str(self.source_a):
                expected /= '款式甲'
            else:
                expected = expected / '款式乙' / '已选主图' / '细节'
            self.assertEqual(Path(result['path']).parent, expected)
            self.assert_mark_pixels(result, (30, 20, 70, 40), (255, 0, 0) if brand == '红品牌' else (0, 0, 255))
        self.assertEqual(before, {path: hashlib.sha256(Path(path).read_bytes()).hexdigest() for path in before})

    def test_independent_width_height_position_and_opacity_have_distinct_pixel_bounds(self):
        status = self.export(self.independent())
        self.assertEqual(status['success'], 4)
        for result in status['results']:
            if result['watermark_id'] == self.red:
                self.assert_mark_pixels(result, (30, 20, 70, 40), (255, 0, 0))
            else:
                self.assert_mark_pixels(result, (110, 45, 190, 85), (15, 30, 173))

    def test_each_brand_can_choose_its_own_output_format(self):
        config = self.independent()
        config['watermark_configs'][1].update(output_format='统一为 JPG', jpeg_quality=82)
        status = self.export(config)
        self.assertEqual(status['success'], 4)
        for result in status['results']:
            with Image.open(result['path']) as image:
                self.assertEqual(image.format, 'PNG' if result['watermark_id'] == self.red else 'JPEG')

    def test_duplicate_ids_deduplicate_in_order_but_duplicate_configs_are_rejected(self):
        config = dict(self.config, watermark_ids=[self.blue, self.red, self.blue, self.red])
        status = self.export(config)
        self.assertEqual(status['total'], 4)
        self.assertEqual([r['watermark_id'] for r in status['results']], [self.blue, self.red, self.blue, self.red])
        independent = self.independent()
        independent['watermark_configs'][1]['watermark_id'] = self.red
        result = self.api.start_export('watermark', independent, str(self.output))
        self.assertIn('只能选择一次', result['error'])

    def test_empty_unknown_and_malformed_selections_fail_before_creating_output(self):
        invalid = [dict(self.config, watermark_ids=value) for value in ([], ['unknown'], 'builtin', None, [3])]
        invalid += [{'watermark_configs': value} for value in ([], None, {}, [None], [{}], [{'watermark_id': 'unknown'}])]
        invalid += [dict(self.config, kind='文字水印'),
                    {'watermark_configs': [{'watermark_id': self.red, 'kind': '文字水印'}]},
                    {'watermark_configs': [{'watermark_id': self.red, 'width_percent': 101}]}]
        for config in invalid:
            with self.subTest(config=config):
                self.assertIn('error', self.api.start_export('watermark', config, str(self.output)))
                self.assertFalse(self.output.exists())
                self.assertFalse(self.api.progress()['running'])

    def test_configs_take_precedence_and_library_owns_asset_name_and_path(self):
        config = self.independent()
        config['watermark_ids'] = ['invalid-but-lower-priority']
        config['watermark_configs'][0].update(image_path='missing.png', watermark_name='伪造名字', _asset_snapshot=True)
        status = self.export(config)
        self.assertEqual(status['success'], 4)
        red_results = [r for r in status['results'] if r['watermark_id'] == self.red]
        self.assertTrue(all(r['watermark_name'] == '红品牌' for r in red_results))
        self.assert_mark_pixels(red_results[0], (30, 20, 70, 40), (255, 0, 0))

    def test_started_job_freezes_every_brand_settings_names_and_item_notes(self):
        entered, release = threading.Event(), threading.Event()
        self.release_events.append(release)
        real_export = desktop.export_one
        def gated(*args, **kwargs):
            entered.set()
            if not release.wait(8):
                raise TimeoutError('test gate')
            return real_export(*args, **kwargs)
        config = self.independent()
        with patch.object(desktop, 'export_one', side_effect=gated):
            self.assertEqual(self.api.start_export('watermark', config, str(self.output)), {'ok': True})
            self.assertTrue(entered.wait(8))
            self.assertEqual(self.api.progress()['total'], 4)
            try:
                self.api.rename_watermark(self.blue, '后来改名')
                self.api.update_item_notes([i['id'] for i in self.items], '后来分类')
                for values in config['watermark_configs']:
                    values.update(width_percent=95, opacity=1, x_percent=50, y_percent=50)
                self.api.save_session({'schema_version': 2, 'watermark': {'watermark_id': 'builtin', 'opacity': 1}})
            finally:
                release.set()
            status = self.finish()
        self.assertEqual(status['success'], 4)
        for result in status['results']:
            self.assertNotIn('后来', result['path'])
            if result['watermark_id'] == self.blue:
                self.assertEqual(result['watermark_name'], '蓝品牌')
                self.assert_mark_pixels(result, (110, 45, 190, 85), (15, 30, 173))

    def test_retry_only_diagonal_failed_pairs_without_repeating_successful_brands(self):
        failures = {(str(self.source_a), self.red), (str(self.source_b), self.blue)}
        real_export = desktop.export_one
        path_to_id = {str(self.api._library_path(w)): w['id'] for w in self.api._library}
        def fail_diagonal(entry, output, base, settings):
            if (entry.path, path_to_id[settings.image_path]) in failures:
                raise OSError('测试失败组合')
            return real_export(entry, output, base, settings)
        with patch.object(desktop, 'export_one', side_effect=fail_diagonal):
            first = self.export(self.independent())
        self.assertEqual((first['success'], len(first['failures'])), (2, 2))
        self.assertEqual({(f['source'], f['watermark_id']) for f in first['failures']}, failures)
        self.assertTrue(all(f['watermark_name'] for f in first['failures']))
        successful_hashes = {r['path']: hashlib.sha256(Path(r['path']).read_bytes()).hexdigest() for r in first['results'] if not r.get('error')}
        self.api.rename_watermark(self.blue, '后来蓝色名字')
        self.api.update_item_notes([i['id'] for i in self.items], '后来分类')
        self.api.save_session({'watermark': {'watermark_id': 'builtin', 'width_percent': 80}})
        self.assertEqual(self.api.retry_failed(), {'ok': True})
        retried = self.finish()
        self.assertEqual((retried['total'], retried['success']), (2, 2))
        self.assertEqual({(r['source'], r['watermark_id']) for r in retried['results']}, failures)
        self.assertEqual(len(list(self.output.rglob('*.png'))), 4)
        for result in retried['results']:
            self.assertNotIn('后来', result['path'])
            if result['watermark_id'] == self.blue:
                self.assert_mark_pixels(result, (110, 45, 190, 85), (15, 30, 173))
        self.assertEqual(successful_hashes, {p: hashlib.sha256(Path(p).read_bytes()).hexdigest() for p in successful_hashes})
        self.assertIn('error', self.api.retry_failed())

    def test_retry_does_not_read_successful_brand_asset(self):
        real_export = desktop.export_one
        blue_path = str(self.api._library_path(next(w for w in self.api._library if w['id'] == self.blue)))
        def fail_blue(entry, output, base, settings):
            if settings.image_path == blue_path:
                raise OSError('蓝色暂时失败')
            return real_export(entry, output, base, settings)
        with patch.object(desktop, 'export_one', side_effect=fail_blue):
            self.assertEqual(len(self.export()['failures']), 2)
        self.api._library_path(next(w for w in self.api._library if w['id'] == self.red)).unlink()
        self.assertEqual(self.api.retry_failed(), {'ok': True})
        status = self.finish()
        self.assertEqual((status['total'], status['success']), (2, 2))
        self.assertEqual({r['watermark_id'] for r in status['results']}, {self.blue})

    def test_cancel_checks_between_watermark_combinations(self):
        entered, release = threading.Event(), threading.Event()
        self.release_events.append(release)
        real_export = desktop.export_one
        def gated(*args, **kwargs):
            entered.set()
            if not release.wait(8):
                raise TimeoutError('test gate')
            return real_export(*args, **kwargs)
        with patch.object(desktop, 'export_one', side_effect=gated):
            self.assertEqual(self.api.start_export('watermark', self.config, str(self.output)), {'ok': True})
            self.assertTrue(entered.wait(8))
            self.api.stop_export()
            release.set()
            status = self.finish()
        self.assertTrue(status['cancelled'])
        self.assertEqual((status['total'], status['done'], status['success']), (4, 1, 1))
        self.assertEqual(len(list(self.output.rglob('*.png'))), 1)
        self.assertIn('error', self.api.retry_failed())

    def test_multi_template_roundtrip_empty_validation_and_session_selection_restore(self):
        config = self.independent()
        config['watermark_ids'] = [self.red, self.blue]
        config['item_ids'] = [self.items[0]['id']]
        template = self.root / '独立参数模板.json'
        window = self.api._window = type('Dialog', (), {})()
        window.create_file_dialog = lambda *a, **kw: [str(template)]
        self.assertEqual(self.api.save_template('watermark', config), {'path': str(template)})
        expected = {k: v for k, v in config.items() if k != 'item_ids'}
        self.assertEqual(self.api.load_template(), {'tool': 'watermark', 'config': expected})
        self.assertEqual(self.export(self.api.load_template()['config'])['success'], 4)
        for key in ('watermark_ids', 'watermark_configs'):
            self.assertIn('至少选择一个', self.api.save_template('watermark', {key: []})['error'])
            template.write_text(json.dumps({'version': 1, 'tool': 'watermark', 'config': {key: []}}), encoding='utf-8')
            self.assertIn('至少选择一个', self.api.load_template()['error'])
        batch = {'enabled': True, 'ids': [self.red, self.blue],
                 'configs': {w['watermark_id']: w for w in expected['watermark_configs']}}
        self.api.save_session({'watermark_batch': batch})
        restored = desktop.AppApi(data_root=self.root / 'settings').bootstrap()
        self.assertEqual(restored['session']['watermark_batch'], batch)
        self.assertEqual(restored['version'], desktop.APP_VERSION)

    def test_omitted_selection_retains_single_text_or_library_watermark(self):
        config = {k: v for k, v in self.config.items() if k != 'watermark_ids'}
        status = self.export(config)
        self.assertEqual((status['total'], status['success']), (2, 2))
        self.assertEqual({r['watermark_id'] for r in status['results']}, {self.red})
        status = self.export(dict(config, kind='文字水印', text='AIXKOM', watermark_name='文字测试'))
        self.assertEqual((status['total'], status['success']), (2, 2))
        self.assertEqual({r['watermark_id'] for r in status['results']}, {'text'})
        self.assertEqual({r['watermark_name'] for r in status['results']}, {'文字测试'})


if __name__ == '__main__':
    unittest.main()
