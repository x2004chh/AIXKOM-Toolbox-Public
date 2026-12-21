"""L11b-2r pins.py: the repository release-pins.json (schema 2, the three external pins, no
`omitted`) is computed read-only from the materials directory; a red-line path is refused before
any filesystem access, and nothing is ever written. Synthetic materials in a TemporaryDirectory
only: no test reads the real materials directory or the real model (the byte-for-byte comparison
with E:\\aixkom-materials is run by hand)."""
import hashlib
import io
import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import pins
from archive import (KINDS, PINS_RELATIVE, WORKER_KIND, WORKER_PATH, check_release_pins,
                     check_repository_pins, read_pins_doc)

ROOT = Path(__file__).resolve().parents[2]
RED_SPELLINGS = (
    r'E:\LiveClipStudio', r'e:\liveclipstudio', 'E:/LiveClipStudio/', r'E:\LiveClipStudio\\',
    r'E:\LiveClipStudio\sub\deeper', r'E:\aixkom-materials\..\LiveClipStudio',
    r'E:\x\.\..\LIVECLIPSTUDIO\.', r'\\?\E:\LiveClipStudio', r'E:\直播素材', r'e:/直播素材/a',
    r'E:\直播回放下载\\', r'C:\Users\SampleUser\AppData\Local\AIXKOM电商工具箱',
    r'c:\users\SampleUser\appdata\local\aixkom电商工具箱\sub', '  E:\\LiveClipStudio  ')
EXTERNAL_KINDS = [kind for kind, _, origin in KINDS if origin == 'external']
SYNTHETIC = {'ffmpeg': b'synthetic ffmpeg', 'ffprobe': b'synthetic ffprobe',
             'speech_model': b'synthetic ggml model'}


def materials(base, ffmpeg=b'synthetic ffmpeg', ffprobe=b'synthetic ffprobe',
              model=b'synthetic ggml model'):
    """A synthetic materials directory; None leaves that file out."""
    base = Path(base)
    for relative, data in (('recording-tools/ffmpeg.exe', ffmpeg),
                           ('recording-tools/ffprobe.exe', ffprobe),
                           ('models/whisper/ggml-model.bin', model)):
        path = base / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        if data is not None:
            path.write_bytes(data)
    return base


def tree(folder):
    return sorted((p.relative_to(folder).as_posix(), p.stat().st_size if p.is_file() else None)
                  for p in Path(folder).rglob('*'))


def forbidden(*args, **kwargs):
    raise AssertionError(f'filesystem touched: {args!r}')


def worker_pin():
    return {'kind': WORKER_KIND, 'path': WORKER_PATH, 'bytes': 7, 'sha256': 'AB' * 32,
            'origin': 'build', 'source': 'cargo build … @ 0123abc', 'approval': '0123abc + manifest'}


