"""L11c-2b2: verify_package.py on small synthetic ZIPs built here; the self-test is a stub, no
real package, EXE, model or materials are read."""
import hashlib
import io
import json
import os
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

import archive
import verify_package as vp

TOP = vp.TOP
DEEP_LICENSE = 'licenses/rust/turbojpeg-sys-1.2.0/libjpeg-turbo/release/License.rtf'


def sha(data):
    return hashlib.sha256(data).hexdigest()


def package_files():
    """A tiny package that passes allowlist.json: the four pins, the EXE and the top-level files."""
    files = {archive.EXE: b'MZ main', 'README.md': b'readme\n', 'THIRD_PARTY_NOTICES.txt': b'n\n',
             'Cargo.lock': b'lock\n', 'ui_dist/index.html': b'<html>',
             'ui_dist/assets/index-a.js': b'js', 'runtime/lightcraft/lightcraft-cli.exe': b'cli',
             'licenses/lightcraft/NOTICE': b'notice', DEEP_LICENSE: b'rtf'}
    records = []
    for kind, path, origin in archive.KINDS:
        data = f'{kind} bytes'.encode()
        files[path] = data
        records.append({'kind': kind, 'path': path, 'bytes': len(data),
                        'sha256': sha(data).upper(), 'origin': origin, 'source': 's',
                        'approval': 'a'})
    files['build-info.json'] = json.dumps({'release_tier': archive.TIER, 'resource_pins': records,
                                           'omitted': []}).encode()
    return files, records


def good_report(records):
    return json.dumps({'ok': True, 'temporary_root_removed': True, 'release_tier': archive.TIER,
                       'checks': {key: True for key in archive.RELEASE_CHECKS},
                       'resource_pins': [{k: r[k] for k in ('kind', 'bytes', 'sha256')}
                                         for r in records],
                       'omitted': []}) + '\n'


class Runner:
    def __init__(self, stdout, returncode=0, raises=None):
        self.stdout, self.returncode, self.raises, self.calls = stdout, returncode, raises, []

    def __call__(self, command, **kwargs):
        self.calls.append((command, kwargs))
        if self.raises:
            raise self.raises
        return SimpleNamespace(returncode=self.returncode, stdout=self.stdout, stderr='')


class VerifyBase(unittest.TestCase):
    def setUp(self):
        self.scratch = tempfile.TemporaryDirectory(prefix='v-')
        self.base = Path(self.scratch.name)
        self.work = self.base / 'w'
        self.work.mkdir()
        self.files, self.records = package_files()

    def tearDown(self):
        self.scratch.cleanup()

    def make_zip(self, files=None, sha_files=None, extra_members=(), sums=None):
        """Writes the ZIP (+ SHA256.json from `sha_files`, default the files) and SHA256SUMS.txt."""
        files = self.files if files is None else files
        listed = files if sha_files is None else sha_files
        manifest = {name: sha(data) for name, data in sorted(listed.items())}
        path = self.base / 'AIXKOMToolboxRust-Windows-x64.zip'
        with ZipFile(path, 'w', ZIP_DEFLATED) as zipped:
            for name, data in sorted(files.items()):
                zipped.writestr(f'{TOP}/{name}', data)
            zipped.writestr(f'{TOP}/SHA256.json', json.dumps(manifest))
            for name, data in extra_members:
                zipped.writestr(ZipInfo(name), data)
        digest = sums or sha(path.read_bytes())
        (self.base / 'SHA256SUMS.txt').write_text(f'{digest}  {path.name}\n', encoding='ascii')
        return path

    def verify(self, path, runner=None):
        self.runner = runner or Runner(good_report(self.records))
        return vp.verify(path, work_root=self.work, system_root=r'C:\Windows', runner=self.runner)

    def assert_work_root_empty(self):
        self.assertEqual(list(self.work.iterdir()), [], 'both trees and 验收 包 removed')

    def assert_fails(self, path, pattern, runner=None, self_test=False):
        with self.assertRaisesRegex(vp.CheckError, pattern) as raised:
            self.verify(path, runner)
        self.assertEqual(bool(self.runner.calls), self_test)
        self.assert_work_root_empty()
        return str(raised.exception)


