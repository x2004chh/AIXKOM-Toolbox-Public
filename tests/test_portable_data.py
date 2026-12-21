import copy
import json
import os
import shutil
import sqlite3
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'source'))

import portable_data as portable
import desktop


class PortableDataTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(prefix='aixkom-portable-test-')
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.package = self.root / '迁移包' / 'AIXKOMToolbox'
        self.package.mkdir(parents=True)
        self.exe = self.package / 'AIXKOMToolbox.exe'
        self.exe.write_bytes(b'offline-fixture')
        self.data = self.package / portable.DATA_DIRECTORY
        self.marker = self.package / portable.MARKER_NAME
        self.config = dict(format=portable.FORMAT, version=1, data_directory='portable-data')

    def write_marker(self, **changes):
        self.marker.write_text(json.dumps(dict(self.config, **changes)), encoding='utf-8')

    def selected(self, frozen=True):
        return portable.portable_data_root(executable=self.exe, frozen=frozen)

    def initialize(self):
        return portable.initialize_portable_data(self.data, executable=self.exe, frozen=True)

    def test_only_a_frozen_program_with_explicit_marker_uses_portable_data(self):
        self.assertIsNone(self.selected())
        self.write_marker()
        self.assertIsNone(self.selected(False))
        self.assertEqual(self.selected(), self.data)
        self.assertFalse(self.data.exists(), 'Selecting a root must not initialize user data')

    def test_current_directory_does_not_change_executable_relative_root(self):
        self.write_marker()
        elsewhere = self.root / 'unrelated-cwd'
        elsewhere.mkdir()
        before = Path.cwd()
        try:
            os.chdir(elsewhere)
            self.assertEqual(self.selected(), self.data)
            with self.assertRaises(portable.PortableDataError):
                portable.portable_data_root(executable='AIXKOMToolbox.exe', frozen=True)
        finally:
            os.chdir(before)
        self.assertFalse((elsewhere / portable.DATA_DIRECTORY).exists())

    def test_invalid_or_unsupported_marker_never_falls_back_to_installed_data(self):
        cases = [dict(version=2), dict(version=True), dict(format='other'), dict(extra='ignored'),
                 dict(data_directory='../outside'), dict(data_directory=str(self.root / 'outside')),
                 dict(data_directory='portable-data/elsewhere'), dict(source_data_root='relative'),
                 dict(source_data_root='C:\\'), dict(source_data_root='https://example.invalid/root'),
                 dict(source_data_root='C:\\old\\..\\elsewhere'), dict(source_data_root=None)]
        for changes in cases:
            with self.subTest(changes=changes):
                self.write_marker(**changes)
                with self.assertRaises(portable.PortableDataError):
                    self.selected()
        for content in ('not JSON', '[]', '{"version":1,"version":1}', ' ' * 17000):
            self.marker.write_text(content, encoding='utf-8')
            with self.assertRaises(portable.PortableDataError):
                self.selected()
        self.assertFalse(self.data.exists())

    def test_installed_default_is_unchanged_and_invalid_source_marker_is_ignored(self):
        local = self.root / 'installed-localappdata'
        self.marker.write_text('invalid marker', encoding='utf-8')
        with patch.object(sys, 'frozen', False, create=True), patch.object(sys, 'executable', str(self.exe)), \
                patch.object(desktop, 'IS_MAC', False), patch.dict(os.environ, {'LOCALAPPDATA': str(local)}):
            self.assertEqual(desktop.default_data_root(), local / 'AIXKOM电商工具箱')
        with patch.object(sys, 'frozen', True, create=True), patch.object(sys, 'executable', str(self.exe)), \
                patch.object(desktop, 'IS_MAC', False), patch.dict(os.environ, {'LOCALAPPDATA': str(local)}):
            with self.assertRaises(portable.PortableDataError):
                desktop.default_data_root()
        self.marker.unlink()
        with patch.object(sys, 'frozen', True, create=True), patch.object(sys, 'executable', str(self.exe)), \
                patch.object(desktop, 'IS_MAC', False), patch.dict(os.environ, {'LOCALAPPDATA': str(local)}):
            self.assertEqual(desktop.default_data_root(), local / 'AIXKOM电商工具箱')
        self.assertFalse(local.exists())

    def test_rebase_is_bounded_to_old_root_and_does_not_mutate_inputs(self):
        source = r'C:\Users\old\AppData\Local\AIXKOM电商工具箱'
        inside = source + r'\修图副本\item\render.png'
        external = r'D:\商品原图\样衣.png'
        sibling = source + r'-backup\watermarks\mark.png'
        raw = dict(items=[dict(path=inside, original=external)], output=source + r'\exports',
                   folder_keys={source + r'\imported-assets': {'root': source}},
                   outside=sibling, url='https://example.invalid/商品', id='2000000000000004012',
                   parent=source + r'\..\outside', relative='watermarks/mark.png', enabled=True)
        original = copy.deepcopy(raw)
        result = portable.rebase_paths(raw, source.lower(), self.data)
        self.assertEqual(raw, original)
        self.assertEqual(result['items'][0]['path'], str(self.data / '修图副本' / 'item' / 'render.png'))
        self.assertEqual(result['output'], str(self.data / 'exports'))
        self.assertEqual(result['folder_keys'], {str(self.data / 'imported-assets'): {'root': str(self.data)}})
        for key in ('outside', 'url', 'id', 'parent', 'relative', 'enabled'):
            self.assertEqual(result[key], raw[key])
        self.assertEqual(result['items'][0]['original'], external)

    def test_initialization_rebases_only_known_json_and_never_reads_source_or_credentials(self):
        source = self.root / 'old-computer' / 'AIXKOM电商工具箱'
        source.mkdir(parents=True)
        untouched = source / 'session.json'
        untouched.write_text('original data must remain untouched', encoding='utf-8')
        before = untouched.read_bytes()
        self.write_marker(source_data_root=str(source))
        self.data.mkdir()
        internal = str(source / 'imported-assets' / '样衣.png')
        for name in portable.JSON_FILES:
            (self.data / name).write_text(json.dumps({'path': internal}), encoding='utf-8')
        ignored = ('千川本机授权.db', 'qianchuan.sqlite3', 'not-a-config.json')
        for name in ignored:
            (self.data / name).write_bytes(b'not-readable-as-json')
        profile = self.data / '千川专用会话' / 'webview'
        profile.mkdir(parents=True)
        (profile / 'Cookies').write_bytes(b'not-readable-as-json')
        self.assertTrue(self.initialize())
        for name in portable.JSON_FILES:
            self.assertEqual(json.loads((self.data / name).read_text(encoding='utf-8')),
                             {'path': str(self.data / 'imported-assets' / '样衣.png')})
        for name in ignored:
            self.assertEqual((self.data / name).read_bytes(), b'not-readable-as-json')
        self.assertEqual((profile / 'Cookies').read_bytes(), b'not-readable-as-json')
        self.assertEqual(untouched.read_bytes(), before)
        self.assertEqual(json.loads(self.marker.read_text(encoding='utf-8'))['source_data_root'], str(self.data))
        saved = {name: (self.data / name).read_bytes() for name in portable.JSON_FILES}
        self.assertFalse(self.initialize())
        self.assertEqual({name: (self.data / name).read_bytes() for name in portable.JSON_FILES}, saved)

    def test_portable_directory_can_be_moved_again_after_first_start(self):
        self.write_marker(source_data_root=r'C:\old\AIXKOM电商工具箱')
        self.data.mkdir()
        (self.data / 'session.json').write_text(json.dumps({'output': r'C:\old\AIXKOM电商工具箱\exports'}), encoding='utf-8')
        self.initialize()
        copy = self.root / 'second-computer'
        shutil.copytree(self.package, copy)
        target = copy / portable.DATA_DIRECTORY
        portable.initialize_portable_data(target, executable=copy / self.exe.name, frozen=True)
        self.assertEqual(json.loads((target / 'session.json').read_text(encoding='utf-8'))['output'], str(target / 'exports'))
        self.assertEqual(json.loads((self.data / 'session.json').read_text(encoding='utf-8'))['output'], str(self.data / 'exports'))

    def test_all_json_is_validated_before_any_migration_write(self):
        self.write_marker(source_data_root=r'C:\old\AIXKOM电商工具箱')
        self.data.mkdir()
        session = self.data / 'session.json'
        session.write_text(json.dumps({'output': r'C:\old\AIXKOM电商工具箱\exports'}), encoding='utf-8')
        (self.data / 'history.json').write_text('broken history', encoding='utf-8')
        before = session.read_bytes(), self.marker.read_bytes()
        with self.assertRaisesRegex(portable.PortableDataError, 'history.json'):
            self.initialize()
        self.assertEqual((session.read_bytes(), self.marker.read_bytes()), before)

    def test_wrong_initialization_root_fails_without_creating_any_directory(self):
        self.write_marker()
        wrong = self.root / 'installed-data'
        with self.assertRaises(portable.PortableDataError):
            portable.initialize_portable_data(wrong, executable=self.exe, frozen=True)
        self.assertFalse(wrong.exists())
        self.assertFalse(self.data.exists())

    def test_explicit_test_root_never_inspects_portable_marker_or_real_data(self):
        self.marker.write_text('invalid marker must not affect explicit AppApi root', encoding='utf-8')
        test_root = self.root / 'self-test-settings'
        with patch.object(sys, 'frozen', True, create=True), patch.object(sys, 'executable', str(self.exe)), \
                patch.object(portable, 'portable_config', side_effect=AssertionError('self-test read portable marker')):
            app = desktop.AppApi(data_root=test_root)
        self.assertEqual(app._root, test_root)
        self.assertEqual(app._qianchuan.db_path, test_root / 'qianchuan.sqlite3')
        self.assertEqual(app._dedicated.root, test_root / '千川专用会话')
        self.assertFalse(self.data.exists())

    def test_desktop_startup_rebases_before_app_api_without_opening_a_window(self):
        self.write_marker(source_data_root=r'C:\old\AIXKOM电商工具箱')
        self.data.mkdir()
        session = self.data / 'session.json'
        session.write_text(json.dumps({'output': r'C:\old\AIXKOM电商工具箱\exports'}), encoding='utf-8')
        def inspect_app(*, data_root):
            self.assertEqual(data_root, self.data)
            self.assertEqual(json.loads(session.read_text(encoding='utf-8'))['output'], str(self.data / 'exports'))
            raise RuntimeError('stop offline fixture before UI')
        with patch.object(sys, 'frozen', True, create=True), patch.object(sys, 'executable', str(self.exe)), \
                patch.object(desktop, 'AppApi', side_effect=inspect_app), patch.object(desktop.webview, 'create_window') as window:
            self.assertEqual(desktop.default_data_root(), self.data)
            with self.assertRaisesRegex(RuntimeError, 'stop offline fixture'):
                desktop._run_desktop(self.data, False)
            window.assert_not_called()

    def test_external_symlink_data_directory_is_rejected(self):
        self.write_marker()
        outside = self.root / 'outside-data'
        outside.mkdir()
        try:
            self.data.symlink_to(outside, target_is_directory=True)
        except OSError as exc:
            self.skipTest('当前环境不允许创建符号链接：' + str(exc))
        with self.assertRaises(portable.PortableDataError):
            self.selected()
        self.assertEqual(list(outside.iterdir()), [])

    def test_resource_symlink_cannot_rebase_into_external_directory(self):
        self.data.mkdir()
        outside = self.root / 'outside-assets'
        outside.mkdir()
        try:
            (self.data / 'imported-assets').symlink_to(outside, target_is_directory=True)
        except OSError as exc:
            self.skipTest('当前环境不允许创建符号链接：' + str(exc))
        with self.assertRaises(portable.PortableDataError):
            portable.rebase_paths({'path': r'C:\old\AIXKOM电商工具箱\imported-assets\image.png'},
                                  r'C:\old\AIXKOM电商工具箱', self.data)
        self.assertEqual(list(outside.iterdir()), [])

    def check_fixture(self):
        self.write_marker(source_data_root=r'C:\old\AIXKOM电商工具箱')
        self.data.mkdir()
        assets = self.data / 'imported-assets'
        assets.mkdir()
        (assets / '样衣.png').write_bytes(b'local-image-fixture')
        (self.data / 'session.json').write_text(json.dumps(dict(items=[
            {'path': r'C:\old\AIXKOM电商工具箱\imported-assets\样衣.png'}])), encoding='utf-8')
        db = sqlite3.connect(self.data / 'qianchuan.sqlite3')
        with db:
            db.execute('CREATE TABLE qc_workbench_batch_items(stage TEXT)')
            db.executemany('INSERT INTO qc_workbench_batch_items VALUES(?)', [('published',), ('ready',)])
            db.execute('CREATE TABLE qc_excluded_products(id TEXT)')
            db.execute("INSERT INTO qc_excluded_products VALUES('2000000000000002010')")
        db.close()

    def test_portable_check_validates_real_copy_counts_and_paths_without_mutating_database(self):
        self.check_fixture()
        before = (self.data / 'qianchuan.sqlite3').read_bytes()
        with patch.object(desktop, 'AppApi', side_effect=AssertionError('No real services in portable check')), \
                patch('socket.socket', side_effect=AssertionError('No network in portable check')):
            report = portable.check_portable_data(executable=self.exe, frozen=True)
        self.assertTrue(report['ok'], report)
        self.assertTrue(report['path_migration_applied'])
        self.assertEqual(report['session']['existing_internal_images'], 1)
        self.assertEqual(report['database']['tables'], {'qc_workbench_batch_items': 2, 'qc_excluded_products': 1})
        self.assertEqual(report['database']['item_stages'], {'published': 1, 'ready': 1})
        self.assertEqual((self.data / 'qianchuan.sqlite3').read_bytes(), before)
        self.assertFalse((self.data / 'qianchuan.sqlite3-wal').exists())

    def test_portable_check_fails_missing_images_external_references_and_device_login_data(self):
        self.check_fixture()
        (self.data / 'session.json').write_text(json.dumps(dict(items=[
            {'path': str(self.data / 'imported-assets' / 'missing.png')},
            {'path': str(self.root / 'must-not-be-probed' / 'external.png')} ])), encoding='utf-8')
        grant = self.data / '千川本机授权.db'
        grant.write_bytes(b'unreadable encrypted fixture')
        before = grant.read_bytes()
        report = portable.check_portable_data(executable=self.exe, frozen=True)
        self.assertFalse(report['ok'])
        self.assertEqual(report['session']['external_items'], 1)
        self.assertEqual(report['session']['missing_internal_images'], [str(Path('imported-assets') / 'missing.png')])
        self.assertTrue(report['private_login_data_present'])
        self.assertEqual(grant.read_bytes(), before)

    def test_portable_check_rejects_active_wal_and_corrupt_database(self):
        self.check_fixture()
        wal = self.data / 'qianchuan.sqlite3-wal'
        wal.write_bytes(b'not-a-standalone-backup')
        report = portable.check_portable_data(executable=self.exe, frozen=True)
        self.assertFalse(report['ok'])
        self.assertTrue(any('WAL' in issue for issue in report['issues']))
        wal.unlink()
        (self.data / 'qianchuan.sqlite3').write_bytes(b'corrupt fixture')
        report = portable.check_portable_data(executable=self.exe, frozen=True)
        self.assertFalse(report['ok'])
        self.assertFalse(report['database']['integrity_ok'])

    def test_actual_main_portable_check_writes_report_without_ui_or_app_api(self):
        self.check_fixture()
        report_path = self.root / 'acceptance.json'
        with patch.object(sys, 'frozen', True, create=True), patch.object(sys, 'executable', str(self.exe)), \
                patch.object(sys, 'argv', [str(self.exe), '--portable-check', str(report_path)]), \
                patch.object(desktop, 'AppApi', side_effect=AssertionError('check created a service')), \
                patch.object(desktop.webview, 'start', side_effect=AssertionError('check opened browser')):
            self.assertEqual(desktop.main(), 0)
        report = json.loads(report_path.read_text(encoding='utf-8'))
        self.assertTrue(report['ok'])
        self.assertEqual(report['mode'], 'portable-check')
        self.assertEqual(report['data_root'], str(self.data))

    def test_portable_check_report_cannot_overwrite_portable_settings_or_marker(self):
        self.check_fixture()
        for destination in (self.marker, self.data / 'session.json'):
            before = destination.read_bytes()
            with patch.object(sys, 'frozen', True, create=True), patch.object(sys, 'executable', str(self.exe)), \
                    patch.object(sys, 'argv', [str(self.exe), '--portable-check', str(destination)]):
                self.assertEqual(desktop.main(), 1)
            self.assertEqual(destination.read_bytes(), before)


if __name__ == '__main__':
    unittest.main()