class RedLineTests(unittest.TestCase):
    def test_every_spelling_of_a_red_line_is_recognised(self):
        for path in RED_SPELLINGS:
            with self.subTest(path=path):
                self.assertIsNotNone(pins.red_line_of(path))

    def test_neighbours_are_not_red_lines(self):
        for path in (r'E:\LiveClipStudio2', r'E:\LiveClip', r'E:\aixkom-materials', 'E:\\',
                     r'E:\直播素材备份', r'E:\x\LiveClipStudio',
                     r'C:\Users\SampleUser\AppData\Local\AIXKOM电商工具箱-rust-dev',
                     r'C:\Users\SampleUser\AppData\Local'):
            with self.subTest(path=path):
                self.assertIsNone(pins.red_line_of(path))

    def test_localappdata_red_line_follows_the_environment(self):
        with mock.patch.dict(os.environ, {'LOCALAPPDATA': r'D:\Profile\Local'}):
            self.assertIsNotNone(pins.red_line_of(r'd:/profile/local/aixkom电商工具箱/x'))
            self.assertIsNone(pins.red_line_of(r'D:\Profile\Local\other'))

    def test_red_line_is_refused_before_any_filesystem_access(self):
        with mock.patch('os.lstat', forbidden), mock.patch('os.stat', forbidden), \
                mock.patch('os.scandir', forbidden), mock.patch('io.open', forbidden), \
                mock.patch.object(Path, 'is_dir', forbidden), \
                mock.patch.object(Path, 'exists', forbidden):
            for path in RED_SPELLINGS:
                with self.subTest(path=path):
                    with self.assertRaisesRegex(ValueError, '红线'):
                        pins.pins_document(path)

    def test_cli_exits_2_on_a_red_line_and_prints_nothing(self):
        stdout = io.BytesIO()
        with mock.patch('sys.stderr', io.StringIO()) as stderr, \
                mock.patch('os.lstat', forbidden), mock.patch('io.open', forbidden):
            self.assertEqual(pins.main([r'E:\LiveClipStudio'], stdout=stdout), 2)
        self.assertEqual(stdout.getvalue(), b'')
        self.assertIn('红线', stderr.getvalue())

    def test_empty_or_invalid_paths_are_rejected(self):
        for path in ('', '   ', 'E:\\a\0b'):
            with self.subTest(path=path):
                with self.assertRaises(ValueError):
                    pins.pins_document(path)