class SuccessTests(VerifyBase):
    def test_both_extractions_pass_and_the_self_test_runs_in_the_deep_root(self):
        summary = self.verify(self.make_zip())
        self.assertTrue(summary['ok'])
        self.assertEqual(summary['members'], len(self.files) + 1)
        self.assertEqual(summary['clean']['files'], len(self.files) + 1)
        deep = summary['deep']
        self.assertGreater(deep['root_chars'], 200)
        self.assertLessEqual(deep['root_chars'], vp.DEEP_MAX_CHARS)
        self.assertIn(os.sep + '验收 包' + os.sep, deep['root'])
        self.assertIn(vp.DEEP_UNIT, deep['root'])
        self.assertTrue(deep['root'].endswith(os.sep + TOP))
        self.assertGreater(deep['deepest_path_chars'], 260, 'beyond MAX_PATH, read via \\\\?\\')
        (command, kwargs), = self.runner.calls
        self.assertEqual(command, [str(Path(deep['root']) / archive.EXE), '--self-test'])
        self.assertEqual(kwargs['cwd'], deep['root'])
        self.assertEqual(sorted(kwargs['env']), ['APPDATA', 'LOCALAPPDATA', 'PATH', 'SystemRoot',
                                                 'TEMP', 'TMP', 'USERPROFILE', 'WINDIR'])
        self.assertEqual(kwargs['env']['PATH'], r'C:\Windows\System32')
        self.assertEqual(kwargs['timeout'], archive.SELF_TEST_TIMEOUT)
        self.assertEqual(summary['removed'], {'clean': True, 'deep': True})
        self.assert_work_root_empty()

    def test_main_prints_json_and_exits_0(self):
        path = self.make_zip()
        out = io.StringIO()
        original = vp.verify
        try:
            vp.verify = lambda *args, **kwargs: original(
                *args[:4], timeout=args[4], system_root=r'C:\Windows',
                runner=Runner(good_report(self.records)))
            code = vp.main([str(path), '--work-root', str(self.work)], stdout=out)
        finally:
            vp.verify = original
        self.assertEqual(code, 0)
        self.assertTrue(json.loads(out.getvalue())['ok'])


