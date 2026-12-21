"""Migration must preserve committed business state and bring image sources along."""
import importlib.util
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest

SPEC = importlib.util.spec_from_file_location(
    'migration_bundle', Path(__file__).resolve().parents[1] / 'packaging/migration_bundle.py')
bundle = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(bundle)
import portable_data


class MigrationBundleTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix='aixkom-migration-fixture-')
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.source = self.root / 'installed-data'
        self.target = self.root / 'portable-app' / 'portable-data'
        self.source.mkdir()
        self.db = sqlite3.connect(self.source / 'qianchuan.sqlite3')
        self.addCleanup(self.db.close)
        self.db.execute('PRAGMA journal_mode=WAL')
        self.db.execute('CREATE TABLE qc_workbench_batch_items (stage TEXT)')
        self.db.executemany('INSERT INTO qc_workbench_batch_items VALUES (?)', [('published',), ('pending',)])
        self.db.execute('CREATE TABLE qc_excluded_products (product_id TEXT)')
        self.db.execute("INSERT INTO qc_excluded_products VALUES ('3911111111111111111')")
        self.db.commit()

    def test_snapshot_includes_live_wal_commits_and_excludes_private_login_material(self):
        bundle.write_json(self.source / 'session.json', {'items': [], 'output': str(self.root / 'old-output')})
        (self.source / '千川本机授权.db').write_bytes(b'private-fixture-do-not-copy')
        profile = self.source / '千川专用会话' / 'webview'
        profile.mkdir(parents=True)
        (profile / 'Cookies').write_bytes(b'private-fixture-do-not-copy')
        (self.source / 'workbench.lock').write_text('transient')
        original = (self.source / 'session.json').read_bytes()
        result = bundle.snapshot_data(self.source, self.target)
        self.assertEqual(result['database']['table_counts']['qc_workbench_batch_items'], 2)
        self.assertEqual(result['database']['table_counts']['qc_excluded_products'], 1)
        self.assertFalse((self.target / '千川本机授权.db').exists())
        self.assertFalse((self.target / '千川专用会话' / 'webview').exists())
        self.assertFalse((self.target / 'workbench.lock').exists())
        self.assertEqual((self.source / 'session.json').read_bytes(), original)
        self.assertEqual(self.db.execute('SELECT COUNT(*) FROM qc_workbench_batch_items').fetchone()[0], 2)

    def test_external_and_internal_images_survive_relocation_without_original_paths(self):
        external = self.root / 'photo.jpg'
        external.write_bytes(b'external-image-fixture')
        internal = self.source / '修图副本' / 'edited.png'
        internal.parent.mkdir()
        internal.write_bytes(b'internal-image-fixture')
        bundle.write_json(self.source / 'session.json', {'items': [
            {'id': 'one', 'path': str(external), 'import_root': str(external.parent)},
            {'id': 'two', 'path': str(external)},
            {'id': 'three', 'path': str(internal)},
        ], 'output': str(self.root / 'unrelated-output')})
        original = (self.source / 'session.json').read_bytes()
        result = bundle.snapshot_data(self.source, self.target)
        self.assertEqual(result['current_images'], 3)
        self.assertEqual(result['copied_external_images'], 1)
        exe = self.target.parent / 'AIXKOMToolbox.exe'
        exe.write_bytes(b'fixture')
        bundle.write_json(exe.parent / 'portable.json', dict(
            format='aixkom-toolbox-portable', version=1, data_directory='portable-data',
            source_data_root=str(self.source)))
        check = portable_data.check_portable_data(executable=exe, frozen=True)
        self.assertTrue(check['ok'], check)
        self.assertEqual(check['session']['existing_internal_images'], 3)
        restored = bundle.read_stable_json(self.target / 'session.json')
        self.assertEqual(Path(restored['items'][0]['path']).read_bytes(), external.read_bytes())
        self.assertEqual(Path(restored['items'][2]['path']).read_bytes(), internal.read_bytes())
        self.assertEqual(Path(restored['output']), self.target / 'exports')
        self.assertEqual((self.source / 'session.json').read_bytes(), original)

    def test_missing_current_image_prevents_an_incomplete_migration_package(self):
        bundle.write_json(self.source / 'session.json', {'items': [
            {'id': 'missing', 'name': 'missing.jpg', 'path': str(self.root / 'missing.jpg')}
        ]})
        with self.assertRaisesRegex(ValueError, 'source files are missing'):
            bundle.snapshot_data(self.source, self.target)

    def test_destination_cannot_overlap_installed_data(self):
        for path in (self.source, self.source / 'nested-copy', self.root):
            with self.subTest(path=path), self.assertRaisesRegex(ValueError, 'outside'):
                bundle.snapshot_data(self.source, path)


if __name__ == '__main__':
    unittest.main()
