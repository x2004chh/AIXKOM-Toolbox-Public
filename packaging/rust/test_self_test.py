"""Release gate regression (L11a, DESIGN §3.2–§3.5): only a release-liveclip report whose every
gate is a real boolean true and whose resource pins match the generated file can publish a ZIP."""
import copy
import hashlib
import json
import tempfile
import unittest
from pathlib import Path

from archive import (E3_PATTERNS, KINDS, LICENSE_FILES, RELEASE_CHECKS, check_release_pins,
                     copy_licenses, e3_hits, feature_graph_clean, isolated_environment, load_pins,
                     release_pins_enabled, release_report, validate_pins)

SHA = 'AB' * 32
REASON = '模型出处与再分发许可无法证明（用户 12-16 裁定）'
SPEECH = ('speech_worker', 'speech_model')


def pins_doc():
    return {'schema': 1, 'artifacts': [
        {'kind': kind, 'path': path, 'bytes': 10 + index, 'sha256': f'{index + 10:X}' * 64,
         'origin': origin, 'source': f'{kind} source', 'approval': f'example.md:{index}'}
        for index, (kind, path, origin) in enumerate(KINDS)]}


def expected_pins():
    return validate_pins(pins_doc())


def good_report():
    return {
        'ok': True, 'temporary_root_removed': True, 'release_tier': 'release-liveclip',
        'checks': {**{key: True for key in RELEASE_CHECKS}, 'ping': True},
        'resource_pins': [{'kind': p['kind'], 'bytes': p['bytes'], 'sha256': p['sha256']}
                          for p in expected_pins()],
        'omitted': [],
    }


def omitted_doc():
    """L11b-2 schema 2 fallback mechanism (not the repository file since L11b-2r): the two media
    tools pinned, the speech pair explicitly omitted."""
    doc = pins_doc()
    return {'schema': 2,
            'artifacts': [item for item in doc['artifacts'] if item['kind'] not in SPEECH],
            'omitted': [{'kind': kind, 'reason': REASON, 'approval': 'example approval'}
                        for kind in SPEECH]}


def rejected(test, report):
    with test.assertRaises(ValueError):
        release_report(json.dumps(report), expected_pins())


