"""Desktop bridge contracts with real image files and isolated user data.

Run: .build_venv/Scripts/python.exe -m unittest discover -s
     09-AIXKOM电商工具箱/tests -p test_desktop.py -v
The native engine checks run automatically when its published executable exists.
No test opens or controls a desktop window.
"""
from __future__ import annotations

import base64
import copy
import hashlib
import io
import json
from pathlib import Path
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch

from PIL import Image

PROJECT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PROJECT / 'source'))
import desktop


class DialogWindow:
    """Only the user's file-dialog choices are replaced; image IO stays real."""

    def __init__(self):
        self.answers = []

    def create_file_dialog(self, *_args, **_kwargs):
        if not self.answers:
            raise AssertionError('Unexpected file dialog')
        return self.answers.pop(0)


class DesktopTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='aixkom-bridge-test-')
        self.root = Path(self.temp.name)
        self.sources = self.root / '商品原图'
        self.sources.mkdir()
        self.output = self.root / '成品'
        self.rules = self.root / 'shipped_rules.json'
        catalog = {
            'version': '1.0.0',
            'naming_defaults': {'template': '{sku}_{folder}_{index:02d}.{ext}', 'start_index': 1},
            'platforms': [{
                'code': 'douyin', 'name': '抖音', 'enabled': True,
                'rules': [{
                    'image_type': '主图', 'folder_name': '主图', 'width': 320, 'height': 320,
                    'ratio': '1:1', 'max_file_kb': 100, 'enabled': True,
                    'output_format': 'jpg', 'quality_range': [78, 95],
                    'fit_mode': 'contain', 'padding_strategy': 'solid',
                    'require_white_bg': False, 'allow_alpha': False,
                    'use_subject_detection': False, 'safe_crop': False,
                    'preserve_full_body': False, 'preserve_garment_shape': False,
                    'naming_template': '{sku}_{folder}_{index:02d}.{ext}', 'start_index': 1,
                }],
            }],
        }
        self.rules.write_text(json.dumps(catalog, ensure_ascii=False), encoding='utf-8')
        self.mark = self.root / '红色水印.png'
        Image.new('RGBA', (40, 40), (255, 0, 0, 255)).save(self.mark)
        self.config = {
            'kind': '图片水印', 'image_path': str(self.mark), 'width_percent': 25,
            'opacity': 100, 'margin': 0, 'position': '右下', 'trim': True,
            'output_format': '保持原格式',
        }
        self.api = self.make_api()
        self.release_events = []

    def tearDown(self):
        for event in self.release_events:
            event.set()
        if self.api._worker is not None and self.api._worker.is_alive():
            self.api.stop_export()
            self.api._worker.join(15)
        self.temp.cleanup()

    def make_api(self, **kwargs):
        api = desktop.AppApi(data_root=self.root / 'user_data', rules_path=self.rules, **kwargs)
        api._window = DialogWindow()
        return api

    def picture(self, name='衣服.png', size=(240, 180), color=(20, 90, 160)):
        path = self.sources / name
        path.parent.mkdir(parents=True, exist_ok=True)
        Image.new('RGB', size, color).save(path)
        return path

    def import_files(self, *paths):
        self.api._window.answers.append(tuple(str(p) for p in paths))
        return self.api.add_files()['items']

    def wait_job(self, timeout=20):
        self.assertIsNotNone(self.api._worker)
        self.api._worker.join(timeout)
        self.assertFalse(self.api._worker.is_alive(), 'Batch worker did not finish')
        status = self.api.progress()
        self.assertFalse(status['running'])
        leftovers = [p for p in self.output.rglob('*') if p.is_file()
                     and (p.suffix == '.tmp' or p.name.startswith('.aixkom-'))]
        self.assertEqual(leftovers, [], 'Export left unfinished temporary files')
        return status

    def export(self, config=None, tool='watermark'):
        response = self.api.start_export(tool, copy.deepcopy(config or self.config), str(self.output))
        self.assertEqual(response, {'ok': True}, response)
        return self.wait_job()

    def pause_first_export(self):
        entered, release = threading.Event(), threading.Event()
        self.release_events.append(release)
        original = desktop.export_one

        def gated(*args, **kwargs):
            if not entered.is_set():
                entered.set()
                if not release.wait(15):
                    raise TimeoutError('Test failed to release first export')
            return original(*args, **kwargs)

        return patch.object(desktop, 'export_one', side_effect=gated), entered, release

    @staticmethod
    def digest(path):
        return hashlib.sha256(Path(path).read_bytes()).hexdigest()

    def test_files_settings_output_and_preferences_survive_restart(self):
        source = self.picture()
        items = self.import_files(source)
        session = {'page': 'watermark', 'watermark': self.config, 'selected': [items[0]['id']]}
        self.api.save_session(session)
        self.output.mkdir()
        self.api._window.answers.append((str(self.output),))
        self.assertEqual(self.api.choose_output(), str(self.output))
        self.api.update_preferences({'theme': 'dark', 'reduce_motion': True})
        restored = self.make_api().bootstrap()
        self.assertEqual(restored['items'], items)
        self.assertEqual(restored['session'], dict(session, schema_version=2))
        self.assertEqual(restored['output'], str(self.output))
        self.assertEqual(restored['preferences'], {'theme': 'dark', 'reduce_motion': True})
        source.unlink()
        missing = self.make_api().bootstrap()['items'][0]
        self.assertIn('error', missing)
        self.assertEqual(missing['id'], items[0]['id'])

    def test_import_deduplicates_files_and_exif_dimensions_match_preview(self):
        source = self.sources / '转向.jpg'
        image = Image.new('RGB', (100, 160), (20, 90, 160))
        exif = image.getexif()
        exif[274] = 6
        image.save(source, exif=exif)
        items = self.import_files(source, source)
        self.assertEqual(len(items), 1)
        self.assertEqual((items[0]['width'], items[0]['height']), (160, 100))
        preview = self.api.preview(items[0]['id'], 'watermark', {'original': True})
        with Image.open(io.BytesIO(base64.b64decode(preview['url'].split(',', 1)[1]))) as decoded:
            self.assertEqual(decoded.size, (160, 100))

    def test_recursive_import_preserves_subfolders_and_skips_previous_output(self):
        top = self.picture('主图.png')
        nested = self.picture('颜色/蓝色.png')
        self.picture('AIXKOM输出/上次结果.png')
        self.api._window.answers.append((str(self.sources),))
        items = self.api.add_folder(True)['items']
        self.assertEqual({i['path'] for i in items}, {str(top), str(nested)})
        self.assertEqual(next(i['relative_dir'] for i in items if i['path'] == str(nested)), '颜色')
        status = self.export()
        self.assertEqual(status['success'], 2)
        self.assertTrue(any(Path(r['path']).parent == self.output / '批量添加水印' / '红色水印' / self.sources.name / '颜色' for r in status['results']))

    def test_rule_edits_are_private_durable_and_reject_invalid_dimensions(self):
        shipped_hash = self.digest(self.rules)
        key = self.api.bootstrap()['rules'][0]['key']
        changed = self.api.update_rule(key, 600, 800, 250)
        self.assertNotIn('error', changed)
        self.assertEqual(self.digest(self.rules), shipped_hash)
        rule = self.make_api().bootstrap()['rules'][0]
        self.assertEqual((rule['width'], rule['height'], rule['max_kb']), (600, 800, 250))
        self.assertIn('error', self.api.update_rule(key, 0, 800, 250))
        self.assertEqual(self.make_api().bootstrap()['rules'][0], rule)

    def test_real_batch_watermark_keeps_dimensions_formats_and_originals(self):
        paths = [self.picture('主图.png'), self.picture('详情.jpg', (180, 300)), self.picture('商品.webp')]
        before = {str(p): self.digest(p) for p in paths}
        self.import_files(*paths)
        status = self.export()
        self.assertEqual((status['total'], status['done'], status['success']), (3, 3, 3))
        self.assertEqual(status['failures'], [])
        for result in status['results']:
            source, output = Path(result['source']), Path(result['path'])
            self.assertNotEqual(output, source)
            self.assertEqual(output.suffix.lower(), source.suffix.lower())
            self.assertEqual(self.digest(source), before[str(source)])
            with Image.open(source) as original, Image.open(output) as image:
                self.assertEqual(image.size, original.size)
                r, g, b = image.convert('RGB').getpixel((image.width - 5, image.height - 5))
                self.assertGreater(r, 200)
                self.assertLess(g, 40)
                self.assertLess(b, 40)
        history = self.make_api().bootstrap()['history']
        self.assertEqual((history[0]['success'], history[0]['failed']), (3, 0))

    def test_selected_images_only_are_exported(self):
        items = self.import_files(self.picture('选中.png'), self.picture('未选.png'))
        status = self.export(dict(self.config, item_ids=[items[0]['id']]))
        self.assertEqual(status['total'], 1)
        self.assertEqual(status['results'][0]['source'], items[0]['path'])

    def test_corrupt_image_is_isolated_and_retry_exports_only_repaired_failure(self):
        good = self.picture('正常.png')
        broken = self.sources / '损坏.png'
        broken.write_bytes(b'not an image')
        self.import_files(broken, good)
        status = self.export()
        self.assertEqual((status['done'], status['success'], len(status['failures'])), (2, 1, 1))
        self.assertEqual(status['failures'][0]['source'], str(broken))
        success_path = Path(next(r['path'] for r in status['results'] if not r.get('error')))
        success_hash = self.digest(success_path)
        self.picture('损坏.png')
        self.api.clear_files()
        self.assertEqual(self.api.retry_failed(), {'ok': True})
        retried = self.wait_job()
        self.assertEqual((retried['total'], retried['success']), (1, 1))
        self.assertEqual(retried['results'][0]['source'], str(broken))
        self.assertEqual(self.digest(success_path), success_hash)
        self.assertEqual(len(list(self.output.rglob('*.png'))), 2)

    def test_repeat_export_never_overwrites_existing_result(self):
        self.import_files(self.picture())
        first = Path(self.export()['results'][0]['path'])
        original_result = self.digest(first)
        second = Path(self.export(dict(self.config, opacity=30))['results'][0]['path'])
        self.assertNotEqual(first, second)
        self.assertEqual(self.digest(first), original_result)
        self.assertNotEqual(self.digest(second), original_result)

    def test_encoding_failure_leaves_no_partial_result_or_temporary_file(self):
        source = self.picture()
        original_hash = self.digest(source)
        self.import_files(source)
        with patch.object(Image.Image, 'save', side_effect=OSError('模拟编码写入失败')):
            status = self.export()
        self.assertEqual((status['success'], len(status['failures'])), (0, 1))
        self.assertEqual([p for p in self.output.rglob('*') if p.is_file()], [])
        self.assertEqual(self.digest(source), original_hash)
        self.assertEqual(self.api.retry_failed(), {'ok': True})
        self.assertEqual(self.wait_job()['success'], 1)

    def test_cancel_keeps_completed_file_and_next_job_can_run(self):
        self.import_files(*(self.picture(f'{i}.png') for i in range(3)))
        gate, entered, release = self.pause_first_export()
        with gate:
            self.assertEqual(self.api.start_export('watermark', self.config, str(self.output)), {'ok': True})
            self.assertTrue(entered.wait(5))
            self.api.stop_export()
            release.set()
            status = self.wait_job()
        self.assertTrue(status['cancelled'])
        self.assertEqual((status['total'], status['done'], status['success']), (3, 1, 1))
        self.assertTrue(Path(status['results'][0]['path']).is_file())
        next_job = self.export()
        self.assertFalse(next_job['cancelled'])
        self.assertEqual(next_job['success'], 3)

    def test_active_job_uses_snapshot_after_page_change_clear_and_config_edit(self):
        self.import_files(self.picture('a.png'), self.picture('b.png'))
        mutable_config = copy.deepcopy(self.config)
        gate, entered, release = self.pause_first_export()
        with gate:
            self.assertEqual(self.api.start_export('watermark', mutable_config, str(self.output)), {'ok': True})
            self.assertTrue(entered.wait(5))
            self.api.save_session({'page': 'history'})
            self.assertEqual(self.api.clear_files()['items'], [])
            mutable_config.update(opacity=1, position='左上')
            self.api.save_session({'page': 'compressor', 'watermark': mutable_config})
            release.set()
            status = self.wait_job()
        self.assertEqual(status['success'], 2)
        self.assertEqual(self.api.bootstrap()['items'], [])
        for result in status['results']:
            with Image.open(result['path']) as image:
                self.assertEqual(image.convert('RGB').getpixel((235, 175)), (255, 0, 0))

    def test_running_job_rejects_second_job_and_rule_changes(self):
        self.import_files(self.picture())
        key = self.api.bootstrap()['rules'][0]['key']
        gate, entered, release = self.pause_first_export()
        with gate:
            self.assertEqual(self.api.start_export('watermark', self.config, str(self.output)), {'ok': True})
            self.assertTrue(entered.wait(5))
            self.assertIn('error', self.api.start_export('watermark', self.config, str(self.output)))
            self.assertIn('error', self.api.update_rule(key, 500, 500, 100))
            release.set()
            self.assertEqual(self.wait_job()['success'], 1)

    def test_template_round_trip_drops_selection_and_accepts_legacy_watermark(self):
        path = self.root / '处理模板'
        self.api._window.answers.append(str(path))
        result = self.api.save_template('watermark', dict(self.config, item_ids=['old-id'], original=True))
        self.assertNotIn('error', result)
        saved = Path(result['path'])
        self.assertEqual(saved.suffix, '.json')
        self.api._window.answers.append((str(saved),))
        loaded = self.api.load_template()
        self.assertEqual(loaded, {'tool': 'watermark', 'config': self.config})
        legacy = self.root / '旧版水印模板.json'
        legacy.write_text(json.dumps({'version': 1, 'settings': self.config}), encoding='utf-8')
        self.api._window.answers.append((str(legacy),))
        self.assertEqual(self.api.load_template(), loaded)

    def test_compressor_template_round_trip_and_invalid_template_is_rejected(self):
        config = {'output_mode': 'platform', 'rule_keys': [self.api.bootstrap()['rules'][0]['key']],
                  'target_kb': 100, 'width': 0, 'height': 0}
        path = self.root / '主图模板.json'
        self.api._window.answers.append((str(path),))
        self.assertNotIn('error', self.api.save_template('compressor', config))
        self.api._window.answers.append((str(path),))
        self.assertEqual(self.api.load_template(), {'tool': 'compressor', 'config': config})
        path.write_text('{"version": 99, "tool": "watermark", "config": {}}', encoding='utf-8')
        self.api._window.answers.append((str(path),))
        self.assertIn('error', self.api.load_template())

    def test_cancelled_dialogs_leave_session_unchanged(self):
        self.import_files(self.picture())
        before = self.api.bootstrap()
        self.api._window.answers.extend([None, None, None, None, None])
        self.assertEqual(self.api.add_files()['items'], before['items'])
        self.assertEqual(self.api.add_folder()['items'], before['items'])
        self.assertEqual(self.api.choose_output(), before['output'])
        self.assertEqual(self.api.save_template('watermark', self.config), {'cancelled': True})
        self.assertEqual(self.api.load_template(), {'cancelled': True})
        self.assertEqual(self.api.bootstrap(), before)

    def test_restart_reports_interrupted_job_without_claiming_success(self):
        checkpoint = {
            'id': 'interrupted-test', 'tool': 'watermark', 'running': True,
            'total': 3, 'done': 1, 'success': 1, 'failures': [], 'results': [],
            'cancelled': False, 'output': str(self.output),
        }
        (self.root / 'user_data' / 'last_job.json').write_text(json.dumps(checkpoint), encoding='utf-8')
        status = self.make_api().progress()
        self.assertFalse(status['running'])
        self.assertTrue(status['interrupted'])
        self.assertTrue(status['cancelled'])
        self.assertEqual((status['done'], status['success']), (1, 1))

    def test_watermark_preview_has_real_pixels_and_creates_no_export(self):
        item = self.import_files(self.picture())[0]
        result = self.api.preview(item['id'], 'watermark', self.config)
        self.assertNotIn('error', result)
        with Image.open(io.BytesIO(base64.b64decode(result['url'].split(',', 1)[1]))) as image:
            self.assertEqual(image.size, (240, 180))
            self.assertEqual(image.convert('RGB').getpixel((235, 175)), (255, 0, 0))
        self.assertFalse(self.output.exists())

    def test_real_engine_platform_export_includes_watermark_and_valid_size(self):
        engine = PROJECT / 'runtime' / 'engine' / 'Aixkom.Engine.exe'
        if not engine.is_file():
            self.skipTest('Published native engine is not available')
        self.api = self.make_api(engine_path=engine)
        source = self.picture('原图.png', (320, 320))
        digest = self.digest(source)
        self.import_files(source)
        key = self.api.bootstrap()['rules'][0]['key']
        config = {'output_mode': 'platform', 'rule_keys': [key], 'fit_mode': 'contain',
                  'watermark': dict(self.config, enabled=True)}
        status = self.export(config, tool='compressor')
        self.assertEqual((status['done'], status['success']), (1, 1), status)
        result = status['results'][0]
        self.assertTrue(result['compliant'], result)
        path = Path(result['path'])
        self.assertLessEqual(path.stat().st_size, 100 * 1024)
        with Image.open(path) as image:
            self.assertEqual(image.size, (320, 320))
            r, g, b = image.convert('RGB').getpixel((310, 310))
            self.assertGreater(r, 200)
            self.assertLess(g, 40)
            self.assertLess(b, 40)
        self.assertEqual(self.digest(source), digest)

    def test_real_engine_compression_mode_has_one_output_per_image(self):
        engine = PROJECT / 'runtime' / 'engine' / 'Aixkom.Engine.exe'
        if not engine.is_file():
            self.skipTest('Published native engine is not available')
        self.api = self.make_api(engine_path=engine)
        self.import_files(self.picture('a.png'), self.picture('b.png'))
        config = {'output_mode': 'compression', 'rule_keys': [self.api.bootstrap()['rules'][0]['key']],
                  'target_kb': 100, 'width': 120, 'height': 90, 'fit_mode': 'contain'}
        status = self.export(config, tool='compressor')
        self.assertEqual((status['total'], status['done'], status['success']), (2, 2, 2), status)
        for result in status['results']:
            with Image.open(result['path']) as image:
                self.assertEqual(image.size, (120, 90))

    def test_real_engine_partial_failure_counts_tasks_once_and_retry_isolated(self):
        engine = PROJECT / 'runtime' / 'engine' / 'Aixkom.Engine.exe'
        if not engine.is_file():
            self.skipTest('Published native engine is not available')
        self.api = self.make_api(engine_path=engine)
        good = self.picture('正常.png')
        broken = self.sources / '损坏.png'
        broken.write_bytes(b'corrupt image')
        self.import_files(good, broken)
        config = {'output_mode': 'both', 'rule_keys': [self.api.bootstrap()['rules'][0]['key']],
                  'target_kb': 100, 'fit_mode': 'contain'}
        status = self.export(config, tool='compressor')
        self.assertEqual((status['total'], status['done'], status['success'], len(status['failures'])),
                         (4, 4, 2, 2), status)
        completed = {r['path']: self.digest(r['path']) for r in status['results'] if not r.get('error')}
        self.picture('损坏.png')
        self.assertEqual(self.api.retry_failed(), {'ok': True})
        retried = self.wait_job()
        self.assertEqual((retried['total'], retried['done'], retried['success']), (2, 2, 2), retried)
        self.assertEqual({r['source'] for r in retried['results']}, {str(broken)})
        for path, digest in completed.items():
            self.assertEqual(self.digest(path), digest)
        self.assertEqual(len(list(self.output.rglob('*.jpg'))), 4)

    def test_real_engine_progress_knows_multiple_output_count_before_completion(self):
        engine = PROJECT / 'runtime' / 'engine' / 'Aixkom.Engine.exe'
        if not engine.is_file():
            self.skipTest('Published native engine is not available')
        self.api = self.make_api(engine_path=engine)
        self.import_files(self.picture())
        config = {'output_mode': 'both', 'rule_keys': [self.api.bootstrap()['rules'][0]['key']],
                  'target_kb': 100, 'fit_mode': 'contain'}
        observed = []
        record = self.api._record_result

        def observe(result):
            record(result)
            observed.append(self.api.progress())

        with patch.object(self.api, '_record_result', side_effect=observe):
            status = self.export(config, tool='compressor')
        self.assertEqual(status['success'], 2)
        self.assertEqual(len(observed), 2)
        self.assertEqual((observed[0]['done'], observed[0]['total']), (1, 2), observed[0])
        self.assertTrue(all(s['done'] <= s['total'] for s in observed))


if __name__ == '__main__':
    unittest.main(verbosity=2)
