"""L11c-2a packaging flow (migration/l11c-2/README.md): HEAD is exported to a one-off short copy,
the worker pin is appended only to the copy's release-pins.json, the repository file is never
written, and the copy is removed on every path. Synthetic trees and stub tools only: nothing is
compiled and git is never run."""
import hashlib
import io
import json
import re
import subprocess
import tarfile
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock
from zipfile import ZipFile

import archive
from archive import (ALLOWLIST_RELATIVE, EXE, KINDS, LICENSE_FILES, MIN_FREE_BYTES, OUT_RELATIVE,
                     PINS_RELATIVE, RUST_LICENSE_INDEX, WORKER_KIND, WORKER_MANIFEST,
                     WORKER_PACKAGE, WORKER_PATH, check_allowlist_rules, check_license_tree,
                     check_liveclip_tree, check_package_paths, check_release_pins,
                     check_repository_pins, check_zip_names, license_manifest, load_allowlist,
                     copy_root_for, digest, extract_tar, file_state, load_external_pins, package,
                     space_preflight, validate_external_pins, validate_pins)

COMMIT = '0123456789abcdef0123456789abcdef01234567'
NEW_ID = 'path+file:///C:/copy/crates/liveclip-asr-worker#0.1.0'
GIB = 1 << 30
EXTERNALS = [kind for kind in KINDS if kind[2] == 'external']
TOOLS = EXTERNALS[:2]  # ffmpeg, ffprobe: the only pins when the speech pair is omitted
SPEECH = ('speech_worker', 'speech_model')
REASON = '模型出处与再分发许可无法证明（用户 12-16 裁定），模型不随包、转写降级为仅 SRT 导入'
# Only used to build the synthetic self-test output of FakeTools; the real code disappears once
# L11c-2b1 is merged, the synthetic reason does not depend on it.
PENDING = 'liveclip_tool_probe_pending_l11c'
# L11c-2b2: one synthetic crate in the synthetic licenses/rust/INDEX.json
RUST_DEMO = 'licenses/rust/demo-1.0.0/LICENSE-MIT'
RUST_DEMO_TEXT = 'demo MIT text\n'


def rust_index(lock_text, demo=RUST_DEMO_TEXT):
    data = demo.encode('utf-8')
    return json.dumps({
        'schema': 1,
        'cargo_lock_sha256': hashlib.sha256(lock_text.encode('utf-8')).hexdigest().upper(),
        'packages': [{'name': 'demo', 'version': '1.0.0', 'directory': 'demo-1.0.0',
                      'files': [{'name': 'LICENSE-MIT', 'bytes': len(data),
                                 'sha256': hashlib.sha256(data).hexdigest()}]}]}) + '\n'


def omission(kind):
    return {'kind': kind, 'reason': REASON, 'approval': 'example.md 决策日志 12-16 17:15'}


def ns(returncode=0, stdout='', stderr=''):
    return SimpleNamespace(returncode=returncode, stdout=stdout, stderr=stderr)


def write(path, data):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data if isinstance(data, bytes) else data.encode('utf-8'))
    return path


def worker_entry():
    return {'kind': WORKER_KIND, 'path': WORKER_PATH, 'bytes': 5, 'sha256': 'AB' * 32,
            'origin': 'build', 'source': 'stale worker', 'approval': 'stale approval'}


class Case:
    """A synthetic repository (its files are HEAD), a runtime/liveclip source with the three
    externals, a LightCraft runtime and a profile root. pins='external': schema 1 with the three
    externals (L11c-2a); 'external-2': schema 2 with the three externals and no omitted, the form
    of the repository file since L11b-2r; 'omitted': only ffmpeg and ffprobe plus the speech pair
    omitted (the L11b-2 schema 2 mechanism, kept as a fallback)."""

    def __init__(self, base, pins='external'):
        self.base = Path(base)
        self.root = self.base / 'r'
        self.profile = self.base / 'p'
        self.profile.mkdir(parents=True)
        self.out = self.root / OUT_RELATIVE
        self.git = write(self.base / 'g' / 'git.exe', b'not git')
        self.runtime = self.base / 'lc'
        artifacts = []
        for index, (kind, path, origin) in enumerate(TOOLS if pins == 'omitted' else EXTERNALS):
            data = f'{kind} synthetic artifact {index}'.encode()
            write(self.runtime / Path(path).relative_to('runtime/liveclip'), data)
            artifacts.append({'kind': kind, 'path': path, 'bytes': len(data),
                              'sha256': hashlib.sha256(data).hexdigest().upper(),
                              'origin': origin, 'source': f'{kind} synthetic',
                              'approval': 'example.md:1'})
        self.doc = {'schema': 1, 'artifacts': artifacts}
        if pins == 'external-2':
            self.doc = {'schema': 2, 'artifacts': artifacts}
        if pins == 'omitted':
            self.doc = {'schema': 2, 'artifacts': artifacts,
                        'omitted': [omission(kind) for kind in SPEECH]}
        # the root NOTICE is the 1.10 baseline; the packaged one is packaging/rust's (L11c-2b2)
        files = {'Cargo.lock': 'lock v1\n', 'THIRD_PARTY_NOTICES.txt': 'notices 1.10\n',
                 archive.NOTICE_RELATIVE: 'rust notices\n',
                 'packaging/rust/README.md': 'readme\n', 'source/ui_dist/index.html': '<html>',
                 WORKER_MANIFEST: 'manifest\n', 'migration/r04/msvc-native.cmake': 'set()\n',
                 **{name: name for name in LICENSE_FILES},
                 # L11c-2b2: the real rules and a synthetic Rust licence index for 'lock v1'
                 ALLOWLIST_RELATIVE: (archive.ROOT / ALLOWLIST_RELATIVE).read_text(encoding='utf-8'),
                 RUST_LICENSE_INDEX: rust_index('lock v1\n'), RUST_DEMO: RUST_DEMO_TEXT}
        if pins in ('external', 'external-2', 'omitted'):
            files[PINS_RELATIVE] = json.dumps(self.doc, ensure_ascii=False, indent=2) + '\n'
        elif pins == 'with-worker':
            doc = {'schema': 1, 'artifacts': [*artifacts, worker_entry()]}
            files[PINS_RELATIVE] = json.dumps(doc, ensure_ascii=False, indent=2) + '\n'
        for name, text in files.items():
            write(self.root / name, text)
        self.pins_file = self.root / PINS_RELATIVE
        self.lightcraft = self.base / 'lcr'
        write(self.lightcraft / 'lightcraft-cli.exe', b'cli')
        write(self.lightcraft / 'cli.pdb', b'pdb')
        self.copy = copy_root_for(self.profile, self.root, COMMIT)
        self.env = {'USERPROFILE': str(self.profile), 'PATH': r'C:\bin',
                    'CARGO_TARGET_DIR': str(self.root / 'target'),
                    'CMAKE_TOOLCHAIN_FILE': str(self.root / 'migration/r04/msvc-native.cmake')}

    def tar(self, overrides=None):
        """What `git archive --format=tar HEAD` would stream for this tree (with its pax header)."""
        overrides = overrides or {}
        buffer = io.BytesIO()
        with tarfile.open(fileobj=buffer, mode='w', format=tarfile.PAX_FORMAT,
                          pax_headers={'comment': COMMIT}) as tar:
            for path in sorted(self.root.rglob('*')):
                relative = path.relative_to(self.root).as_posix()
                if relative.startswith(('target', OUT_RELATIVE)):
                    continue
                if path.is_dir():
                    info = tarfile.TarInfo(relative)
                    info.type, info.mode = tarfile.DIRTYPE, 0o755
                    tar.addfile(info)
                    continue
                data = overrides.get(relative, path.read_bytes())
                info = tarfile.TarInfo(relative)
                info.size, info.mode = len(data), 0o644
                tar.addfile(info, io.BytesIO(data))
        return buffer.getvalue()


class FakePopen:
    """Stands in for subprocess.Popen of `git archive`."""

    def __init__(self, data, returncode=0):
        self.data, self._returncode = data, returncode
        self.command, self.kwargs, self.returncode = None, None, None

    def __call__(self, command, **kwargs):
        self.command, self.kwargs = [str(part) for part in command], kwargs
        self.stdout = io.BytesIO(self.data)
        return self

    def wait(self, timeout=None):
        self.returncode = self._returncode
        return self.returncode

    def kill(self):
        pass


