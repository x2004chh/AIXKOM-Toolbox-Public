"""Folder provenance and real exports for the v1.2.1 folder separation fix."""
import copy
import hashlib
import json
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import patch

from PIL import Image

PROJECT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PROJECT / 'source'))
import desktop


class FolderImportTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='aixkom-folders-')
        self.root = Path(self.temp.name)
        self.data = self.root / 'settings'
        self.api = desktop.AppApi(data_root=self.data)
        self.output = self.root / '导出'
        self.mark = self.root / '品牌标.png'
        Image.new('RGBA', (12, 6), 'white').save(self.mark)
        self.config = {'image_path': str(self.mark), 'width_percent': 15, 'opacity': 80, 'position': '右下'}

    def tearDown(self):
        if self.api._worker and self.api._worker.is_alive():
            self.api.stop_export(); self.api._worker.join(10)
        self.temp.cleanup()

    def picture(self, path, color='blue'):
        path = self.root / path
        path.parent.mkdir(parents=True, exist_ok=True)
        Image.new('RGB', (100, 80), color).save(path)
        return path

    def export(self):
        self.assertEqual(self.api.start_export('watermark', self.config, str(self.output)), {'ok': True})
        self.api._worker.join(15)
        self.assertFalse(self.api._worker.is_alive())
        status = self.api.progress()
        self.assertFalse(status['failures'], status)
        return status['results']

    def test_two_folder_roots_keep_same_filenames_nested_paths_and_notes_separate(self):
        first = self.picture('8201AIXKOM即梦/商品.png', 'red')
        nested = self.picture('8201AIXKOM即梦/细节/商品.png', 'yellow')
        second = self.picture('8206AIXKOM即梦/商品.png', 'green')
        nested_second = self.picture('8206AIXKOM即梦/细节/商品.png', 'blue')
        original = {str(p): hashlib.sha256(p.read_bytes()).hexdigest() for p in (first, nested, second, nested_second)}
        items = self.api.import_paths([str(first.parent), str(second.parent)])['items']
        self.api.update_item_notes([i['id'] for i in items if i['import_folder'] == '8206AIXKOM即梦'], '已选主图')
        results = self.export()
        base = self.output / '批量添加水印' / '品牌标'
        expected = {
            str(first): base / first.parent.name / '商品_水印.png',
            str(nested): base / first.parent.name / '细节' / '商品_水印.png',
            str(second): base / second.parent.name / '已选主图' / '商品_水印.png',
            str(nested_second): base / second.parent.name / '已选主图' / '细节' / '商品_水印.png',
        }
        self.assertEqual({r['source']: Path(r['path']) for r in results}, expected)
        self.assertEqual({r['import_folder'] for r in results}, {first.parent.name, second.parent.name})
        for result in results:
            self.assertTrue(Path(result['import_root']).is_absolute())
            with Image.open(result['path']) as saved, Image.open(result['source']) as source:
                self.assertEqual(saved.convert('RGB').getpixel((0, 0)), source.getpixel((0, 0)))
        self.assertEqual(original, {path: hashlib.sha256(Path(path).read_bytes()).hexdigest() for path in original})

    def test_single_file_then_folder_upgrades_provenance_without_losing_id_or_notes(self):
        source = self.picture('8805/细节/商品.png')
        first = self.api.import_paths([str(source)])['items'][0]
        self.assertEqual(first['import_root'], '')
        self.api.update_item_notes([first['id']], '备注保留')
        upgraded = self.api.import_paths([str(self.root / '8805')])['items']
        self.assertEqual(len(upgraded), 1)
        self.assertEqual(upgraded[0]['id'], first['id'])
        self.assertEqual(upgraded[0]['category'], '备注保留')
        self.assertEqual(upgraded[0]['relative_dir'], '细节')
        self.assertEqual(upgraded[0]['import_folder'], '8805')
        self.assertEqual(upgraded[0]['sku'], '8805')
        result = self.export()[0]
        self.assertEqual(Path(result['path']).parent, self.output / '批量添加水印' / '品牌标' / '8805' / '备注保留' / '细节')

    def test_direct_file_import_keeps_previous_no_root_folder_behavior(self):
        source = self.picture('散图/商品.png')
        item = self.api.import_paths([str(source)])['items'][0]
        self.assertEqual(item['import_folder'], '')
        self.assertEqual(Path(self.export()[0]['path']).parent, self.output / '批量添加水印' / '品牌标')

    def test_same_named_roots_receive_stable_distinct_groups_across_restart_and_reimport(self):
        left = self.picture('店铺甲/8805/商品.png', 'red')
        right = self.picture('店铺乙/8805/商品.png', 'green')
        items = self.api.import_paths([str(left.parent), str(right.parent)])['items']
        groups = {i['path']: i['import_folder_group'] for i in items}
        self.assertEqual(len(set(groups.values())), 2)
        self.assertTrue(all(g == '8805' or g.startswith('8805_') for g in groups.values()))
        results = self.export()
        self.assertEqual(len({Path(r['path']).parent for r in results}), 2)
        self.assertEqual({Path(r['path']).name for r in results}, {'商品_水印.png'})
        self.api = desktop.AppApi(data_root=self.data)
        self.assertEqual(groups, {i['path']: i['import_folder_group'] for i in self.api.bootstrap()['items']})
        self.api.clear_files()
        reverse = self.api.import_paths([str(right.parent), str(left.parent)])['items']
        self.assertEqual(groups, {i['path']: i['import_folder_group'] for i in reverse})

    def test_long_folder_group_does_not_change_after_restart_or_export(self):
        folder = '产品' * 38
        source = self.picture(f'{folder}/商品.png')
        item = self.api.import_paths([str(source.parent)])['items'][0]
        group = item['import_folder_group']
        self.api = desktop.AppApi(data_root=self.data)
        self.assertEqual(self.api.bootstrap()['items'][0]['import_folder_group'], group)
        self.assertEqual(Path(self.export()[0]['path']).parent.name, group)

    def test_legacy_session_recovers_verified_roots_without_reimport_and_persists(self):
        first = self.picture('8201AIXKOM即梦/商品.png')
        second = self.picture('8206AIXKOM即梦/细节/商品.png')
        items = self.api.import_paths([str(first.parent), str(self.root / '8206AIXKOM即梦')])['items']
        self.api.update_item_notes([items[1]['id']], '旧备注')
        saved = json.loads((self.data / 'session.json').read_text(encoding='utf-8'))
        old_ids = [i['id'] for i in saved['items']]
        for item in saved['items']:
            for key in ('import_root', 'import_folder', 'import_folder_group'):
                item.pop(key, None)
        desktop.atomic_json(self.data / 'session.json', saved)
        self.api = desktop.AppApi(data_root=self.data)
        restored = self.api.bootstrap()['items']
        self.assertEqual([i['id'] for i in restored], old_ids)
        self.assertEqual([i['import_folder'] for i in restored], ['8201AIXKOM即梦', '8206AIXKOM即梦'])
        self.assertEqual(restored[1]['category'], '旧备注')
        self.assertEqual(restored[1]['relative_dir'], '细节')
        results = self.export()
        self.assertTrue(all(Path(r['path']).is_relative_to(self.output / '批量添加水印' / '品牌标' / r['import_folder']) for r in results))
        persisted = json.loads((self.data / 'session.json').read_text(encoding='utf-8'))
        self.assertEqual(persisted['items'], restored)

    def test_legacy_ambiguous_or_unsafe_source_is_not_guessed(self):
        source = self.picture('已移动/商品.png')
        item = self.api.import_paths([str(source)])['items'][0]
        for key in ('import_root', 'import_folder', 'import_folder_group'):
            item.pop(key, None)
        item.update(sku='旧目录名', relative_dir='')
        direct = copy.deepcopy(item); direct['id'] = 'single-file'; direct['sku'] = ''
        unsafe = copy.deepcopy(item); unsafe['id'] = 'unsafe'; unsafe.update(sku='已移动', relative_dir='..')
        desktop.atomic_json(self.data / 'session.json', {'session': {'schema_version': 2}, 'items': [item, direct, unsafe]})
        self.api = desktop.AppApi(data_root=self.data)
        self.assertTrue(all(not i['import_root'] and not i['import_folder'] for i in self.api.bootstrap()['items']))

    def test_existing_folder_choice_and_running_job_snapshot_survive_later_folder_drop(self):
        source = self.picture('8805/细节/商品.png')
        self.api.import_paths([str(source)])
        entered, release = threading.Event(), threading.Event()
        real = desktop.export_one
        def gated(*args, **kwargs):
            entered.set()
            if not release.wait(8): raise TimeoutError('test gate')
            return real(*args, **kwargs)
        with patch.object(desktop, 'export_one', side_effect=gated):
            self.api.start_export('watermark', self.config, str(self.output))
            try:
                self.assertTrue(entered.wait(8))
                self.api.import_paths([str(self.root / '8805')])
            finally:
                release.set()
            self.api._worker.join(15)
        completed = self.api.progress()['results'][0]
        self.assertEqual(Path(completed['path']).parent, self.output / '批量添加水印' / '品牌标')
        self.api.import_paths([str(source.parent)])
        current = self.api.bootstrap()['items'][0]
        self.assertEqual(current['import_folder'], '8805')
        self.assertEqual(current['relative_dir'], '细节')
        self.assertEqual(Path(self.export()[0]['path']).parent, self.output / '批量添加水印' / '品牌标' / '8805' / '细节')

    def test_compressor_request_preserves_existing_sku_and_layout(self):
        source = self.picture('8805/细节/商品.png')
        item = self.api.import_paths([str(self.root / '8805')])['items'][0]
        request = self.api._engine_request([item], {'output_mode': 'compression', 'watermark': self.config}, str(self.output))
        self.assertEqual(request['settings']['output_layout'], 'commerce_v12')
        self.assertEqual(request['items'][0]['sku'], '8805')
        self.assertEqual(request['items'][0]['output_group'], '')


if __name__ == '__main__':
    unittest.main()