class ComputeTests(unittest.TestCase):
    def setUp(self):
        self.scratch = tempfile.TemporaryDirectory(prefix='pins-')
        self.base = Path(self.scratch.name)

    def tearDown(self):
        self.scratch.cleanup()

    def test_document_is_the_three_external_form(self):
        root = materials(self.base / 'm')
        doc = pins.pins_document(root)
        self.assertEqual(doc['schema'], 2)
        self.assertEqual(list(doc), ['schema', 'artifacts'], 'no omitted')
        self.assertEqual([item['kind'] for item in doc['artifacts']], EXTERNAL_KINDS)
        fixed = {kind: path for kind, path, _ in KINDS}
        for item in doc['artifacts']:
            kind, data = item['kind'], SYNTHETIC[item['kind']]
            with self.subTest(kind=kind):
                self.assertEqual(item['path'], fixed[kind])
                self.assertEqual(item['bytes'], len(data))
                self.assertEqual(item['sha256'], hashlib.sha256(data).hexdigest().upper())
                self.assertEqual(item['origin'], 'external')
        tools, model = doc['artifacts'][:2], doc['artifacts'][2]
        for item in tools:
            self.assertEqual(list(item)[5:], ['source', 'approval', 'version', 'license'])
            self.assertEqual((item['source'], item['approval'], item['version'], item['license']),
                             (pins.SOURCE, pins.APPROVAL, pins.VERSION, pins.LICENSE))
        self.assertEqual(list(model)[5:], ['source', 'approval', 'license'], 'no version')
        self.assertEqual((model['source'], model['approval'], model['license']),
                         (pins.MODEL_SOURCE, pins.MODEL_APPROVAL, pins.MODEL_LICENSE))
        repository = check_repository_pins(doc)
        self.assertEqual([p['kind'] for p in repository['pins']], EXTERNAL_KINDS)
        self.assertEqual(repository['omitted'], [])
        # without the worker pin (appended by archive.py in the HEAD copy) build.rs would refuse it
        with self.assertRaisesRegex(ValueError, 'missing pins.*speech_worker'):
            check_release_pins(doc)

    def test_constants_match_the_order(self):
        self.assertIn('9.0.2-essentials_build', pins.SOURCE)
        self.assertIn('--enable-gpl --enable-version3', pins.SOURCE)
        self.assertIn('无 --enable-nonfree', pins.SOURCE)
        self.assertEqual(pins.APPROVAL, '参考摘要，未随源码分发。请自行核对来源和使用许可。')
        self.assertEqual(pins.VERSION, '9.0.2-essentials_build-www.gyan.dev')
        self.assertEqual(pins.LICENSE, 'GPL-3.0-or-later')
        self.assertEqual(pins.MODEL_SOURCE, '外部 Whisper 模型，来源和量化方式未核实')
        self.assertEqual(pins.MODEL_APPROVAL, '参考摘要，未随源码分发。请自行核对来源和使用许可。')
        self.assertEqual(pins.MODEL_LICENSE, '未核实，不随源码分发')
        self.assertEqual([item[0] for item in pins.EXTERNALS], EXTERNAL_KINDS)
        for name in ('OMIT_REASON', 'OMIT_APPROVAL', 'OMITTED_KINDS'):
            self.assertFalse(hasattr(pins, name), f'{name} is no longer used')

    def test_render_is_utf8_lf_json_with_a_trailing_newline(self):
        doc = pins.pins_document(materials(self.base / 'm'))
        data = pins.render(doc)
        self.assertNotIn(b'\r', data)
        self.assertTrue(data.endswith(b'}\n'))
        self.assertFalse(data.startswith(b'\xef\xbb\xbf'))
        self.assertEqual(json.loads(data.decode('utf-8')), doc)
        self.assertIn('未随源码分发'.encode('utf-8'), data, 'non-ASCII is kept, not escaped')
        self.assertNotIn(b'"omitted"', data)

    def test_missing_empty_or_irregular_inputs_are_rejected(self):
        for index, (ffmpeg, ffprobe, model, pattern) in enumerate((
                (b'x', None, b'm', '不存在'), (None, b'x', b'm', '不存在'),
                (b'x', b'x', None, 'speech_model.*不存在'), (b'', b'x', b'm', '长度为 0'),
                (b'x', b'x', b'', 'speech_model.*长度为 0'))):
            with self.subTest(index=index):
                with self.assertRaisesRegex(ValueError, pattern):
                    pins.pins_document(materials(self.base / f'm{index}', ffmpeg, ffprobe, model))
        root = materials(self.base / 'dir', model=None)
        (root / 'models' / 'whisper' / 'ggml-model.bin').mkdir()
        with self.assertRaisesRegex(ValueError, '不是普通文件'):
            pins.pins_document(root)
        root = materials(self.base / 'nomodels', model=None)
        (root / 'models' / 'whisper').rmdir()
        (root / 'models').rmdir()
        with self.assertRaisesRegex(ValueError, 'speech_model.*不存在'):
            pins.pins_document(root)
        with self.assertRaisesRegex(ValueError, '不是目录'):
            pins.pins_document(self.base / 'absent')

    def test_linked_materials_are_rejected(self):
        try:
            import _winapi
        except ImportError:
            self.skipTest('Windows junctions only')
        real = materials(self.base / 'real')
        _winapi.CreateJunction(str(real), str(self.base / 'linked'))
        try:
            with self.assertRaisesRegex(ValueError, '联接'):
                pins.pins_document(self.base / 'linked')
            with self.assertRaisesRegex(ValueError, '联接'):
                pins.pins_document(self.base / 'linked' / 'recording-tools' / '..')
        finally:
            (self.base / 'linked').rmdir()  # the junction only; its target stays
        self.assertTrue((real / 'recording-tools' / 'ffmpeg.exe').is_file())

    def test_a_linked_folder_inside_the_materials_is_rejected(self):
        try:
            import _winapi
        except ImportError:
            self.skipTest('Windows junctions only')
        elsewhere = materials(self.base / 'elsewhere')
        for name in ('models', 'recording-tools'):
            with self.subTest(folder=name):
                root = materials(self.base / f'in-{name}')
                folder = root / name
                for path in sorted(folder.rglob('*'), reverse=True):
                    path.unlink() if path.is_file() else path.rmdir()
                folder.rmdir()
                _winapi.CreateJunction(str(elsewhere / name), str(folder))
                try:
                    with self.assertRaisesRegex(ValueError, '上级目录.*联接'):
                        pins.pins_document(root)
                finally:
                    folder.rmdir()  # the junction only
        self.assertTrue((elsewhere / 'models' / 'whisper' / 'ggml-model.bin').is_file())

    def test_nothing_is_written(self):
        root = materials(self.base / 'm')
        before = tree(self.base)
        real_open, modes = io.open, []

        def spy(file, mode='r', *args, **kwargs):
            modes.append(mode)
            return real_open(file, mode, *args, **kwargs)

        stdout = io.BytesIO()
        with mock.patch('io.open', spy):
            self.assertEqual(pins.main([str(root)], stdout=stdout), 0)
        self.assertEqual(len(modes), 3, 'the three inputs were read')
        self.assertTrue(all(set(mode) <= set('rbt') for mode in modes), modes)
        self.assertEqual(tree(self.base), before)
        self.assertEqual(json.loads(stdout.getvalue()), pins.pins_document(root))

    def test_compare_mode(self):
        root = materials(self.base / 'm')
        target = self.base / 'expected.json'
        target.write_bytes(pins.render(pins.pins_document(root)))
        with mock.patch('sys.stderr', io.StringIO()):
            self.assertEqual(pins.main([str(root), '--compare', str(target)]), 0)
            target.write_bytes(target.read_bytes().replace(b'\n', b'\r\n'))
            self.assertEqual(pins.main([str(root), '--compare', str(target)]), 1)
            self.assertEqual(pins.main([str(root), '--compare', str(self.base / 'none.json')]), 1)
            self.assertEqual(pins.main([r'E:\直播素材', '--compare', str(target)]), 2)


