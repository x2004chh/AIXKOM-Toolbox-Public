"""L11c-1 worker build gate (DESIGN §7, §9 item 5): short private TEMP for the cargo child only,
RC2136 path budget checked before anything is created, cleanup limited to the lc-* staging this
build recorded, and a speech_worker pin in the L11a schema. Synthetic paths and a fake cargo only;
nothing is compiled."""
import hashlib
import json
import os
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

from archive import (KINDS, WORKER_KIND, WORKER_MANIFEST, WORKER_NESTED_BYTES, WORKER_PATH,
                     WORKER_PATH_BUDGET_BYTES, build_worker, digest, owned_staging, package_name,
                     validate_pins, worker_environment, worker_path_check, worker_pin, worker_temp)

COMMIT = '856ef66ea48284d39373ca3a22401c7c80316bdf'
NEW_ID = 'path+file:///E:/repo/crates/liveclip-asr-worker#0.1.0'


class FakeCargo:
    """Stands in for `cargo build`: creates one lc-* staging in the child's TEMP and records it in a
    build-script run directory, like cmake-rs (`cargo:root=`) and Cargo's new build layout."""

    def __init__(self, target, staging='lc-' + 'b' * 16, returncode=0, layout='new',
                 extra_staging=(), root_override=None):
        self.target, self.staging, self.returncode = Path(target), staging, returncode
        self.layout, self.extra_staging, self.root_override = layout, extra_staging, root_override
        self.calls = []

    def __call__(self, command, **kwargs):
        self.calls.append((command, kwargs))
        temp = Path(kwargs['env']['TEMP'])
        staging = temp / self.staging
        (staging / 'build').mkdir(parents=True)
        (staging / 'lib').mkdir()
        for name in self.extra_staging:  # created during the build, but not by this build script
            (temp / name).mkdir()
        unit = self.target / 'x86_64-pc-windows-msvc/release/build/liveclip-asr-worker/0123456789abcdef'
        out_dir = unit / 'out'
        out_dir.mkdir(parents=True)
        record = unit / 'run' / 'stdout' if self.layout == 'new' else unit / 'output'
        record.parent.mkdir(parents=True, exist_ok=True)
        recorded = self.root_override or staging
        record.write_text(f'cargo:rerun-if-changed=native\ncargo:root={recorded}\n', encoding='utf-8')
        exe = self.target / 'x86_64-pc-windows-msvc/release/liveclip-asr-worker.exe'
        exe.parent.mkdir(parents=True, exist_ok=True)
        exe.write_bytes(b'MZ synthetic worker')
        lines = [
            {'reason': 'build-script-executed', 'package_id': NEW_ID, 'out_dir': str(out_dir)},
            {'reason': 'build-script-executed', 'package_id': 'registry+https://x#cc@1.14.0',
             'out_dir': str(self.target / 'elsewhere/out')},
            {'reason': 'compiler-artifact', 'package_id': NEW_ID, 'executable': str(exe),
             'target': {'kind': ['bin'], 'name': 'liveclip-asr-worker'}},
            {'reason': 'build-finished', 'success': self.returncode == 0},
        ]
        stdout = '\n'.join(json.dumps(line) for line in lines) + '\n'
        return SimpleNamespace(returncode=self.returncode, stdout=stdout,
                               stderr='' if self.returncode == 0 else 'error: link failed')