class ReleaseReportTests(unittest.TestCase):
    def test_accepts_only_a_complete_release_liveclip_report(self):
        good = good_report()
        self.assertEqual(release_report(json.dumps(good), expected_pins()), good)

    def test_release_checks_cover_both_original_checks_and_four_groups(self):
        self.assertEqual(set(RELEASE_CHECKS), {
            'release_without_test_doubles', 'lightcraft_exists_and_hash',
            'liveclip_resources_ok', 'legacy_fixture_ok', 'liveclip_pipeline_ok',
            'liveclip_shutdown_ok'})

    def test_every_gate_rejects_not_applicable_false_null_string_and_missing(self):
        for key in RELEASE_CHECKS:
            for value in ('not_applicable', False, None, 'true', 1, {}):
                bad = good_report()
                bad['checks'][key] = value
                with self.subTest(key=key, value=value):
                    rejected(self, bad)
            missing = good_report()
            del missing['checks'][key]
            with self.subTest(key=key, value='missing'):
                rejected(self, missing)

    def test_any_other_non_true_check_is_rejected(self):
        bad = good_report()
        bad['checks']['ping'] = 'not_applicable'
        rejected(self, bad)

    def test_tier_must_be_release_liveclip(self):
        for tier in ('release-image', 'debug', '', None, 'RELEASE-LIVECLIP'):
            bad = good_report()
            bad['release_tier'] = tier
            with self.subTest(tier=tier):
                rejected(self, bad)
        bad = good_report()
        del bad['release_tier']
        rejected(self, bad)

    def test_top_level_ok_and_cleanup_must_be_true(self):
        for key in ('ok', 'temporary_root_removed'):
            for value in (False, None, 'true', 1):
                bad = good_report()
                bad[key] = value
                with self.subTest(key=key, value=value):
                    rejected(self, bad)

    def test_resource_pins_must_match_generated_file_item_by_item(self):
        variants = []
        for index in range(4):
            for field, value in (('bytes', 999), ('sha256', SHA), ('kind', 'other')):
                bad = good_report()
                bad['resource_pins'][index][field] = value
                variants.append(bad)
            lower = good_report()
            lower['resource_pins'][index]['sha256'] = expected_pins()[index]['sha256'].lower()
            variants.append(lower)
            dropped = good_report()
            del dropped['resource_pins'][index]
            variants.append(dropped)
        extra = good_report()
        extra['resource_pins'].append(copy.deepcopy(extra['resource_pins'][0]))
        reordered = good_report()
        reordered['resource_pins'].reverse()
        for value in ([], None, 'pins'):
            empty = good_report()
            empty['resource_pins'] = value
            variants.append(empty)
        absent = good_report()
        del absent['resource_pins']
        for bad in [*variants, extra, reordered, absent]:
            with self.subTest(pins=bad.get('resource_pins')):
                rejected(self, bad)

    def test_omitted_must_match_the_pin_file_kind_and_reason(self):
        checked = check_release_pins(omitted_doc())
        pins, omitted = checked['pins'], checked['omitted']
        good = good_report()
        good['resource_pins'] = [{'kind': p['kind'], 'bytes': p['bytes'], 'sha256': p['sha256']}
                                 for p in pins]
        good['omitted'] = [{'kind': kind, 'reason': REASON} for kind in SPEECH]
        self.assertEqual(release_report(json.dumps(good), pins, omitted), good)
        variants = []
        for mutate in (lambda o: o.reverse(), lambda o: o.pop(), lambda o: o.clear(),
                       lambda o: o[0].__setitem__('reason', 'other'),
                       lambda o: o[1].__setitem__('kind', 'ffmpeg'),
                       lambda o: o[0].__setitem__('approval', 'x'),
                       lambda o: o.append(dict(o[0]))):
            bad = copy.deepcopy(good)
            mutate(bad['omitted'])
            variants.append(bad)
        for value in (None, 'omitted', {}):
            bad = copy.deepcopy(good)
            bad['omitted'] = value
            variants.append(bad)
        absent = copy.deepcopy(good)
        del absent['omitted']
        for bad in [*variants, absent]:
            with self.subTest(omitted=bad.get('omitted')):
                with self.assertRaises(ValueError):
                    release_report(json.dumps(bad), pins, omitted)
        # The full form expects an explicit empty list: an omission must never pass silently.
        for value in (good['omitted'], None):
            bad = good_report()
            bad['omitted'] = value
            rejected(self, bad)
        missing = good_report()
        del missing['omitted']
        rejected(self, missing)

    def test_wire_must_be_exactly_one_record(self):
        good = json.dumps(good_report())
        for wire in ('', '\n', good + '\n' + good, 'not json'):
            with self.subTest(wire=wire[:20]):
                with self.assertRaises(ValueError):
                    release_report(wire, expected_pins())