class RejectionTests(VerifyBase):
    def test_hash_mismatch(self):
        listed = dict(self.files, **{'README.md': b'other\n'})
        message = self.assert_fails(self.make_zip(sha_files=listed), 'SHA-256 differs')
        self.assertIn('README.md', message)

    def test_extra_file(self):
        files = dict(self.files, **{'licenses/lightcraft/EXTRA.txt': b'x'})
        message = self.assert_fails(self.make_zip(files=files, sha_files=self.files),
                                    'not listed')
        self.assertIn('licenses/lightcraft/EXTRA.txt', message)

    def test_missing_file(self):
        files = {k: v for k, v in self.files.items() if k != 'licenses/lightcraft/NOTICE'}
        message = self.assert_fails(self.make_zip(files=files, sha_files=self.files), 'missing')
        self.assertIn('licenses/lightcraft/NOTICE', message)

    def test_escaping_or_foreign_members_are_rejected_before_anything_is_written(self):
        for index, name in enumerate(('../evil.txt', f'{TOP}/../evil.txt', '/abs/evil.txt',
                                      'C:/evil.txt', f'{TOP}/a/./b', 'Other/evil.txt', 'evil.txt',
                                      f'{TOP}/CON', f'{TOP}/README.MD')):
            with self.subTest(name=name):
                path = self.make_zip(extra_members=[(name, b'x')])
                self.assert_fails(path, 'rejected before extraction|not under|duplicated')
                self.assertFalse((self.base / 'evil.txt').exists())
                self.assertFalse((self.work.parent / 'evil.txt').exists())

    def test_link_and_directory_members_are_rejected(self):
        link = ZipInfo(f'{TOP}/runtime/link')
        link.external_attr = (stat.S_IFLNK | 0o777) << 16
        folder = ZipInfo(f'{TOP}/extra/')
        for member in (link, folder):
            with self.subTest(name=member.filename):
                path = self.base / 'AIXKOMToolboxRust-Windows-x64.zip'
                self.make_zip()
                with ZipFile(path, 'a') as zipped:
                    zipped.writestr(member, b'../../x')
                digest = sha(path.read_bytes())
                (self.base / 'SHA256SUMS.txt').write_text(f'{digest}  {path.name}\n',
                                                          encoding='ascii')
                # a directory entry already fails the name check (its trailing / is an empty
                # segment); either way nothing is extracted
                self.assert_fails(path, 'not a regular file|empty, . or .. segment')

    def test_sums_mismatch_is_rejected_before_extraction(self):
        self.assert_fails(self.make_zip(sums='0' * 64), 'SHA256SUMS.txt says')
        (self.base / 'SHA256SUMS.txt').write_text('a  b\nc  d\n', encoding='ascii')
        self.assert_fails(self.base / 'AIXKOMToolboxRust-Windows-x64.zip', 'exactly one line')

    def test_blacklisted_file_listed_in_sha256_json(self):
        files = dict(self.files, **{'aixkom-toolbox-rustdev.pdb': b'pdb'})
        self.assert_fails(self.make_zip(files=files), r'blacklisted by \*\*/\*\.pdb')

    def test_unpinned_file_under_runtime_liveclip(self):
        files = dict(self.files, **{'runtime/liveclip/bin/VCRUNTIME140.dll': b'dll'})
        self.assert_fails(self.make_zip(files=files), 'blacklisted')

    def test_pin_differing_from_build_info(self):
        files = dict(self.files, **{archive.KINDS[0][1]: b'tampered but listed'})
        self.assert_fails(self.make_zip(files=files), 'does not match build-info.json')

    def test_self_test_not_ok_nonzero_or_timeout(self):
        path = self.make_zip()
        bad = json.loads(good_report(self.records))
        bad['ok'] = False
        self.assert_fails(path, 'ok is not true', Runner(json.dumps(bad) + '\n', 1), True)
        self.assert_fails(path, 'exit code 3', Runner(good_report(self.records), 3), True)
        self.assert_fails(path, 'exactly one JSON object', Runner('', 0), True)
        timeout = Runner('', raises=subprocess.TimeoutExpired('exe', 180))
        self.assert_fails(path, 'within 180 s', timeout, True)

    def test_existing_acceptance_folder_is_refused_and_untouched(self):
        marker = self.work / '验收 包' / 'keep.txt'
        marker.parent.mkdir()
        marker.write_bytes(b'keep')
        with self.assertRaisesRegex(vp.InputError, 'already exists'):
            self.verify(self.make_zip())
        self.assertEqual(marker.read_bytes(), b'keep')
        self.assertEqual(sorted(p.name for p in self.work.iterdir()), ['验收 包'])

    def test_bad_input_exits_2(self):
        self.assertEqual(vp.main([str(self.base / 'no.zip'), '--work-root', str(self.work)]), 2)
        path = self.make_zip()
        (self.base / 'SHA256SUMS.txt').unlink()
        self.assertEqual(vp.main([str(path), '--work-root', str(self.work)]), 2)

    def test_failed_check_exits_1(self):
        path = self.make_zip(sums='0' * 64)
        self.assertEqual(vp.main([str(path), '--work-root', str(self.work)]), 1)
        self.assert_work_root_empty()


class DeepRootTests(unittest.TestCase):
    def test_length_window(self):
        for work in (r'C:\T', r'C:\Users\SampleUser\AppData\Local\Temp',
                     'C:\\' + 'x' * 120):
            with self.subTest(work=work):
                parent, root = vp.deep_install_root(work)
                self.assertEqual(parent.name, '验收 包')
                self.assertTrue(vp.DEEP_MIN_CHARS <= len(str(root)) <= vp.DEEP_MAX_CHARS)
        with self.assertRaises(vp.InputError):
            vp.deep_install_root('C:\\' + 'x' * 230)


if __name__ == '__main__':
    unittest.main()