class WorkerBuildTests(unittest.TestCase):
    def setUp(self):
        self.scratch = tempfile.TemporaryDirectory(prefix='wb-')
        self.base = Path(self.scratch.name)
        self.profile = self.base / 'p'
        self.profile.mkdir()
        self.target = self.base / 't'
        self.env = {'USERPROFILE': str(self.profile), 'TEMP': r'C:\caller\temp',
                    'TMP': r'C:\caller\temp', 'PATH': r'C:\bin'}

    def tearDown(self):
        self.scratch.cleanup()

    def build(self, cargo, **kwargs):
        return build_worker(self.target, COMMIT, base_env=self.env, runner=cargo, **kwargs)

    # --- budget -------------------------------------------------------------------------
    def test_over_budget_is_rejected_before_anything_is_created_or_run(self):
        deep = self.base / ('d' * (WORKER_PATH_BUDGET_BYTES - WORKER_NESTED_BYTES))
        cargo = FakeCargo(self.target)
        with self.assertRaisesRegex(ValueError, r'over the 200-byte budget.*RC2136'):
            build_worker(self.target, COMMIT, profile_root=deep, base_env=self.env, runner=cargo)
        self.assertEqual(cargo.calls, [])
        self.assertFalse(deep.exists())

    def test_budget_boundary(self):
        room = WORKER_PATH_BUDGET_BYTES - WORKER_NESTED_BYTES
        self.assertEqual(worker_path_check('C:\\' + 'a' * (room - 3)), WORKER_PATH_BUDGET_BYTES)
        with self.assertRaises(ValueError):
            worker_path_check('C:\\' + 'a' * (room - 2))

    def test_within_budget_is_allowed_and_reports_the_prediction(self):
        report = self.build(FakeCargo(self.target))
        temp = worker_temp(self.profile, self.target)
        self.assertEqual(report['temp'], str(temp))
        self.assertEqual(report['predicted_path_bytes'], len(str(temp)) + WORKER_NESTED_BYTES)
        self.assertLessEqual(report['predicted_path_bytes'], report['budget_bytes'])

    def test_non_ascii_temp_is_rejected(self):
        with self.assertRaisesRegex(ValueError, 'ASCII'):
            worker_path_check(r'C:\Users\用户\.aixb\0123abcd')

    def test_temp_name_is_short_and_derived_from_the_target(self):
        temp = worker_temp(r'C:\Users\u', r'E:\repo\target')
        tag = hashlib.sha256(r'E:\repo\target'.encode()).hexdigest()[:8]
        self.assertEqual(temp, Path(r'C:\Users\u\.aixb') / tag)
        self.assertNotEqual(temp, worker_temp(r'C:\Users\u', r'E:\repo\target2'))

    # --- environment --------------------------------------------------------------------
    def test_only_the_cargo_child_gets_the_short_temp(self):
        parent = dict(os.environ)
        given = dict(self.env)
        cargo = FakeCargo(self.target)
        self.build(cargo)
        self.assertEqual(dict(os.environ), parent)
        self.assertEqual(self.env, given)
        (command, kwargs), = cargo.calls
        temp = str(worker_temp(self.profile, self.target))
        self.assertEqual((kwargs['env']['TEMP'], kwargs['env']['TMP']), (temp, temp))
        self.assertEqual(kwargs['env']['CARGO_TARGET_DIR'], str(self.target))
        self.assertEqual(kwargs['env']['PATH'], r'C:\bin')
        self.assertEqual(command[:7], ['cargo', 'build', '--release', '--offline', '--locked',
                                       '-p', 'liveclip-asr-worker'])

    def test_worker_environment_copies(self):
        base = {'TEMP': 'a', 'X': '1'}
        env = worker_environment(base, 'short', 'tgt')
        self.assertEqual(base, {'TEMP': 'a', 'X': '1'})
        self.assertEqual(env, {'TEMP': 'short', 'TMP': 'short', 'X': '1', 'CARGO_TARGET_DIR': 'tgt'})

    # --- cleanup ------------------------------------------------------------------------
    def test_removes_only_its_own_staging(self):
        temp = worker_temp(self.profile, self.target)
        foreign = temp / ('lc-' + 'a' * 16)
        foreign.mkdir(parents=True)  # left by someone else before this build
        cargo = FakeCargo(self.target, extra_staging=['lc-' + 'c' * 16, 'lc-notours'])
        report = self.build(cargo)
        self.assertEqual(report['removed_staging'], [str(temp / ('lc-' + 'b' * 16))])
        self.assertTrue(foreign.is_dir())
        for name in ('lc-' + 'c' * 16, 'lc-notours'):
            self.assertTrue((temp / name).is_dir(), name)
        self.assertEqual(report['left_in_temp'], ['lc-' + 'a' * 16, 'lc-' + 'c' * 16, 'lc-notours'])

    def test_cleans_its_staging_and_private_temp_on_failure_too(self):
        temp = worker_temp(self.profile, self.target)
        with self.assertRaisesRegex(ValueError, 'exit code 1'):
            self.build(FakeCargo(self.target, returncode=1))
        self.assertFalse(temp.exists(), 'empty private TEMP is removed')
        self.assertFalse(temp.parent.exists(), 'empty .aixb created by this build is removed')

    def test_keeps_a_preexisting_private_temp_folder(self):
        temp = worker_temp(self.profile, self.target)
        temp.mkdir(parents=True)
        self.build(FakeCargo(self.target))
        self.assertTrue(temp.is_dir())
        self.assertEqual(list(temp.iterdir()), [])

    def test_never_removes_a_recorded_root_outside_the_private_temp(self):
        outside = self.base / 'other-temp' / ('lc-' + 'e' * 16)
        outside.mkdir(parents=True)
        report = self.build(FakeCargo(self.target, root_override=outside))
        self.assertEqual(report['removed_staging'], [])
        self.assertTrue(outside.is_dir())
        self.assertIn('lc-' + 'b' * 16, report['left_in_temp'])

    def test_old_cargo_build_layout_is_understood(self):
        report = self.build(FakeCargo(self.target, layout='old'))
        self.assertEqual(len(report['removed_staging']), 1)

    def test_owned_staging_ignores_preexisting_names(self):
        temp = self.base / 'tmp'
        staging = temp / ('lc-' + 'f' * 16)
        staging.mkdir(parents=True)
        out_dir = self.base / 'unit' / 'out'
        (out_dir.parent / 'run').mkdir(parents=True)
        (out_dir.parent / 'run' / 'stdout').write_text(f'cargo:root={staging}\n', encoding='utf-8')
        self.assertEqual(owned_staging([out_dir], temp, set()), [staging])
        self.assertEqual(owned_staging([out_dir], temp, {staging.name}), [])

    def test_package_name_forms(self):
        for package_id in (NEW_ID, 'path+file:///E:/x/worker#liveclip-asr-worker@0.1.0',
                           'liveclip-asr-worker 0.1.0 (path+file:///E:/x)'):
            self.assertEqual(package_name(package_id), 'liveclip-asr-worker', package_id)
        self.assertEqual(package_name('registry+https://x#cc@1.14.0'), 'cc')

    # --- pin ----------------------------------------------------------------------------
    def test_pin_matches_the_l11a_schema_and_the_built_file(self):
        report = self.build(FakeCargo(self.target))
        pin = report['pin']
        exe = Path(report['executable'])
        self.assertEqual(pin['bytes'], exe.stat().st_size)
        self.assertEqual(pin['sha256'], hashlib.sha256(exe.read_bytes()).hexdigest().upper())
        self.assertEqual((pin['kind'], pin['path'], pin['origin']), (WORKER_KIND, WORKER_PATH, 'build'))
        manifest = digest(Path(__file__).resolve().parents[2] / WORKER_MANIFEST).upper()
        self.assertIn(COMMIT, pin['source'])
        self.assertEqual(pin['approval'], f'{COMMIT} + native/MANIFEST.sha256 {manifest}')
        externals = [{'kind': kind, 'path': path, 'bytes': 1, 'sha256': 'AB' * 32,
                      'origin': origin, 'source': 's', 'approval': 'a'}
                     for kind, path, origin in KINDS if origin == 'external']
        merged = validate_pins({'schema': 1, 'artifacts': [*externals, pin]})
        self.assertEqual(merged[[k for k, _, _ in KINDS].index(WORKER_KIND)],
                         {'kind': WORKER_KIND, 'path': WORKER_PATH, 'bytes': pin['bytes'],
                          'sha256': pin['sha256']})

    def test_pin_rejects_bad_commit_and_empty_executable(self):
        exe = self.base / 'w.exe'
        exe.write_bytes(b'x')
        for commit in ('', 'HEAD', 'ABCDEF1', None):
            with self.assertRaises(ValueError):
                worker_pin(exe, commit)
        exe.write_bytes(b'')
        with self.assertRaises(ValueError):
            worker_pin(exe, COMMIT)

    def test_root_selects_the_cargo_directory_and_the_manifest(self):
        """L11c-2a builds in the HEAD copy: cargo runs there and the approval names its manifest."""
        copy = self.base / 'copy'
        (copy / WORKER_MANIFEST).parent.mkdir(parents=True)
        (copy / WORKER_MANIFEST).write_bytes(b'copy manifest\n')
        cargo = FakeCargo(self.target)
        report = self.build(cargo, root=copy)
        (_, kwargs), = cargo.calls
        self.assertEqual(Path(kwargs['cwd']), copy)
        manifest = hashlib.sha256(b'copy manifest\n').hexdigest().upper()
        self.assertEqual(report['pin']['approval'], f'{COMMIT} + native/MANIFEST.sha256 {manifest}')

    def test_missing_executable_message_fails(self):
        class NoExe(FakeCargo):
            def __call__(self, command, **kwargs):
                result = super().__call__(command, **kwargs)
                result.stdout = '\n'.join(l for l in result.stdout.splitlines()
                                          if 'compiler-artifact' not in l)
                return result
        with self.assertRaisesRegex(ValueError, 'one worker executable'):
            self.build(NoExe(self.target))


if __name__ == '__main__':
    unittest.main()