class PinFileTests(unittest.TestCase):
    """archive.py refuses to build before build.rs would; mirrors crates/self-test/build.rs."""

    def test_valid_file_yields_pins_in_kind_order(self):
        doc = pins_doc()
        doc['artifacts'].reverse()
        pins = validate_pins(doc)
        self.assertEqual([p['kind'] for p in pins], [kind for kind, _, _ in KINDS])

    def bad(self, mutate):
        doc = pins_doc()
        mutate(doc)
        with self.assertRaises(ValueError):
            validate_pins(doc)

    def test_missing_required_field(self):
        for key in ('kind', 'path', 'bytes', 'sha256', 'origin', 'source', 'approval'):
            with self.subTest(key=key):
                self.bad(lambda doc: doc['artifacts'][0].pop(key))

    def test_blank_approval_or_source(self):
        for key in ('approval', 'source'):
            for value in ('', '   ', None, 7):
                with self.subTest(key=key, value=value):
                    self.bad(lambda doc: doc['artifacts'][2].__setitem__(key, value))

    def test_bad_hex(self):
        for value in (SHA.lower(), 'AB' * 31, 'AB' * 33, 'G' * 64, ' ' + 'A' * 63, 7):
            with self.subTest(value=value):
                self.bad(lambda doc: doc['artifacts'][1].__setitem__('sha256', value))

    def test_bad_bytes(self):
        for value in (0, -1, 1.5, '10', True, None):
            with self.subTest(value=value):
                self.bad(lambda doc: doc['artifacts'][3].__setitem__('bytes', value))

    def test_kind_paths_and_origin(self):
        self.bad(lambda doc: doc['artifacts'][1].__setitem__('kind', 'ffmpeg'))
        self.bad(lambda doc: doc['artifacts'][0].__setitem__('kind', 'vc_runtime'))
        self.bad(lambda doc: doc['artifacts'].pop(2))
        for path in ('../runtime/liveclip/bin/ffmpeg.exe', 'runtime/liveclip/../bin/ffmpeg.exe',
                     '/runtime/liveclip/bin/ffmpeg.exe', 'C:/runtime/liveclip/bin/ffmpeg.exe',
                     'runtime\\liveclip\\bin\\ffmpeg.exe', 'runtime/liveclip/bin/ffprobe.exe', ''):
            with self.subTest(path=path):
                self.bad(lambda doc: doc['artifacts'][0].__setitem__('path', path))
        self.bad(lambda doc: doc['artifacts'][2].__setitem__('origin', 'external'))
        self.bad(lambda doc: doc['artifacts'][0].__setitem__('origin', 'build'))

    def test_schema_and_unknown_fields(self):
        for value in (0, 3, '1', '2', True, 1.0, None):
            with self.subTest(schema=value):
                self.bad(lambda doc: doc.__setitem__('schema', value))
        self.bad(lambda doc: doc.pop('schema'))
        self.bad(lambda doc: doc.pop('artifacts'))
        self.bad(lambda doc: doc.__setitem__('extra', 1))
        self.bad(lambda doc: doc['artifacts'][0].__setitem__('note', 'x'))
        self.bad(lambda doc: doc['artifacts'][0].__setitem__('version', 9))

    def test_load_rejects_missing_file_and_duplicate_keys(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'release-pins.json'
            with self.assertRaises(ValueError):
                load_pins(path)
            text = json.dumps(pins_doc())
            path.write_text(text.replace('"schema": 1', '"schema": 1, "schema": 1'),
                            encoding='utf-8')
            with self.assertRaises(ValueError):
                load_pins(path)
            path.write_text(text, encoding='utf-8')
            self.assertEqual(load_pins(path), expected_pins())


class OmittedPinTests(unittest.TestCase):
    """L11b-2 schema 2: the same rules as crates/self-test/build.rs (each one is also a compile
    failure there, see migration/l11b-2/README.md)."""

    def bad(self, mutate, pattern):
        doc = omitted_doc()
        mutate(doc)
        with self.assertRaisesRegex(ValueError, pattern):
            check_release_pins(doc)

    def test_two_pins_plus_the_speech_pair_is_valid_in_kind_order(self):
        doc = omitted_doc()
        doc['artifacts'].reverse()
        doc['omitted'].reverse()
        checked = check_release_pins(doc)
        self.assertEqual([p['kind'] for p in checked['pins']], ['ffmpeg', 'ffprobe'])
        self.assertEqual([o['kind'] for o in checked['omitted']], list(SPEECH))
        self.assertEqual(checked['omitted'][0], {'kind': 'speech_worker', 'reason': REASON,
                                                 'approval': 'example approval'})
        self.assertEqual(len(validate_pins(doc)), 2)

    def test_schema_2_without_omissions_keeps_the_four_pin_form(self):
        for omitted in (None, []):
            doc = pins_doc()
            doc['schema'] = 2
            if omitted is not None:
                doc['omitted'] = omitted
            with self.subTest(omitted=omitted):
                checked = check_release_pins(doc)
                self.assertEqual(checked['pins'], expected_pins())
                self.assertEqual(checked['omitted'], [])

    def test_only_one_of_the_speech_pair(self):
        for index in (0, 1):
            with self.subTest(index=index):
                self.bad(lambda doc: doc['omitted'].pop(index), 'together|missing pins')
        # one omitted, the other pinned
        full = pins_doc()['artifacts']
        self.bad(lambda doc: (doc['omitted'].pop(1), doc['artifacts'].append(full[3])), 'together')

    def test_media_tools_cannot_be_omitted(self):
        for kind in ('ffmpeg', 'ffprobe'):
            def mutate(doc, kind=kind):
                doc['artifacts'] = [a for a in doc['artifacts'] if a['kind'] != kind]
                doc['omitted'].append({'kind': kind, 'reason': 'r', 'approval': 'a'})
            with self.subTest(kind=kind):
                self.bad(mutate, 'must not be omitted')

    def test_a_kind_both_pinned_and_omitted(self):
        full = pins_doc()['artifacts']
        for index in (2, 3):
            with self.subTest(kind=full[index]['kind']):
                self.bad(lambda doc: doc['artifacts'].append(full[index]), 'also in artifacts')

    def test_missing_and_undeclared(self):
        self.bad(lambda doc: doc.pop('omitted'), 'missing pins')
        self.bad(lambda doc: doc.__setitem__('omitted', []), 'missing pins')
        self.bad(lambda doc: doc['artifacts'].pop(0), r"missing pins for \['ffmpeg'\]")

    def test_entry_fields_are_exact_and_non_blank(self):
        self.bad(lambda doc: doc['omitted'][0].__setitem__('note', 'x'), 'undefined')
        for key in ('kind', 'reason', 'approval'):
            with self.subTest(missing=key):
                self.bad(lambda doc: doc['omitted'][1].pop(key), 'missing required')
            for value in ('', '  \t', None, 7, ['x']):
                with self.subTest(key=key, value=value):
                    self.bad(lambda doc: doc['omitted'][0].__setitem__(key, value), 'non-empty')

    def test_shape_unknown_and_duplicate(self):
        self.bad(lambda doc: doc.__setitem__('omitted', {'kind': 'speech_model'}), 'array')
        self.bad(lambda doc: doc['omitted'].__setitem__(0, 'speech_worker'), 'object')
        self.bad(lambda doc: doc['omitted'][0].__setitem__('kind', 'vc_runtime'), 'unknown')
        self.bad(lambda doc: doc['omitted'].append(dict(doc['omitted'][0])), 'duplicated')

    def test_schema_1_rejects_omitted(self):
        self.bad(lambda doc: doc.__setitem__('schema', 1), 'schema 1')
        doc = pins_doc()
        doc['omitted'] = []
        with self.assertRaisesRegex(ValueError, 'schema 1'):
            check_release_pins(doc)


class IsolationTests(unittest.TestCase):
    def test_self_test_environment_is_a_whitelist(self):
        with tempfile.TemporaryDirectory() as folder:
            env = isolated_environment(Path(folder), r'C:\Windows')
            self.assertEqual(set(env), {'SystemRoot', 'WINDIR', 'TEMP', 'TMP', 'LOCALAPPDATA',
                                        'APPDATA', 'USERPROFILE', 'PATH'})
            self.assertEqual(env['PATH'], r'C:\Windows\System32')
            self.assertEqual(env['SystemRoot'], r'C:\Windows')
            for key in ('TEMP', 'TMP', 'LOCALAPPDATA', 'APPDATA', 'USERPROFILE'):
                self.assertTrue(Path(env[key]).is_dir())
                self.assertTrue(Path(env[key]).is_relative_to(Path(folder)))


class ScanTests(unittest.TestCase):
    def test_e3_finds_utf8_and_utf16le_and_wildcard(self):
        for name, text in (('LiveClipStudio', 'E:\\LiveClipStudio\\x'),
                           ('09-AIXKOM电商工具箱', '../../09-AIXKOM电商工具箱/runtime'),
                           ('R17*_', 'R17D_PLAN_CASES'), ('R17*_', 'R17_X'),
                           ('AIXKOM_LIGHTCRAFT_CLI', 'AIXKOM_LIGHTCRAFT_CLI')):
            for encoding in ('utf-8', 'utf-16-le'):
                blob = b'\x00prefix' + text.encode(encoding) + b'suffix\x00'
                with self.subTest(name=name, encoding=encoding):
                    self.assertIn(name, {hit[0] for hit in e3_hits(blob, {})})
        self.assertEqual(e3_hits(b'clean binary R17 only', {}), [])
        self.assertEqual(len(E3_PATTERNS), 15)

    def test_e3_registered_reason_suppresses_only_that_pattern(self):
        blob = b'app.asar and recording-tools'
        hits = e3_hits(blob, {'app.asar': 'registered reason'})
        self.assertEqual({hit[0] for hit in hits}, {'recording-tools'})

    def test_e1_feature_graph(self):
        self.assertTrue(feature_graph_clean('aixkom-toolbox-rustdev feature "release-bundle"'))
        self.assertFalse(feature_graph_clean('aixkom-grade feature "test-doubles"'))
        self.assertFalse(feature_graph_clean('live-source feature "loopback-fixture"'))
        self.assertTrue(release_pins_enabled(
            '└── aixkom-self-test feature "release-pins"\n    └── aixkom-toolbox-rustdev'))
        self.assertFalse(release_pins_enabled('├── aixkom-self-test feature "default"'))


class LicenseTests(unittest.TestCase):
    def test_only_the_explicit_manifest_is_copied(self):
        self.assertTrue(LICENSE_FILES)
        self.assertTrue(all(not name.endswith('/') and '..' not in name for name in LICENSE_FILES))
        with tempfile.TemporaryDirectory() as folder:
            root, out = Path(folder) / 'repo', Path(folder) / 'out'
            # L11c-2b2: the per-crate files come from licenses/rust/INDEX.json, which must belong
            # to this Cargo.lock and record each file's size and SHA-256
            crate = 'licenses/rust/demo-1.0.0/LICENSE-MIT'
            index = {'cargo_lock_sha256': hashlib.sha256(b'lock\n').hexdigest().upper(),
                     'packages': [{'directory': 'demo-1.0.0', 'files': [
                         {'name': 'LICENSE-MIT', 'bytes': len(crate),
                          'sha256': hashlib.sha256(crate.encode()).hexdigest()}]}]}
            files = {**{name: name for name in LICENSE_FILES}, crate: crate, 'Cargo.lock': 'lock\n',
                     'licenses/rust/INDEX.json': json.dumps(index),
                     'licenses/rust/unindexed-0.1.0/LICENSE': 'x',
                     'licenses/python/unlisted.txt': 'x'}
            for name, text in files.items():
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_bytes(text.encode('utf-8'))
            manifest = copy_licenses(root, out)
            copied = {p.relative_to(out).as_posix() for p in out.rglob('*') if p.is_file()}
            self.assertEqual(copied, {*LICENSE_FILES, 'licenses/rust/INDEX.json', crate})
            self.assertEqual(sorted(copied), manifest)
            (root / LICENSE_FILES[0]).unlink()
            with self.assertRaises(ValueError):
                copy_licenses(root, Path(folder) / 'out2')


if __name__ == '__main__':
    unittest.main()