class FakeTools:
    """Stands in for git status/rev-parse, the worker and main cargo builds, cargo metadata/tree
    and the packaged EXE's --self-test."""

    def __init__(self, case, dirty='', worker_rc=0, main_rc=0, selftest='good', on_main=None,
                 autocrlf=None):
        self.case, self.dirty, self.worker_rc, self.main_rc = case, dirty, worker_rc, main_rc
        self.selftest, self.on_main = selftest, on_main
        # `git config --get core.autocrlf`: None = not set (git exits 1), a string = the value git
        # prints, a (returncode, stderr) tuple = git failing
        self.autocrlf = autocrlf
        self.calls, self.seen_pins, self.repo_at_main = [], None, None
        self.seen_pins_bytes = None

    def cargo_calls(self):
        return [(command, kwargs) for command, kwargs in self.calls if command[0] == 'cargo']

    def git_subcommands(self):
        return [command[3] for command, _ in self.calls if command[0] == str(self.case.git)]

    @staticmethod
    def fail(returncode, command, kwargs, stderr=''):
        if kwargs.get('check', True):
            raise subprocess.CalledProcessError(returncode, command)
        return ns(returncode, '', stderr)

    def __call__(self, command, **kwargs):
        command = [str(part) for part in command]
        self.calls.append((command, kwargs))
        if command[0] == str(self.case.git):
            if 'status' in command:
                return ns(0, self.dirty)
            if 'rev-parse' in command:
                return ns(0, COMMIT + '\n')
            if command[3:] == ['config', '--get', 'core.autocrlf']:
                if kwargs.get('check', True):
                    raise AssertionError('git config --get exits 1 when unset; check must be off')
                if self.autocrlf is None:
                    return ns(1, '')
                if isinstance(self.autocrlf, tuple):
                    return ns(self.autocrlf[0], '', self.autocrlf[1])
                return ns(0, self.autocrlf + '\n')
            raise AssertionError(f'unexpected git call {command}')
        if command[0] == 'cargo':
            release = Path(kwargs['env']['CARGO_TARGET_DIR']) / 'x86_64-pc-windows-msvc/release'
            if command[1] == 'build' and WORKER_PACKAGE in command:
                if self.worker_rc:
                    return self.fail(self.worker_rc, command, kwargs, 'error: worker link failed')
                exe = write(release / 'liveclip-asr-worker.exe', b'MZ worker ' + COMMIT.encode())
                line = {'reason': 'compiler-artifact', 'package_id': NEW_ID,
                        'executable': str(exe), 'target': {'kind': ['bin']}}
                return ns(0, json.dumps(line) + '\n')
            if command[1] == 'build':
                self.seen_pins_bytes = (Path(kwargs['cwd']) / PINS_RELATIVE).read_bytes()
                self.seen_pins = json.loads(self.seen_pins_bytes.decode('utf-8'))
                self.repo_at_main = file_state(self.case.pins_file)
                if self.on_main:
                    self.on_main()
                if self.main_rc:
                    return self.fail(self.main_rc, command, kwargs)
                write(release / EXE, b'MZ main exe')
                return ns(0, '')
            if command[1] == 'metadata':
                return ns(0, json.dumps({'resolve': {'nodes': [{'features': ['default']}]}}))
            if command[1] == 'tree':
                return ns(0, 'aixkom-toolbox-rustdev\n'
                             '└── aixkom-self-test feature "release-pins"\n')
        if command[1:] == ['--self-test']:
            checked = check_release_pins(self.seen_pins)
            pins = checked['pins']
            good = self.selftest == 'good'
            checks = {key: True for key in archive.RELEASE_CHECKS}
            if not good:
                checks['liveclip_resources_ok'] = False
            report = {'ok': good, 'temporary_root_removed': True,
                      'release_tier': 'release-liveclip', 'checks': checks,
                      'liveclip_resources': {'reason': None if good else PENDING},
                      'resource_pins': [{'kind': p['kind'], 'bytes': p['bytes'],
                                         'sha256': p['sha256']} for p in pins],
                      # what crates/self-test lib.rs `omitted()` prints: kind and reason
                      'omitted': [{'kind': o['kind'], 'reason': o['reason']}
                                  for o in checked['omitted']]}
            return ns(0 if good else 1, json.dumps(report, ensure_ascii=False) + '\n', '')
        raise AssertionError(f'unexpected call {command}')


class EnvironmentLookupTests(unittest.TestCase):
    """On Windows dict(os.environ) has upper-case keys only (SYSTEMROOT), so lookups of the
    variables package() reads must not depend on the spelling."""

    def test_upper_case_system_root_from_os_environ_is_found(self):
        with tempfile.TemporaryDirectory(prefix='e-') as scratch:
            missing_git = Path(scratch) / 'no-git.exe'
            env = {'SYSTEMROOT': r'C:\Windows', 'USERPROFILE': scratch}
            with self.assertRaisesRegex(ValueError, 'is not a file'):
                package(Path(scratch), missing_git, scratch, scratch, base_env=env)

    def test_missing_system_root_is_rejected(self):
        with tempfile.TemporaryDirectory(prefix='e-') as scratch:
            with self.assertRaisesRegex(RuntimeError, 'SystemRoot is not set'):
                package(Path(scratch), Path(scratch) / 'git.exe', scratch, scratch,
                        base_env={'USERPROFILE': scratch})

    def test_lowercase_user_profile_is_found(self):
        with tempfile.TemporaryDirectory(prefix='e-') as scratch:
            env = {'SystemRoot': r'C:\Windows', 'userprofile': scratch}
            with self.assertRaisesRegex(ValueError, 'is not a file'):
                package(Path(scratch), Path(scratch) / 'no-git.exe', scratch, scratch,
                        base_env=env)


class FlowBase(unittest.TestCase):
    def setUp(self):
        self.scratch = tempfile.TemporaryDirectory(prefix='a-')
        self.base = Path(self.scratch.name)

    def tearDown(self):
        self.scratch.cleanup()

    def case(self, base=None, **kwargs):
        case = Case(base or self.base, **kwargs)
        self.before = file_state(case.pins_file)
        self.before_bytes = case.pins_file.read_bytes() if case.pins_file.exists() else None
        return case

    def run_package(self, case, tools, popen=None, free=8 * GIB):
        self.popen = popen or FakePopen(case.tar())
        return package(case.root, case.git, case.lightcraft, case.runtime,
                       profile_root=case.profile, base_env=case.env, system_root=r'C:\Windows',
                       runner=tools, popen=self.popen,
                       disk_usage=lambda path: SimpleNamespace(total=100 * GIB, used=0, free=free),
                       lightcraft_pin=digest(case.lightcraft / 'lightcraft-cli.exe'))

    def assert_repository_untouched(self, case):
        self.assertEqual(file_state(case.pins_file), self.before)
        if self.before_bytes is None:
            self.assertFalse(case.pins_file.exists())
        else:
            self.assertEqual(case.pins_file.read_bytes(), self.before_bytes)

    def assert_cleaned(self, case):
        self.assertFalse(case.copy.exists(), 'copy root removed')
        self.assertFalse((case.profile / '.aixc').exists(), '.aixc created by the run removed')
        self.assertFalse((case.profile / '.aixb').exists(), 'worker TEMP removed')
        self.assert_repository_untouched(case)

    def assert_no_package(self, case):
        self.assertFalse((case.out / 'AIXKOMToolboxRust-Windows-x64.zip').exists())
        self.assertFalse((case.out / 'AIXKOMToolboxRust-Windows-x64.partial').exists())
        self.assertFalse((case.out / 'release-report.json').exists())


class PreconditionTests(FlowBase):
    def test_dirty_tree_is_rejected_before_anything_is_copied(self):
        case = self.case()
        tools = FakeTools(case, dirty=' M src-tauri/src/main.rs\n')
        with self.assertRaisesRegex(ValueError, 'not clean'):
            self.run_package(case, tools)
        (status, _), = tools.calls
        self.assertEqual(status[:5], [str(case.git), '-C', str(case.root), 'status', '--porcelain'])
        self.assertIn(f':(exclude){OUT_RELATIVE}', status, 'only the packaging output is excluded')
        self.assertIsNone(self.popen.command)
        self.assert_cleaned(case)

    def test_repository_pins_with_speech_worker_are_rejected(self):
        case = self.case(pins='with-worker')
        tools = FakeTools(case)
        with self.assertRaisesRegex(ValueError, 'speech_worker'):
            self.run_package(case, tools)
        self.assertIsNone(self.popen.command)
        self.assertEqual(tools.cargo_calls(), [])
        self.assert_cleaned(case)

    def test_missing_repository_pins_are_rejected_and_stay_missing(self):
        case = self.case(pins=None)
        self.assertFalse(self.before['exists'])
        with self.assertRaisesRegex(ValueError, 'missing or unreadable'):
            self.run_package(case, FakeTools(case))
        self.assertIsNone(self.popen.command)
        self.assert_cleaned(case)

    def test_low_space_is_rejected_before_export(self):
        case = self.case()
        tools = FakeTools(case)
        with self.assertRaisesRegex(ValueError, r'4 GiB'):
            self.run_package(case, tools, free=MIN_FREE_BYTES - 1)
        self.assertIsNone(self.popen.command)
        self.assertEqual(tools.cargo_calls(), [])
        self.assert_cleaned(case)

    def test_space_threshold_and_probe(self):
        self.assertEqual(MIN_FREE_BYTES, 4 * GIB)
        target = self.base / 'p' / '.aixc' / '01234567'
        usage = lambda free: (lambda path: SimpleNamespace(total=9 * GIB, used=0, free=free))
        result = space_preflight(target, usage=usage(MIN_FREE_BYTES))
        self.assertEqual((result['free_bytes'], result['required_bytes']),
                         (MIN_FREE_BYTES, MIN_FREE_BYTES))
        self.assertEqual(result['probed'], str(self.base), 'nearest existing ancestor')
        with self.assertRaises(ValueError):
            space_preflight(target, usage=usage(MIN_FREE_BYTES - 1))

    def test_existing_copy_root_is_refused_and_left_alone(self):
        case = self.case()
        marker = write(case.copy / 'someone.txt', b'keep')
        with self.assertRaisesRegex(ValueError, 'already exists'):
            self.run_package(case, FakeTools(case))
        self.assertEqual(marker.read_bytes(), b'keep')
        self.assertIsNone(self.popen.command)
        self.assert_repository_untouched(case)

    def test_runtime_directory_with_a_worker_is_rejected(self):
        case = self.case()
        write(case.runtime / 'bin' / 'liveclip-asr-worker.exe', b'MZ old worker')
        with self.assertRaisesRegex(ValueError, 'liveclip-asr-worker'):
            self.run_package(case, FakeTools(case))
        self.assertIsNone(self.popen.command)
        self.assert_cleaned(case)
        self.assert_no_package(case)

    def test_copy_root_is_short_and_derived_from_repository_and_head(self):
        copy = copy_root_for(r'C:\Users\u', r'E:\repo', COMMIT)
        self.assertEqual(copy.parent, Path(r'C:\Users\u\.aixc'))
        self.assertRegex(copy.name, r'^[0-9a-f]{8}$')
        self.assertNotEqual(copy, copy_root_for(r'C:\Users\u', r'E:\repo2', COMMIT))
        self.assertNotEqual(copy, copy_root_for(r'C:\Users\u', r'E:\repo', 'f' * 40))