class RepositoryFileTests(unittest.TestCase):
    """The committed packaging/rust/release-pins.json (read as text; nothing it pins is opened)."""

    def setUp(self):
        self.path = ROOT / PINS_RELATIVE
        self.data = self.path.read_bytes()
        self.doc = read_pins_doc(self.path)

    def test_is_the_three_external_form_in_pins_py_format(self):
        self.assertEqual(list(self.doc), ['schema', 'artifacts'], 'schema 2 without omitted')
        self.assertEqual(self.doc['schema'], 2)
        checked = check_repository_pins(self.doc)
        self.assertEqual(checked['omitted'], [])
        self.assertEqual([(p['kind'], p['bytes'], p['sha256']) for p in checked['pins']], [
            ('ffmpeg', 105423872, '3256173F3F8BFFD7DF12227C68ADF68025EDB1832273A9530688A7BB1ED8EDEC'),
            ('ffprobe', 105221120, 'F0D36ECBBDD3BCFAC3EFA078C96C7271C2E68B3810595552AC3B7F17E9A65C52'),
            ('speech_model', 574041195,
             '394221709CD5AD1F40C46E6031CA61BCE88931E6E088C188294C6D5A55FFA7E2'),
        ])
        self.assertEqual(self.data, pins.render(self.doc), 'byte format of pins.py (LF, UTF-8)')
        for item in self.doc['artifacts']:
            with self.subTest(kind=item['kind']):
                self.assertEqual({key: item[key] for key in list(item)[5:]},
                                 pins.metadata(item['kind']))

    def test_complete_only_after_the_packaging_run_appends_the_worker_pin(self):
        with self.assertRaisesRegex(ValueError, 'missing pins.*speech_worker'):
            check_release_pins(self.doc)
        self.doc['artifacts'].append(worker_pin())
        checked = check_release_pins(self.doc)
        self.assertEqual([p['kind'] for p in checked['pins']], [kind for kind, _, _ in KINDS])
        self.assertEqual(checked['omitted'], [])
        with self.assertRaisesRegex(ValueError, 'speech_worker'):
            check_repository_pins(self.doc)  # the worker pin never belongs in the repository file


if __name__ == '__main__':
    unittest.main()
