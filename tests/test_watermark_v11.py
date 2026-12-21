"""v1.1 library, grouping, thumbnails and free-position behaviors with real files."""
import base64
import hashlib
import io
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
from watermark_core import Settings, apply_watermark, watermark_layout


def decoded(url):
    return Image.open(io.BytesIO(base64.b64decode(url.split(',', 1)[1]))).convert('RGBA')


class V11Tests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='aixkom-v11-')
        self.root = Path(self.temp.name)
        self.api = desktop.AppApi(data_root=self.root / 'settings')
        self.source = self.root / '照片' / '商品.png'
        self.source.parent.mkdir()
        Image.new('RGB', (400, 300), (25, 65, 105)).save(self.source)
        self.mark = self.root / '红标.png'
        Image.new('RGBA', (80, 40), (255, 0, 0, 255)).save(self.mark)
        self.output = self.root / '导出'
        self.api.import_paths([str(self.source)])
        self.item = self.api.bootstrap()['items'][0]

    def tearDown(self):
        if self.api._worker and self.api._worker.is_alive():
            self.api.stop_export()
            self.api._worker.join(15)
        self.temp.cleanup()

    def import_mark(self, name='红色品牌'):
        return self.api._import_watermarks([self.mark], name)['selected_id']

    def config(self, **extra):
        return dict(kind='图片水印', image_path=str(self.mark), width_percent=20,
                    opacity=100, trim=True, position='自由', x_percent=37, y_percent=64, **extra)

    def finish(self):
        self.api._worker.join(15)
        self.assertFalse(self.api._worker.is_alive())
        return self.api.progress()

    def export(self, config):
        self.assertEqual(self.api.start_export('watermark', config, str(self.output)), {'ok': True})
        return self.finish()

    def test_free_position_has_expected_pixels_and_clamps_rotated_bbox(self):
        im = Image.new('RGBA', (400, 300), (0, 0, 0, 0))
        mark = Image.open(self.mark).convert('RGBA')
        s = Settings(**self.config())
        out = apply_watermark(im, mark, s)
        self.assertEqual(out.getbbox(), (108, 172, 188, 212))
        s = Settings(**dict(self.config(), angle=45, x_percent=0, y_percent=100))
        rotated, x, y = watermark_layout(im.size, mark, s)
        self.assertEqual(x, 0)
        self.assertEqual(y + rotated.height, 300)

    def test_layered_preview_reconstructs_exact_composite(self):
        result = self.api.preview(self.item['id'], 'watermark', dict(self.config(), angle=20, opacity=60))
        base, mark = decoded(result['base_url']), decoded(result['mark']['url'])
        layer = result['mark']
        base.alpha_composite(mark, (round(base.width * layer['left']), round(base.height * layer['top'])))
        self.assertIsNone(ImageChops.difference(base, decoded(result['url'])).getbbox())
        tiled = self.api.preview(self.item['id'], 'watermark', dict(self.config(), tiled=True))
        self.assertNotIn('mark', tiled)
        self.assertEqual(tiled['source_aspect'], 2)
        self.assertTrue(tiled['url'].startswith('data:image/png'))

    def test_grade_overlay_uses_managed_pixels_and_keeps_placement_separate(self):
        mark = Image.new('RGBA', (1800, 600), 'white')
        mark.paste((255, 0, 0, 128), (120, 100, 1720, 500))
        mark.save(self.mark)
        mark_id = self.import_mark()
        self.mark.unlink()
        result = self.api.watermark_preview_source(dict(watermark_id=mark_id, trim=True,
            remove_white=True, color='纯黑', opacity=25, angle=45, height_percent=80))
        self.assertEqual(result['source_aspect'], 4)
        layer = decoded(result['source_url'])
        self.assertEqual(layer.size, (1024, 256))
        self.assertEqual(layer.getpixel((512, 128)), (0, 0, 0, 128))
        self.assertEqual(self.api._grade_services, {})

    def test_grade_overlay_supports_text_and_returns_invalid_asset_errors(self):
        layer = self.api.watermark_preview_source({'kind': '文字水印', 'text': '商品', 'color': '纯白'})
        self.assertGreater(layer['source_aspect'], 0)
        self.assertIsNotNone(decoded(layer['source_url']).getchannel('A').getbbox())
        self.assertIn('error', self.api.watermark_preview_source({'watermark_id': 'missing'}))

    def test_library_managed_copy_survives_source_delete_restart_and_deduplicates(self):
        watermark_id = self.import_mark()
        duplicate = self.api._import_watermarks([self.mark], '不同名称')
        self.assertEqual(duplicate['selected_id'], watermark_id)
        self.assertEqual(len(duplicate['watermarks']), 2)
        stored = next(w for w in duplicate['watermarks'] if w['id'] == watermark_id)
        self.assertEqual(Path(stored['image_path']).read_bytes(), self.mark.read_bytes())
        self.mark.unlink()
        restored = desktop.AppApi(data_root=self.root / 'settings')
        result = restored.preview(self.item['id'], 'watermark', dict(self.config(), watermark_id=watermark_id))
        self.assertNotIn('error', result)
        self.assertTrue(stored['thumbnail'].startswith('data:image/png'))

    def test_library_rename_persists_and_duplicate_names_are_rejected(self):
        watermark_id = self.import_mark()
        self.assertNotIn('error', self.api.rename_watermark(watermark_id, '首页大标'))
        self.assertIn('error', self.api.rename_watermark(watermark_id, 'AIXKOM'))
        restored = desktop.AppApi(data_root=self.root / 'settings')
        self.assertEqual(next(w['name'] for w in restored.bootstrap()['watermarks'] if w['id'] == watermark_id), '首页大标')

    def test_named_presets_keep_position_and_library_across_restart(self):
        watermark_id = self.import_mark()
        cfg = dict(self.config(), watermark_id=watermark_id, item_ids=[self.item['id']], original=True)
        result = self.api.save_preset('左胸小标', cfg)
        saved = result['presets'][0]
        self.assertNotIn('item_ids', saved['config'])
        self.assertNotIn('original', saved['config'])
        self.assertEqual(saved['config']['x_percent'], 37)
        self.assertIn('error', self.api.save_preset('左胸小标', cfg))
        updated = self.api.save_preset('左胸小标', dict(cfg, x_percent=42), saved['id'])
        self.assertEqual(updated['presets'][0]['config']['x_percent'], 42)
        restored = desktop.AppApi(data_root=self.root / 'settings')
        self.assertEqual(restored.bootstrap()['presets'], updated['presets'])
        self.assertEqual(restored.delete_preset(saved['id']), {'presets': []})

    def test_two_marks_and_notes_make_distinct_export_groups_without_touching_input(self):
        before = hashlib.sha256(self.source.read_bytes()).hexdigest()
        first_id = self.import_mark('品牌红标')
        self.api.update_item_notes([self.item['id']], '秋季外套')
        first = self.export(dict(self.config(), watermark_id=first_id))
        second = self.export(dict(self.config(), watermark_id='builtin', color='纯黑'))
        self.assertEqual(Path(first['results'][0]['path']).parent, self.output / '批量添加水印' / '品牌红标' / '秋季外套')
        self.assertEqual(Path(second['results'][0]['path']).parent, self.output / '批量添加水印' / 'AIXKOM' / '秋季外套')
        self.assertEqual(before, hashlib.sha256(self.source.read_bytes()).hexdigest())
        self.assertEqual(desktop.AppApi(data_root=self.root / 'settings').bootstrap()['items'][0]['category'], '秋季外套')

    def test_group_names_cannot_escape_and_sanitized_collisions_are_distinct(self):
        self.api.update_item_notes([self.item['id']], '../../CON')
        result = self.export(dict(self.config(), watermark_name='../logo'))
        p = Path(result['results'][0]['path'])
        self.assertTrue(p.is_relative_to(self.output))
        self.assertNotEqual(desktop.safe_folder_name('品牌/A'), desktop.safe_folder_name('品牌\\A'))
        self.assertNotEqual(desktop.safe_folder_name('品牌/A'), desktop.safe_folder_name('品牌_A'))
        self.assertTrue(desktop.safe_folder_name('CON.txt').startswith('_CON'))
        self.assertLess(len(desktop.safe_folder_name('太长' * 100)), 81)

    def test_job_snapshots_names_notes_and_free_position_during_changes(self):
        watermark_id = self.import_mark('导出时名称')
        self.api.update_item_notes([self.item['id']], '开始时分类')
        entered, release = threading.Event(), threading.Event()
        real = desktop.export_one
        def gated(*args, **kwargs):
            entered.set()
            if not release.wait(8): raise TimeoutError('test gate')
            return real(*args, **kwargs)
        with patch.object(desktop, 'export_one', side_effect=gated):
            self.api.start_export('watermark', dict(self.config(), watermark_id=watermark_id), str(self.output))
            self.assertTrue(entered.wait(8))
            try:
                self.api.update_item_notes([self.item['id']], '修改后分类')
                self.api.rename_watermark(watermark_id, '修改后名称')
            finally:
                release.set()
            result = self.finish()
        self.assertEqual(Path(result['results'][0]['path']).parent, self.output / '批量添加水印' / '导出时名称' / '开始时分类')

    def test_failed_retry_retains_initial_category_snapshot(self):
        self.api.update_item_notes([self.item['id']], '第一次分类')
        with patch.object(desktop, 'export_one', side_effect=OSError('测试失败')):
            self.assertEqual(len(self.export(self.config())['failures']), 1)
        self.api.update_item_notes([self.item['id']], '后来修改')
        self.assertEqual(self.api.retry_failed(), {'ok': True})
        result = self.finish()
        self.assertEqual(Path(result['results'][0]['path']).parent, self.output / '批量添加水印' / '红标' / '第一次分类')
        self.assertEqual(self.api.bootstrap()['items'][0]['category'], '后来修改')

    def test_mixed_file_folder_drop_deduplicates_keeps_structure_skips_output(self):
        nested = self.source.parent / '红色' / '背面.png'
        nested.parent.mkdir()
        Image.new('RGB', (30, 40), 'blue').save(nested)
        auto_output = self.source.parent / 'AIXKOM输出' / '不导入.png'
        auto_output.parent.mkdir()
        Image.new('RGB', (20, 20)).save(auto_output)
        result = self.api.import_paths([str(self.source), str(self.source.parent)])
        self.assertEqual(len(result['items']), 2)
        self.assertEqual(next(i['relative_dir'] for i in result['items'] if i['name'] == '背面.png'), '红色')
        self.api.clear_files()
        flat = self.api.import_paths([str(self.source.parent)], False)
        self.assertEqual([i['name'] for i in flat['items']], ['商品.png'])

    def test_thumbnails_contain_pixels_honor_exif_and_cache_by_file_version(self):
        first = self.api.thumbnails([self.item['id']], 192)['thumbnails'][self.item['id']]
        im = decoded(first)
        self.assertEqual(im.size, (192, 144))
        self.assertEqual(im.getpixel((20, 20)), (25, 65, 105, 255))
        Image.new('RGB', (400, 300), 'green').save(self.source)
        second = self.api.thumbnails([self.item['id']], 192)['thumbnails'][self.item['id']]
        self.assertNotEqual(first, second)
        oriented = self.root / '竖图.jpg'
        im = Image.new('RGB', (60, 100), 'red')
        exif = im.getexif(); exif[274] = 6
        im.save(oriented, exif=exif)
        items = self.api.import_paths([str(oriented)])['items']
        item_id = next(i['id'] for i in items if i['name'] == '竖图.jpg')
        self.assertEqual(decoded(self.api.thumbnails([item_id])['thumbnails'][item_id]).size, (100, 60))

    def test_bad_thumbnail_and_invalid_free_coordinates_report_errors(self):
        self.source.write_bytes(b'not an image')
        self.assertIn(self.item['id'], self.api.thumbnails([self.item['id']])['errors'])
        for value in (-1, 101, float('nan')):
            with self.assertRaises(ValueError):
                self.api._watermark_settings(dict(self.config(), x_percent=value))

    def test_engine_request_transmits_resolved_library_group_and_free_position(self):
        watermark_id = self.import_mark('联动水印')
        item = dict(self.item, category='产品组')
        config = {'output_mode': 'compression', 'watermark': dict(self.config(), watermark_id=watermark_id, enabled=True)}
        request = self.api._engine_request([item], config, str(self.output))
        self.assertEqual(request['settings']['output_layout'], 'commerce_v12')
        self.assertEqual(request['watermark']['watermark_name'], '联动水印')
        self.assertEqual(request['items'][0]['category'], '产品组')
        self.assertEqual(request['watermark']['x_percent'], 37)
        self.assertTrue(Path(request['watermark']['image_path']).is_relative_to(self.root / 'settings' / 'watermarks'))


if __name__ == '__main__':
    unittest.main()