class AutocrlfTests(FlowBase):
    """12-16 ruling (b): after the dirty-tree check and before the space preflight and git archive,
    `git config --get core.autocrlf` (the caller's git) must not say true. The working Cargo.lock
    of such a checkout is CRLF, so the lock check after the export would fail anyway."""

    CONFIG = ['config', '--get', 'core.autocrlf']

    def assert_refused_before_export(self, case, tools):
        config = [c for c, _ in tools.calls if c[3:] == self.CONFIG]
        self.assertEqual(config, [[str(case.git), '-C', str(case.root), *self.CONFIG]],
                         "the caller's git, run against the repository")
        self.assertEqual(tools.git_subcommands(), ['status', 'config'],
                         'right after the dirty-tree check, nothing after it')
        self.assertIsNone(self.popen.command, 'git archive never started')
        self.assertEqual(tools.cargo_calls(), [])
        self.assertFalse(case.out.exists(), 'nothing written in the repository')
        self.assert_cleaned(case)
        self.assert_no_package(case)

    def test_true_is_rejected_before_export(self):
        # git reads booleans case-insensitively; yes/on/1 and a bare key also mean true
        for index, value in enumerate(('true', 'TRUE', 'True', ' true ', 'yes', 'On', '1', '')):
            with self.subTest(value=value):
                case = self.case(base=self.base / f'v{index}')
                tools = FakeTools(case, autocrlf=value)
                with self.assertRaisesRegex(ValueError, 'core.autocrlf') as raised:
                    self.run_package(case, tools)
                message = str(raised.exception)
                self.assertIn('core.autocrlf=false', message, 'tells the user what to do')
                self.assertIn('Cargo.lock', message, 'and why: the CRLF lock fails the lock check')
                self.assert_refused_before_export(case, tools)

    def test_input_false_and_unset_are_allowed(self):
        for index, value in enumerate(('input', 'false', 'FALSE', 'Input', 'no', 'off', '0', None)):
            with self.subTest(value=value):
                case = self.case(base=self.base / f'ok{index}')
                tools = FakeTools(case, autocrlf=value)
                report = self.run_package(case, tools)
                self.assertEqual(tools.git_subcommands()[:3], ['status', 'config', 'rev-parse'])
                self.assertIsNotNone(self.popen.command, 'the export ran')
                self.assertEqual(report['core_autocrlf'], value)
                self.assertTrue((case.out / 'AIXKOMToolboxRust-Windows-x64.zip').exists())
                self.assert_cleaned(case)

    def test_git_config_error_is_rejected(self):
        case = self.case()
        tools = FakeTools(case, autocrlf=(128, 'fatal: bad config line 3 in file .git/config'))
        with self.assertRaisesRegex(ValueError, r'exit code 128.*bad config line 3'):
            self.run_package(case, tools)
        self.assert_refused_before_export(case, tools)

    def test_unrecognised_value_is_rejected(self):
        case = self.case()
        tools = FakeTools(case, autocrlf='sometimes')
        with self.assertRaisesRegex(ValueError, "'sometimes'"):
            self.run_package(case, tools)
        self.assert_refused_before_export(case, tools)


class ExternalPinRuleTests(unittest.TestCase):
    """The repository file holds exactly the three externals, under build.rs's rules."""

    def doc(self):
        return {'schema': 1, 'artifacts': [
            {'kind': kind, 'path': path, 'bytes': 10 + index, 'sha256': f'{index + 10:X}' * 64,
             'origin': origin, 'source': f'{kind} source', 'approval': f'example.md:{index}'}
            for index, (kind, path, origin) in enumerate(EXTERNALS)]}

    def bad(self, mutate, pattern=None):
        doc = self.doc()
        mutate(doc)
        with self.assertRaisesRegex(ValueError, pattern or '.'):
            validate_external_pins(doc)

    def test_valid_in_any_order_yields_kind_order(self):
        doc = self.doc()
        doc['artifacts'].reverse()
        self.assertEqual([pin['kind'] for pin in validate_external_pins(doc)],
                         [kind for kind, _, _ in EXTERNALS])

    def test_speech_worker_is_rejected_even_when_well_formed(self):
        self.bad(lambda doc: doc['artifacts'].append(worker_entry()), 'speech_worker')

    def test_missing_each_external(self):
        for index in range(3):
            with self.subTest(index=index):
                self.bad(lambda doc: doc['artifacts'].pop(index), 'missing pins')

    def test_duplicate_kind(self):
        self.bad(lambda doc: doc['artifacts'].append(dict(doc['artifacts'][0])), 'duplicated')

    def test_lowercase_or_malformed_hex(self):
        for value in ('ab' * 32, 'AB' * 31, 'G' * 64):
            with self.subTest(value=value):
                self.bad(lambda doc: doc['artifacts'][1].__setitem__('sha256', value), 'uppercase')

    def test_blank_approval_and_source(self):
        for key in ('approval', 'source'):
            for value in ('', '   ', None):
                with self.subTest(key=key, value=value):
                    self.bad(lambda doc: doc['artifacts'][2].__setitem__(key, value))

    def test_other_rules_are_not_relaxed(self):
        self.bad(lambda doc: doc['artifacts'][0].__setitem__('kind', 'vc_runtime'), 'unknown')
        self.bad(lambda doc: doc['artifacts'][0].__setitem__('origin', 'build'), 'origin')
        self.bad(lambda doc: doc['artifacts'][0].__setitem__('path', WORKER_PATH), 'path')
        self.bad(lambda doc: doc['artifacts'][0].__setitem__('bytes', 0), 'bytes')
        self.bad(lambda doc: doc['artifacts'][0].__setitem__('note', 'x'), 'undefined')
        self.bad(lambda doc: doc.__setitem__('schema', 3), 'schema')
        self.bad(lambda doc: doc.__setitem__('omitted', []), 'schema 1')

    def test_complete_rules_still_require_the_worker(self):
        with self.assertRaisesRegex(ValueError, 'speech_worker'):
            validate_pins(self.doc())

    # --- L11b-2: schema 2 with the speech pair omitted ------------------------------------
    def omitted_doc(self):
        doc = self.doc()
        return {'schema': 2, 'artifacts': doc['artifacts'][:2],
                'omitted': [omission(kind) for kind in SPEECH]}

    def bad_omitted(self, mutate, pattern):
        doc = self.omitted_doc()
        mutate(doc)
        with self.assertRaisesRegex(ValueError, pattern):
            check_repository_pins(doc)

    def test_two_tools_plus_the_speech_omission_is_accepted(self):
        doc = self.omitted_doc()
        checked = check_repository_pins(doc)
        self.assertEqual([p['kind'] for p in checked['pins']], ['ffmpeg', 'ffprobe'])
        self.assertEqual(checked['omitted'], [omission(kind) for kind in SPEECH])
        # it is also complete under build.rs's rules: no worker pin will be appended
        self.assertEqual(check_release_pins(doc), checked)

    def test_three_externals_stay_accepted_in_schema_2(self):
        doc = self.doc()
        doc['schema'] = 2
        self.assertEqual(check_repository_pins(doc)['omitted'], [])
        self.assertEqual(len(validate_external_pins(doc)), 3)

    def test_speech_worker_pin_is_rejected_with_an_omission_too(self):
        def mutate(doc):
            doc['artifacts'].append(worker_entry())
            doc['omitted'].pop(0)
        self.bad_omitted(mutate, 'speech_worker')

    def test_omitted_form_rejections(self):
        model = self.doc()['artifacts'][2]
        for mutate, pattern in (
                (lambda doc: doc['omitted'].pop(0), 'together'),
                (lambda doc: doc['omitted'].pop(1), 'together|missing pins'),
                (lambda doc: doc['artifacts'].append(model), 'also in artifacts'),
                (lambda doc: doc['omitted'].append(omission('ffmpeg')), 'must not be omitted'),
                (lambda doc: doc.pop('omitted'), 'missing pins'),
                (lambda doc: doc['artifacts'].pop(1), 'missing pins'),
                (lambda doc: doc['omitted'][0].__setitem__('extra', 'x'), 'undefined'),
                (lambda doc: doc['omitted'][1].__setitem__('reason', ' '), 'non-empty'),
                (lambda doc: doc['omitted'][1].__setitem__('approval', ''), 'non-empty'),
                (lambda doc: doc.__setitem__('schema', 1), 'schema 1')):
            with self.subTest(pattern=pattern):
                self.bad_omitted(mutate, pattern)

    def test_load_external_rejects_duplicate_keys_and_accepts_bom(self):
        with tempfile.TemporaryDirectory(prefix='a-') as folder:
            path = Path(folder) / 'release-pins.json'
            text = json.dumps(self.doc())
            path.write_text(text.replace('"schema": 1', '"schema": 1, "schema": 1'),
                            encoding='utf-8')
            with self.assertRaisesRegex(ValueError, 'duplicate'):
                load_external_pins(path)
            path.write_text(text, encoding='utf-8-sig')
            self.assertEqual(len(load_external_pins(path)), 3)


class ExportTests(FlowBase):
    @staticmethod
    def tar_with(member, data=b'x'):
        buffer = io.BytesIO()
        with tarfile.open(fileobj=buffer, mode='w', format=tarfile.PAX_FORMAT) as tar:
            ok = tarfile.TarInfo('ok/file.txt')
            ok.size = 2
            tar.addfile(ok, io.BytesIO(b'ok'))
            if member.isreg():
                member.size = len(data)
                tar.addfile(member, io.BytesIO(data))
            else:
                tar.addfile(member)
        buffer.seek(0)
        return buffer

    def test_good_members_are_extracted(self):
        dest = self.base / 'd'
        dest.mkdir()
        case = Case(self.base / 'c')
        stats = extract_tar(io.BytesIO(case.tar()), dest)
        self.assertEqual((dest / 'Cargo.lock').read_bytes(), b'lock v1\n')
        self.assertEqual((dest / PINS_RELATIVE).read_bytes(), case.pins_file.read_bytes())
        self.assertGreater(stats['files'], 5)

    def test_escaping_and_special_members_are_rejected(self):
        cases = []
        for name in ('../x', 'a/../../x', '/abs/x', 'C:/x', 'C:x', 'a\\..\\x', './a', 'a//b',
                     # Windows: device names, a trailing dot or space, and a name that collides
                     # with the already extracted ok/file.txt when case is ignored
                     'a/CON', 'a/nul.txt', 'a/com1', 'a/trail.', 'a/trail ', 'a/q?.txt',
                     'OK/File.txt'):
            cases.append(tarfile.TarInfo(name))
        link = tarfile.TarInfo('a/link')
        link.type, link.linkname = tarfile.SYMTYPE, '../../x'
        hard = tarfile.TarInfo('a/hard')
        hard.type, hard.linkname = tarfile.LNKTYPE, 'ok/file.txt'
        device = tarfile.TarInfo('a/dev')
        device.type = tarfile.CHRTYPE
        cases += [link, hard, device]
        for index, member in enumerate(cases):
            dest = self.base / f'd{index}' / 'copy'
            dest.mkdir(parents=True)
            with self.subTest(name=member.name, type=member.type):
                with self.assertRaises(ValueError):
                    extract_tar(self.tar_with(member), dest)
                self.assertFalse((self.base / 'x').exists())
                self.assertFalse((dest.parent / 'x').exists())

    def test_copy_lock_hash_mismatch_is_rejected_and_copy_removed(self):
        case = self.case()
        tools = FakeTools(case)
        with self.assertRaisesRegex(ValueError, 'Cargo.lock'):
            self.run_package(case, tools, popen=FakePopen(case.tar({'Cargo.lock': b'other\n'})))
        self.assertEqual(tools.cargo_calls(), [])
        self.assert_cleaned(case)

    def test_copy_pins_differing_from_repository_is_rejected(self):
        case = self.case()
        altered = case.pins_file.read_bytes().replace(b'synthetic', b'Synthetic')
        with self.assertRaisesRegex(ValueError, 'release-pins.json'):
            self.run_package(case, FakeTools(case),
                             popen=FakePopen(case.tar({PINS_RELATIVE: altered})))
        self.assert_cleaned(case)

    def test_git_archive_failure_removes_the_copy(self):
        case = self.case()
        with self.assertRaisesRegex(ValueError, 'git archive'):
            self.run_package(case, FakeTools(case), popen=FakePopen(case.tar(), returncode=128))
        self.assert_cleaned(case)


class FlowTests(FlowBase):
    def test_success_appends_the_worker_pin_only_in_the_copy(self):
        case = self.case()
        tools = FakeTools(case)
        given_env = dict(case.env)
        summary = self.run_package(case, tools)
        # export: git archive of HEAD into the copy root, nothing registered in .git; autocrlf is
        # forced off for this one command so the copy holds the committed blob bytes whatever the
        # packager's git config says (a portable git's system gitconfig sets autocrlf=true)
        self.assertEqual(self.popen.command,
                         [str(case.git), '-C', str(case.root), '-c', 'core.autocrlf=false',
                          'archive', '--format=tar', 'HEAD'])
        # the copy's file had four pins when the main EXE was built; the repository had three
        self.assertEqual([item['kind'] for item in tools.seen_pins['artifacts']],
                         ['ffmpeg', 'ffprobe', 'speech_model', WORKER_KIND])
        self.assertEqual(len(validate_pins(tools.seen_pins)), 4)
        self.assertEqual(tools.repo_at_main, self.before)
        self.assert_cleaned(case)
        # every cargo call ran in the copy with its own target; the caller's env is unchanged
        self.assertEqual(case.env, given_env)
        for command, kwargs in tools.cargo_calls():
            with self.subTest(command=command[:3]):
                self.assertEqual(Path(kwargs['cwd']), case.copy)
                self.assertEqual(kwargs['env']['CARGO_TARGET_DIR'], str(case.copy / 'target'))
                self.assertEqual(kwargs['env']['CMAKE_TOOLCHAIN_FILE'],
                                 str(case.copy / 'migration/r04/msvc-native.cmake'))
        main_build = [c for c, _ in tools.cargo_calls() if c[1] == 'build' and WORKER_PACKAGE not in c]
        self.assertEqual(main_build[0][-2:], ['--features', 'release-bundle'])
        # reports: four pins, the worker one from this build, commit, copy root, space numbers
        worker_exe = case.copy / 'target/x86_64-pc-windows-msvc/release/liveclip-asr-worker.exe'
        worker_bytes = b'MZ worker ' + COMMIT.encode()
        report = json.loads((case.out / 'release-report.json').read_text(encoding='utf-8'))
        self.assertEqual(report, summary)
        records = report['resource_pins']
        self.assertEqual([item['kind'] for item in records], [kind for kind, _, _ in KINDS])
        worker = records[2]
        self.assertEqual((worker['origin'], worker['bytes'], worker['sha256']),
                         ('build', len(worker_bytes), hashlib.sha256(worker_bytes).hexdigest().upper()))
        self.assertIn(f'@ {COMMIT}', worker['source'])
        manifest = hashlib.sha256(b'manifest\n').hexdigest().upper()
        self.assertEqual(worker['approval'], f'{COMMIT} + native/MANIFEST.sha256 {manifest}')
        self.assertEqual([r for r in records if r['kind'] != WORKER_KIND], case.doc['artifacts'])
        self.assertEqual(report['self_test']['resource_pins'],
                         [{k: r[k] for k in ('kind', 'bytes', 'sha256')} for r in records])
        self.assertEqual(report['commit'], COMMIT)
        self.assertEqual(report['copy_root'], str(case.copy))
        self.assertTrue(report['copy_removed'])
        self.assertEqual((report['space_preflight']['free_bytes'],
                          report['space_preflight']['required_bytes']), (8 * GIB, MIN_FREE_BYTES))
        self.assertFalse(worker_exe.exists(), 'built in the copy, which is gone')
        # the package: worker copied from this build, externals from the runtime dir, inputs from HEAD
        archive_path = case.out / 'AIXKOMToolboxRust-Windows-x64.zip'
        self.assertFalse((case.out / 'AIXKOMToolboxRust-Windows-x64.partial').exists())
        with ZipFile(archive_path) as zipped:
            names = set(zipped.namelist())
            top = 'AIXKOMToolboxRust/'
            self.assertEqual(zipped.read(top + WORKER_PATH), worker_bytes)
            for kind, path, _ in EXTERNALS:
                self.assertIn(top + path, names)
            self.assertEqual(zipped.read(top + 'Cargo.lock'), b'lock v1\n')
            self.assertNotIn(top + 'runtime/lightcraft/cli.pdb', names)
            info = json.loads(zipped.read(top + 'build-info.json'))
        self.assertEqual(info['resource_pins'], records)
        self.assertEqual(info['commit'], COMMIT)

    def test_pending_self_test_refuses_the_package_and_cleans_up(self):
        case = self.case()
        write(case.out / 'AIXKOMToolboxRust-Windows-x64.zip', b'stale zip')
        write(case.out / 'release-report.json', b'{}')
        with self.assertRaisesRegex(ValueError, 'not true'):
            self.run_package(case, FakeTools(case, selftest='pending'))
        self.assert_no_package(case)
        self.assert_cleaned(case)
        stdout = (case.out / 'self-test-stdout.txt').read_text(encoding='utf-8')
        self.assertIn(PENDING, stdout)
        attempt = json.loads((case.out / 'release-attempt.json').read_text(encoding='utf-8'))
        self.assertEqual(attempt['status'], 'failed')
        self.assertEqual(len(attempt['resource_pins']), 4)
        self.assertTrue(attempt['copy_removed'])
        self.assertTrue(attempt['repository_pins_unchanged'])

    def test_main_build_failure_still_removes_the_copy(self):
        case = self.case()
        with self.assertRaises(subprocess.CalledProcessError):
            self.run_package(case, FakeTools(case, main_rc=101))
        self.assert_cleaned(case)
        self.assert_no_package(case)

    def test_worker_build_failure_still_removes_the_copy(self):
        case = self.case()
        tools = FakeTools(case, worker_rc=1)
        with self.assertRaisesRegex(ValueError, 'worker build failed'):
            self.run_package(case, tools)
        self.assertEqual([c[1] for c, _ in tools.cargo_calls()], ['build'])
        self.assert_cleaned(case)

    def test_repository_pins_changed_during_packaging_is_an_error(self):
        case = self.case()
        original = case.pins_file.read_bytes()
        tools = FakeTools(case, on_main=lambda: case.pins_file.write_bytes(original + b' '))
        with self.assertRaisesRegex(RuntimeError, 'release-pins.json changed'):
            self.run_package(case, tools)
        self.assertFalse(case.copy.exists())
        self.assert_no_package(case)

    def test_a_copy_that_cannot_be_removed_fails_loudly(self):
        case = self.case()
        real = archive.remove_tree

        def keep_copy(path, *args, **kwargs):
            if Path(path) != case.copy:
                real(path, *args, **kwargs)

        with mock.patch.object(archive, 'remove_tree', keep_copy):
            with self.assertRaisesRegex(RuntimeError, 'copy root was not removed'):
                self.run_package(case, FakeTools(case))
        self.assertTrue(case.copy.exists())
        self.assertTrue(case.copy.parent.is_dir(), '.aixc is kept while the copy is still in it')
        self.assert_no_package(case)
        attempt = json.loads((case.out / 'release-attempt.json').read_text(encoding='utf-8'))
        self.assertFalse(attempt['copy_removed'])
        real(case.copy)
        case.copy.parent.rmdir()
        self.assert_cleaned(case)


class RepositoryFormFlowTests(FlowBase):
    """L11b-2r: the repository file is schema 2 with the three externals and no omitted (as
    pins.py writes it). Packaging takes the L11c-2a path: the worker is built in the copy, its pin
    is appended to the copy's file only, the complete rules apply, and nothing is omitted."""

    def test_worker_is_built_and_its_pin_appended_in_the_copy(self):
        case = self.case(pins='external-2')
        tools = FakeTools(case)
        summary = self.run_package(case, tools)
        builds = [c for c, _ in tools.cargo_calls() if c[1] == 'build']
        self.assertEqual(len(builds), 2, 'the worker, then the main EXE')
        self.assertIn(WORKER_PACKAGE, builds[0])
        self.assertNotIn(WORKER_PACKAGE, builds[1])
        self.assertEqual(builds[1][-2:], ['--features', 'release-bundle'])
        # the copy's file when the main EXE was built: same schema, the three externals unchanged,
        # the worker pin appended, still no omitted
        self.assertEqual(tools.seen_pins['schema'], 2)
        self.assertNotIn('omitted', tools.seen_pins)
        self.assertEqual([item['kind'] for item in tools.seen_pins['artifacts']],
                         ['ffmpeg', 'ffprobe', 'speech_model', WORKER_KIND])
        self.assertEqual(tools.seen_pins['artifacts'][:3], case.doc['artifacts'])
        self.assertEqual(check_release_pins(tools.seen_pins)['omitted'], [])
        self.assertEqual(tools.repo_at_main, self.before)
        self.assert_cleaned(case)
        self.assertEqual(summary['omitted'], [])
        self.assertEqual(summary['self_test']['omitted'], [])
        self.assertIn('worker_build', summary['timings_s'])
        self.assertNotIn('skipped', summary['worker_build'])
        self.assertNotIn('copy_pins_identical', summary, 'only the omitted form compares bytes')
        self.assertEqual([r['kind'] for r in summary['resource_pins']], [k for k, _, _ in KINDS])
        self.assertEqual(summary['resource_pins'][2]['origin'], 'build')
        with ZipFile(case.out / 'AIXKOMToolboxRust-Windows-x64.zip') as zipped:
            top = 'AIXKOMToolboxRust/'
            runtime = sorted(n for n in zipped.namelist() if n.startswith(top + 'runtime/liveclip/'))
        self.assertEqual(runtime, sorted(top + path for _, path, _ in KINDS))

    def test_pending_self_test_refuses_the_package_after_the_worker_build(self):
        case = self.case(pins='external-2')
        tools = FakeTools(case, selftest='pending')
        with self.assertRaisesRegex(ValueError, 'not true'):
            self.run_package(case, tools)
        self.assertEqual(len([c for c, _ in tools.cargo_calls() if c[1] == 'build']), 2)
        self.assert_no_package(case)
        self.assert_cleaned(case)
        attempt = json.loads((case.out / 'release-attempt.json').read_text(encoding='utf-8'))
        self.assertEqual(attempt['status'], 'failed')
        self.assertEqual([r['kind'] for r in attempt['resource_pins']], [k for k, _, _ in KINDS])
        self.assertEqual(attempt['omitted'], [])
        self.assertIn('executable', attempt['worker_build'])
        self.assertTrue(attempt['repository_pins_unchanged'])

    def test_runtime_without_the_model_or_with_a_changed_one_is_rejected_before_export(self):
        model = 'models/whisper/ggml-model.bin'
        for index, mutate in enumerate((
                lambda case: (case.runtime / model).unlink(),
                lambda case: write(case.runtime / model, b'speech_model synthetic artifact 3'))):
            with self.subTest(index=index):
                case = self.case(base=self.base / f'r{index}', pins='external-2')
                mutate(case)
                tools = FakeTools(case)
                with self.assertRaisesRegex(ValueError, 'speech_model at .* does not match its pin'):
                    self.run_package(case, tools)
                self.assertIsNone(self.popen.command, 'refused before git archive')
                self.assertEqual(tools.cargo_calls(), [], 'no worker or main build')
                self.assert_cleaned(case)
                self.assert_no_package(case)


class OmittedFlowTests(FlowBase):
    """L11b-2 fallback mechanism (not the repository file since L11b-2r): a synthetic schema 2
    file that omits the speech pair, so packaging builds no worker, leaves the copy's pin file
    byte-identical and packages only the two media tools."""

    def test_success_builds_no_worker_and_packages_only_the_two_tools(self):
        case = self.case(pins='omitted')
        tools = FakeTools(case)
        summary = self.run_package(case, tools)
        builds = [c for c, _ in tools.cargo_calls() if c[1] == 'build']
        self.assertEqual(len(builds), 1, 'only the main EXE is built')
        self.assertNotIn(WORKER_PACKAGE, builds[0])
        self.assertEqual(builds[0][-2:], ['--features', 'release-bundle'])
        self.assertEqual(tools.seen_pins_bytes, self.before_bytes,
                         "the copy's file is the repository file, byte for byte")
        self.assert_cleaned(case)
        report = json.loads((case.out / 'release-report.json').read_text(encoding='utf-8'))
        self.assertEqual(report, summary)
        self.assertEqual(report['resource_pins'], case.doc['artifacts'])
        self.assertEqual(report['omitted'], case.doc['omitted'])
        self.assertIn('skipped', report['worker_build'])
        self.assertNotIn('worker_build', report['timings_s'])
        self.assertTrue(report['copy_pins_identical'])
        self.assertEqual(report['self_test']['omitted'],
                         [{'kind': kind, 'reason': REASON} for kind in SPEECH])
        with ZipFile(case.out / 'AIXKOMToolboxRust-Windows-x64.zip') as zipped:
            top = 'AIXKOMToolboxRust/'
            runtime = sorted(n for n in zipped.namelist() if n.startswith(top + 'runtime/liveclip/'))
            self.assertEqual(runtime, [top + 'runtime/liveclip/bin/ffmpeg.exe',
                                       top + 'runtime/liveclip/bin/ffprobe.exe'])
            info = json.loads(zipped.read(top + 'build-info.json'))
        self.assertEqual(info['resource_pins'], case.doc['artifacts'])
        self.assertEqual(info['omitted'], case.doc['omitted'])

    def test_pending_self_test_refuses_the_package(self):
        case = self.case(pins='omitted')
        tools = FakeTools(case, selftest='pending')
        with self.assertRaisesRegex(ValueError, 'not true'):
            self.run_package(case, tools)
        self.assertEqual([c[1] for c, _ in tools.cargo_calls() if c[1] == 'build'], ['build'])
        self.assert_no_package(case)
        self.assert_cleaned(case)
        attempt = json.loads((case.out / 'release-attempt.json').read_text(encoding='utf-8'))
        self.assertEqual(attempt['status'], 'failed')
        self.assertEqual(attempt['omitted'], case.doc['omitted'])
        self.assertEqual(len(attempt['resource_pins']), 2)
        self.assertTrue(attempt['repository_pins_unchanged'])

    def test_runtime_with_speech_files_or_extras_is_rejected_before_export(self):
        for index, (name, pattern) in enumerate((
                ('bin/liveclip-asr-worker.exe', 'speech_worker is omitted'),
                ('BIN/LiveClip-ASR-Worker.exe', 'speech_worker is omitted'),
                ('models/whisper/ggml-model.bin', 'models/ must not exist'),
                ('models/readme.txt', 'models/ must not exist'),
                ('models/', 'models/ must not exist'),
                ('bin/avcodec-61.dll', 'not allowed'),
                ('notes.txt', 'not allowed'),
                ('extra/', 'not allowed'))):
            with self.subTest(name=name):
                case = self.case(base=self.base / f'x{index}', pins='omitted')
                target = case.runtime / name
                if name.endswith('/'):
                    target.mkdir(parents=True)
                else:
                    write(target, b'')  # an empty placeholder is enough to be refused
                tools = FakeTools(case)
                with self.assertRaisesRegex(ValueError, pattern):
                    self.run_package(case, tools)
                self.assertIsNone(self.popen.command, 'refused before git archive')
                self.assertEqual(tools.cargo_calls(), [])
                self.assert_cleaned(case)
                self.assert_no_package(case)

    def test_runtime_tool_mismatch_or_absence_is_rejected(self):
        case = self.case(base=self.base / 'm', pins='omitted')
        write(case.runtime / 'bin/ffprobe.exe', b'tampered')
        with self.assertRaisesRegex(ValueError, 'does not match its pin'):
            self.run_package(case, FakeTools(case))
        case = self.case(base=self.base / 'n', pins='omitted')
        (case.runtime / 'bin/ffmpeg.exe').unlink()
        with self.assertRaisesRegex(ValueError, 'does not match its pin'):
            self.run_package(case, FakeTools(case))
        self.assert_cleaned(case)

    def test_runtime_with_a_junction_is_rejected(self):
        try:
            import _winapi
        except ImportError:
            self.skipTest('Windows junctions only')
        case = self.case(pins='omitted')
        elsewhere = self.base / 'elsewhere'
        elsewhere.mkdir()
        _winapi.CreateJunction(str(elsewhere), str(case.runtime / 'models'))
        with self.assertRaisesRegex(ValueError, 'link or junction'):
            self.run_package(case, FakeTools(case))
        self.assertIsNone(self.popen.command)
        (case.runtime / 'models').rmdir()  # removes the junction, not its target
        self.assertTrue(elsewhere.is_dir())

    def test_package_tree_whitelist(self):
        """The ZIP whitelist: runtime/liveclip holds exactly the pinned files and their folders."""
        pins = validate_pins(Case(self.base / 'w', pins='omitted').doc)
        self.assertEqual([pin['kind'] for pin in pins], ['ffmpeg', 'ffprobe'])

        def package_tree(name):
            folder = self.base / name
            for pin in pins:
                write(folder / pin['path'], b'x')
            return folder

        check_liveclip_tree(package_tree('ok'), pins)
        for index, extra in enumerate(('runtime/liveclip/bin/liveclip-asr-worker.exe',
                                       'runtime/liveclip/models/whisper/ggml-model.bin',
                                       'runtime/liveclip/models/', 'runtime/liveclip/bin/x.dll')):
            with self.subTest(extra=extra):
                folder = package_tree(f'extra{index}')
                if extra.endswith('/'):
                    (folder / extra).mkdir(parents=True)
                else:
                    write(folder / extra, b'')
                with self.assertRaisesRegex(ValueError, 'differs from the pins'):
                    check_liveclip_tree(folder, pins)
        folder = package_tree('missing')
        (folder / pins[1]['path']).unlink()
        with self.assertRaisesRegex(ValueError, 'missing'):
            check_liveclip_tree(folder, pins)
        # The four-pin form keeps its own whitelist: worker and model included.
        full = validate_pins({'schema': 1, 'artifacts': [
            {'kind': kind, 'path': path, 'bytes': 1, 'sha256': 'AB' * 32, 'origin': origin,
             'source': 's', 'approval': 'a'} for kind, path, origin in KINDS]})
        folder = self.base / 'full'
        for pin in full:
            write(folder / pin['path'], b'x')
        check_liveclip_tree(folder, full)

# --- L11c-2b2: licence manifest, allowlist.json, NOTICE ----------------------------------------

def repository_package_paths():
    """The install-relative paths of a package assembled from this repository: the real ui_dist and
    licence manifest, LightCraft's CLI, the four liveclip pins and the top-level files."""
    ui = [p.relative_to(archive.ROOT / 'source').as_posix()
          for p in (archive.ROOT / 'source/ui_dist').rglob('*') if p.is_file()]
    return [EXE, 'README.md', 'THIRD_PARTY_NOTICES.txt', 'Cargo.lock', 'build-info.json',
            'SHA256.json', 'runtime/lightcraft/lightcraft-cli.exe', *[path for _, path, _ in KINDS],
            *ui, *license_manifest(archive.ROOT)]


class RepositoryLicenceTests(unittest.TestCase):
    """The real repository files (licences, NOTICE, allowlist.json); nothing outside the tree."""

    @classmethod
    def setUpClass(cls):
        cls.manifest = license_manifest(archive.ROOT)
        cls.rules = load_allowlist(archive.ROOT / ALLOWLIST_RELATIVE)
        cls.notice = (archive.ROOT / archive.NOTICE_RELATIVE).read_text(encoding='utf-8')

    def test_rust_notice_is_in_packaging_and_differs_from_the_root_baseline(self):
        rust = (archive.ROOT / archive.NOTICE_RELATIVE).read_bytes()
        baseline = (archive.ROOT / 'THIRD_PARTY_NOTICES.txt').read_bytes()
        self.assertTrue(rust)
        self.assertNotEqual(rust, baseline, 'the root file is the 1.10 baseline, not the Rust NOTICE')
        self.assertNotIn('本次只发布源码'.encode('utf-8'), baseline)
        # the source path itself never reaches the package (allowlist.json has no packaging/ rule)
        with self.assertRaisesRegex(ValueError, 'not in the allowlist'):
            check_package_paths([archive.NOTICE_RELATIVE], self.rules)

    def test_manifest_is_the_static_list_plus_every_indexed_rust_file(self):
        index = json.loads((archive.ROOT / RUST_LICENSE_INDEX).read_text(encoding='utf-8'))
        rust = sum(len(package['files']) for package in index['packages'])
        self.assertEqual(len(self.manifest), len(LICENSE_FILES) + 1 + rust)
        self.assertIn('licenses/whisper.cpp/LICENSE', self.manifest)
        self.assertIn('licenses/ffmpeg/LICENSE', self.manifest)
        self.assertIn('licenses/rust/turbojpeg-sys-1.2.0/libjpeg-turbo/README.ijg', self.manifest)
        for prefix in ('licenses/python/', 'licenses/nuget/', 'licenses/comtypes/',
                       'licenses/upstream/opencv', 'licenses/upstream/proxy_tools/',
                       'licenses/npm/lucide-react-1.72.0/', 'licenses/npm/vite-'):
            with self.subTest(prefix=prefix):
                self.assertFalse([name for name in self.manifest if name.startswith(prefix)])
        self.assertNotIn('licenses/SOURCES.json', self.manifest)
        self.assertNotIn('licenses/README.txt', self.manifest)

    def test_repository_package_passes_and_every_allow_rule_is_used(self):
        paths = repository_package_paths()
        summary = check_package_paths(paths, self.rules)
        self.assertEqual((summary['paths'], summary['deny_hits']), (len(paths), 0))
        unused = [pattern for pattern, count in summary['allow_hits'].items() if count == 0]
        self.assertEqual(unused, [], 'no dead allow rule')

    def test_1_11_licence_folders_are_denied(self):
        for name in ('licenses/python/pillow-13.0.0/LICENSE', 'licenses/nuget/x/LICENSE.TXT',
                     'licenses/comtypes/LICENSE.txt', 'licenses/upstream/opencv/LICENSE',
                     'licenses/upstream/opencvsharp/LICENSE',
                     'licenses/upstream/proxy_tools/LICENSE.txt', 'licenses/SOURCES.json',
                     'licenses/README.txt'):
            with self.subTest(name=name):
                with self.assertRaisesRegex(ValueError, 'blacklisted.*1.11'):
                    check_package_paths([name], self.rules)

    def test_notice_mentions_only_packaged_licence_paths(self):
        mentioned = {match.rstrip('/.') for match in
                     re.findall(r'licenses/[A-Za-z0-9_./@+-]*', self.notice)}
        mentioned.discard('licenses')
        self.assertGreater(len(mentioned), 20)
        for path in sorted(mentioned):
            with self.subTest(path=path):
                self.assertTrue(path in self.manifest or
                                any(name.startswith(path + '/') for name in self.manifest),
                                f'{path} is named in the NOTICE but not packaged')

    def test_notice_has_no_placeholders_and_states_the_use_scope(self):
        self.assertNotIn('【待', self.notice)
        for text in ('本次只发布源码', '未分发 FFmpeg 和 FFprobe 二进制文件', '未分发模型文件',
                     '未证明', '9.0.2-essentials_build-www.gyan.dev', 'gcc 16.2.0',
                     '--enable-gpl --enable-version3 --enable-static', '无 --enable-nonfree',
                     'licenses/ffmpeg/ffmpeg-configure-record.txt', 'licenses/ffmpeg/LICENSE',
                     'large-v3-turbo', 'Q5_0', '574,041,195',
                     '394221709CD5AD1F40C46E6031CA61BCE88931E6E088C188294C6D5A55FFA7E2',
                     'whisper.cpp 1.8.3', 'MIT'):
            with self.subTest(text=text):
                self.assertIn(text, self.notice)
        pins = json.loads((archive.ROOT / PINS_RELATIVE).read_text(encoding='utf-8'))
        for item in pins['artifacts']:
            self.assertIn(item['sha256'], self.notice, item['kind'])

    def test_notice_lists_every_enabled_ffmpeg_component(self):
        record = (archive.ROOT / 'licenses/ffmpeg/ffmpeg-configure-record.txt').read_text(
            encoding='utf-8')
        enabled = set(re.findall(r'--enable-([a-z0-9-]+)', record))
        enabled -= {'gpl', 'version3', 'static'}
        self.assertEqual(len(enabled), 53)
        # only the two lists: from the external-library heading to the line after the interfaces
        section = self.notice.split('按 configure 记录启用的外部库', 1)[1].split('以上各项', 1)[0]
        section = section.split('\n', 1)[1]
        listed = set(re.findall(r'(?<![A-Za-z0-9-])([a-z][a-z0-9-]+)(?=[、\n])', section))
        self.assertEqual(enabled - listed, set(), 'enabled in configure but not in the NOTICE')
        self.assertEqual(listed - enabled, set(), 'in the NOTICE but not enabled in configure')


class AllowlistRuleTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.rules = load_allowlist(archive.ROOT / ALLOWLIST_RELATIVE)

    def rejected(self, paths, pattern):
        with self.assertRaisesRegex(ValueError, pattern) as raised:
            check_package_paths(paths, self.rules)
        return str(raised.exception)

    def test_blacklist_hits_are_rejected_whatever_the_case(self):
        for name, rule in (
                ('aixkom-toolbox-rustdev.pdb', r'\*\*/\*\.pdb'),
                ('Aixkom-Toolbox-Rustdev.PDB', r'\*\*/\*\.pdb'),
                ('runtime/lightcraft/lightcraft.log', r'\*\.log'),
                ('runtime/liveclip/bin/VCRUNTIME140.dll', r'\*\*/\*\.dll'),
                ('runtime/liveclip/bin/python312.dll', 'python'),
                ('runtime/liveclip/models/whisper/ggml-small.bin', r'\*\.bin'),
                ('runtime/liveclip/models/whisper/model.gguf', 'gguf'),
                ('runtime/liveclip/bin/ffmpeg-old.exe', 'ffmpeg'),
                ('runtime/lightcraft/ffprobe.exe', 'ffprobe'),
                ('resources/app.asar', 'asar'), ('_internal/base_library.zip', '_internal'),
                ('recording-tools/ffmpeg.exe', 'recording-tools|ffmpeg'),
                ('ui_dist/assets/index.js.map', r'\.map'), ('.gitignore', r'\.git'),
                ('migration/l11/out/release-report.json', 'migration'),
                ('release-pins.json', 'release-pins'), ('packaging/rust/allowlist.json', 'allowlist'),
                ('ui_dist/assets/loopback-fixture.js', 'loopback'),
                ('runtime/liveclip/bin/test-doubles.exe', 'test-double'),
                ('AIXKOMToolbox.exe', 'AIXKOMToolbox'), ('直播切片工作台.exe', '直播切片工作台'),
                ('target/release/x.exe', 'target'), ('archive.py', r'\.py')):
            with self.subTest(name=name):
                message = self.rejected([name], 'blacklisted by .*' + rule)
                self.assertIn(name, message)

    def test_excepted_pins_pass_and_only_at_their_exact_path(self):
        summary = check_package_paths(['runtime/liveclip/models/whisper/ggml-model.bin',
                                       'runtime/liveclip/bin/ffmpeg.exe',
                                       'RUNTIME/liveclip/bin/FFprobe.exe'], self.rules)
        self.assertEqual(summary['paths'], 3)
        self.rejected(['runtime/liveclip/models/ggml-model.bin'], 'blacklisted')

    def test_paths_outside_the_whitelist_are_rejected(self):
        for name in ('notes.txt', 'ui_dist/logo.svg', 'ui_dist/assets/sub/x.js',
                     'runtime/lightcraft/lightcraft-gui.exe', 'runtime/liveclip/bin/other.exe',
                     'licenses/npm/vite-7.3.8/LICENSE.md', 'licenses/npm/react-19.3.1/sub/LICENSE',
                     'licenses/upstream/astryx/NOTICE', 'licenses/rust/INDEX.json.bak'):
            with self.subTest(name=name):
                self.rejected([name], 'not in the allowlist')

    def test_invalid_paths_are_rejected(self):
        for name in ('../x', 'a/../b', '/abs', 'C:/x', 'a\\b', '', 'a//b'):
            with self.subTest(name=name):
                self.rejected([name], 'rejected')

    def test_every_offender_is_listed_once(self):
        message = self.rejected(['x.pdb', 'notes.txt', EXE], r'\(2\)')
        self.assertIn('x.pdb: blacklisted', message)
        self.assertIn('notes.txt: not in the allowlist', message)
        self.assertNotIn(EXE, message)

    def test_rule_document_is_validated(self):
        base = json.loads((archive.ROOT / ALLOWLIST_RELATIVE).read_text(encoding='utf-8'))

        def bad(mutate, pattern):
            doc = json.loads(json.dumps(base))
            mutate(doc)
            with self.assertRaisesRegex(ValueError, pattern):
                check_allowlist_rules(doc)

        check_allowlist_rules(base)
        bad(lambda d: d.__setitem__('schema', 2), 'schema')
        bad(lambda d: d.__setitem__('extra', 1), 'top level')
        bad(lambda d: d.__setitem__('allow', []), 'non-empty')
        bad(lambda d: d['allow'].append({'pattern': '../x'}), r'\.\.')
        bad(lambda d: d['allow'].append({'pattern': 'C:/x'}), 'relative')
        bad(lambda d: d['allow'].append({'pattern': 'README.md'}), 'duplicated')
        bad(lambda d: d['allow'].append({'pattern': 'x', 'why': 'y'}), 'optional note')
        bad(lambda d: d['deny'][0].__setitem__('reason', ' '), 'reason')
        bad(lambda d: d['deny'].append({'pattern': '**/*.tmp'}), 'reason')
        bad(lambda d: d['deny'].append({'pattern': '**/*.tmp', 'reason': 'r',
                                        'except': ['runtime/x.tmp']}), 'not in the allowlist')
        bad(lambda d: d['deny'].append({'pattern': '**/*.tmp', 'reason': 'r',
                                        'except': [EXE]}), 'not matched by its own pattern')

    def test_load_rejects_duplicate_keys(self):
        with tempfile.TemporaryDirectory(prefix='w-') as folder:
            path = Path(folder) / 'allowlist.json'
            path.write_text('{"schema": 1, "schema": 1}', encoding='utf-8')
            with self.assertRaisesRegex(ValueError, 'duplicate'):
                load_allowlist(path)


class LicenceManifestTests(FlowBase):
    def test_synthetic_manifest(self):
        case = self.case()
        self.assertEqual(license_manifest(case.root),
                         sorted([*LICENSE_FILES, RUST_LICENSE_INDEX, RUST_DEMO]))

    def test_tampered_or_missing_rust_file_is_rejected(self):
        case = self.case()
        write(case.root / RUST_DEMO, b'other text\n')
        with self.assertRaisesRegex(ValueError, 'differs from licenses/rust/INDEX.json'):
            license_manifest(case.root)
        (case.root / RUST_DEMO).unlink()
        with self.assertRaisesRegex(ValueError, 'is missing'):
            license_manifest(case.root)

    def test_index_of_another_lock_is_rejected(self):
        case = self.case()
        write(case.root / RUST_LICENSE_INDEX, rust_index('another lock\n'))
        with self.assertRaisesRegex(ValueError, 'generated for Cargo.lock'):
            license_manifest(case.root)

    def test_missing_static_licence_is_rejected(self):
        case = self.case()
        (case.root / 'licenses/whisper.cpp/LICENSE').unlink()
        with self.assertRaisesRegex(ValueError, 'license manifest files missing'):
            license_manifest(case.root)

    def test_licence_tree_must_equal_the_manifest(self):
        case = self.case()
        folder = self.base / 'pkg'
        manifest = archive.copy_licenses(case.root, folder)
        check_license_tree(folder, manifest)
        write(folder / 'licenses/python/x/LICENSE', b'x')
        with self.assertRaisesRegex(ValueError, 'unexpected.*licenses/python/x/LICENSE'):
            check_license_tree(folder, manifest)
        (folder / 'licenses/python/x/LICENSE').unlink()
        (folder / RUST_DEMO).unlink()
        with self.assertRaisesRegex(ValueError, 'missing.*demo-1.0.0'):
            check_license_tree(folder, manifest)

    def test_zip_names_must_equal_the_tree(self):
        path = self.base / 'z.zip'
        with ZipFile(path, 'w') as zipped:
            for name in ('T/a', 'T/SHA256.json', 'T/stray'):
                zipped.writestr(name, b'x')
        check_zip_names(path, 'T', {'a': '0', 'stray': '0'})
        with self.assertRaisesRegex(ValueError, "unexpected \\['T/stray'\\]"):
            check_zip_names(path, 'T', {'a': '0'})


class AssemblyGateFlowTests(FlowBase):
    """package() compares the assembled tree with allowlist.json after inventory() and before
    SHA256.json is written; nothing past that point runs when it fails."""

    def inject(self, *names):
        real = archive.copy_licenses

        def copy_and_plant(root, folder):
            manifest = real(root, folder)
            for name in names:
                write(Path(folder) / name, b'planted')
            return manifest

        return mock.patch.object(archive, 'copy_licenses', copy_and_plant)

    def assert_refused_at_assembly(self, case, tools, *names):
        self.assertFalse([c for c, _ in tools.calls if c[1:] == ['--self-test']], 'no self-test')
        self.assert_no_package(case)
        self.assert_cleaned(case)
        self.assertEqual(list(case.out.glob('stage-*')), [], 'staging removed')
        attempt = json.loads((case.out / 'release-attempt.json').read_text(encoding='utf-8'))
        self.assertEqual(attempt['status'], 'failed')
        for name in names:
            self.assertIn(name, attempt['error'])
        self.assertNotIn('allowlist', attempt, 'the check did not pass')
        self.assertNotIn('assembly', attempt['timings_s'])

    def test_blacklisted_files_planted_in_the_staging_tree_are_refused(self):
        case = self.case(pins='external-2')
        tools = FakeTools(case)
        names = ('aixkom-toolbox-rustdev.pdb', 'runtime/liveclip/bin/VCRUNTIME140.dll')
        with self.inject(*names):
            with self.assertRaisesRegex(ValueError, r'rejected by packaging/rust/allowlist.json \(2\)'):
                self.run_package(case, tools)
        self.assert_refused_at_assembly(case, tools, *names)

    def test_an_unlisted_file_planted_in_the_staging_tree_is_refused(self):
        case = self.case(pins='external-2')
        tools = FakeTools(case)
        with self.inject('notes.txt'):
            with self.assertRaisesRegex(ValueError, 'notes.txt: not in the allowlist'):
                self.run_package(case, tools)
        self.assert_refused_at_assembly(case, tools, 'notes.txt')

    def test_a_1_11_licence_file_planted_under_licenses_is_refused(self):
        case = self.case(pins='external-2')
        tools = FakeTools(case)
        with self.inject('licenses/python/x/LICENSE'):
            with self.assertRaisesRegex(ValueError, 'licence manifest'):
                self.run_package(case, tools)
        self.assert_refused_at_assembly(case, tools, 'licenses/python/x/LICENSE')

    def test_success_reports_the_allowlist_summary_and_packages_the_manifest(self):
        case = self.case(pins='external-2')
        report = self.run_package(case, FakeTools(case))
        self.assertEqual(report['allowlist']['paths'], report['files'] - 1, 'all but SHA256.json')
        self.assertEqual(report['allowlist']['deny_hits'], 0)
        self.assertEqual(report['license_files'], len(LICENSE_FILES) + 2)
        self.assertEqual(report['allowlist_sha256'],
                         digest(archive.ROOT / ALLOWLIST_RELATIVE).upper())
        for key in ('assembly', 'zip', 'self_test'):
            self.assertIn(key, report['timings_s'])
        with ZipFile(case.out / 'AIXKOMToolboxRust-Windows-x64.zip') as zipped:
            top = 'AIXKOMToolboxRust/'
            names = zipped.namelist()
        self.assertEqual(sorted(n[len(top):] for n in names if n.startswith(top + 'licenses/')),
                         license_manifest(case.root))
        self.assertEqual(len(names), report['files'])

    def test_packaged_notice_is_the_packaging_rust_file_not_the_root_file(self):
        case = self.case(pins='external-2')
        self.run_package(case, FakeTools(case))
        rust = (case.root / archive.NOTICE_RELATIVE).read_bytes()
        with ZipFile(case.out / 'AIXKOMToolboxRust-Windows-x64.zip') as zipped:
            packaged = zipped.read('AIXKOMToolboxRust/THIRD_PARTY_NOTICES.txt')
            names = zipped.namelist()
        self.assertEqual(packaged, rust)
        self.assertNotEqual(packaged, (case.root / 'THIRD_PARTY_NOTICES.txt').read_bytes())
        self.assertFalse([n for n in names if n.casefold().endswith(
            archive.NOTICE_RELATIVE.casefold())], 'the source path is not packaged as such')

    def test_a_missing_rust_notice_is_refused_before_any_build(self):
        case = self.case(pins='external-2')
        (case.root / archive.NOTICE_RELATIVE).unlink()
        tools = FakeTools(case)
        with self.assertRaisesRegex(ValueError, '^notice_source_missing: packaging/rust/'):
            self.run_package(case, tools)
        self.assertEqual(tools.cargo_calls(), [])
        self.assert_cleaned(case)
        self.assert_no_package(case)
        attempt = json.loads((case.out / 'release-attempt.json').read_text(encoding='utf-8'))
        self.assertTrue(attempt['error'].startswith(f'ValueError: {archive.NOTICE_MISSING}: '),
                        attempt['error'])

    def test_a_rust_notice_gone_by_assembly_is_refused_there(self):
        case = self.case(pins='external-2')
        tools = FakeTools(case)
        real = archive.copy_licenses

        def copy_and_drop(root, folder):
            manifest = real(root, folder)
            (Path(root) / archive.NOTICE_RELATIVE).unlink()
            return manifest

        with mock.patch.object(archive, 'copy_licenses', copy_and_drop):
            with self.assertRaisesRegex(ValueError, '^notice_source_missing'):
                self.run_package(case, tools)
        self.assert_refused_at_assembly(case, tools, archive.NOTICE_MISSING)

    def test_copy_notice_never_falls_back_to_the_root_file(self):
        case = self.case()
        folder = self.base / 'pkg'
        folder.mkdir()
        archive.copy_notice(case.root, folder)
        self.assertEqual((folder / 'THIRD_PARTY_NOTICES.txt').read_bytes(), b'rust notices\n')
        (folder / 'THIRD_PARTY_NOTICES.txt').unlink()
        for broken in (b'', None):
            with self.subTest(broken=broken):
                source = case.root / archive.NOTICE_RELATIVE
                if broken is None:
                    source.unlink()
                else:
                    source.write_bytes(broken)
                with self.assertRaisesRegex(ValueError, '^notice_source_missing'):
                    archive.copy_notice(case.root, folder)
                self.assertFalse((folder / 'THIRD_PARTY_NOTICES.txt').exists())

    def test_an_invalid_allowlist_in_head_is_refused_before_any_build(self):
        case = self.case(pins='external-2')
        tools = FakeTools(case)
        broken = (archive.ROOT / ALLOWLIST_RELATIVE).read_bytes().replace(b'"schema": 1',
                                                                         b'"schema": 9')
        with self.assertRaisesRegex(ValueError, 'allowlist schema'):
            self.run_package(case, tools, popen=FakePopen(case.tar({ALLOWLIST_RELATIVE: broken})))
        self.assertEqual(tools.cargo_calls(), [])
        self.assert_cleaned(case)
        self.assert_no_package(case)


if __name__ == '__main__':
    unittest.main()
