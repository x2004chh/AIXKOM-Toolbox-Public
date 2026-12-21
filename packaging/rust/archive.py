"""Offline Windows ZIP builder for the release-liveclip tier (L11a, L11c-2a, L11b-2, L11b-2r,
L11c-2b2: licence manifest, allowlist.json and the ZIP central directory check).
Run via build.ps1.

The build always uses `--features release-bundle`. The repository's
packaging/rust/release-pins.json is never written and takes one of two forms:

* the three external pins (ffmpeg, ffprobe, speech_model), schema 2 without `omitted` (L11b-2r,
  the current file, computed by pins.py): HEAD is exported with `git archive` to a one-off short
  copy (%USERPROFILE%\\.aixc\\<8 hex>), the worker is built there and its pin is appended to the
  copy's release-pins.json only (migration/l11c-2/README.md);
* schema 2 with the two external pins (ffmpeg, ffprobe) and the speech pair (speech_worker,
  speech_model) declared in `omitted` (L11b-2; kept as a fallback, unused since L11b-2r): no
  worker is built, nothing is appended, and the HEAD copy's file stays byte-identical to the
  repository's.

Either way the main EXE is built from the copy. If the pins are missing or break a rule the
script stops before building and never falls back to a release-image package
(migration/l11/DESIGN.md §3.4).
"""
import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import stat as stat_module
import subprocess
import tarfile
import tempfile
import time
from zipfile import ZIP_DEFLATED, ZipFile

ROOT = Path(__file__).resolve().parents[2]
OUT_RELATIVE = 'migration/l11/out'
PINS_RELATIVE = 'packaging/rust/release-pins.json'
OUT = ROOT / OUT_RELATIVE
PINS_FILE = ROOT / PINS_RELATIVE
PIN = '3c05bb500af6e220b741be8863fbaeacd463ccd2eb27905dd53673883e2a087c'
PACKAGE = 'aixkom-toolbox-rustdev'
EXE = 'aixkom-toolbox-rustdev.exe'
FEATURES = 'release-bundle'
TIER = 'release-liveclip'
FLAGS = subprocess.CREATE_NO_WINDOW | subprocess.BELOW_NORMAL_PRIORITY_CLASS
SELF_TEST_TIMEOUT = 180

# (kind, fixed install-relative path, origin): mirrors crates/self-test/build.rs and the host's
# ArtifactKind::location. `build` = computed from this packaging run's worker build (L11c).
KINDS = (
    ('ffmpeg', 'runtime/liveclip/bin/ffmpeg.exe', 'external'),
    ('ffprobe', 'runtime/liveclip/bin/ffprobe.exe', 'external'),
    ('speech_worker', 'runtime/liveclip/bin/liveclip-asr-worker.exe', 'build'),
    ('speech_model', 'runtime/liveclip/models/whisper/ggml-model.bin', 'external'),
)
EXTERNAL_KINDS = tuple(kind for kind in KINDS if kind[2] == 'external')
REQUIRED = ('kind', 'path', 'bytes', 'sha256', 'origin', 'source', 'approval')
OPTIONAL = ('version', 'license')
# Schema 2 (L11b-2): an explicit omission declaration, mirrored in crates/self-test/build.rs.
TOP_KEYS = ('schema', 'artifacts', 'omitted')
OMITTED_FIELDS = ('kind', 'reason', 'approval')
OMITTABLE = ('speech_worker', 'speech_model')  # only together; ffmpeg and ffprobe never
HEX = re.compile(r'[0-9A-F]{64}')
MAX_PINS_BYTES = 1 << 20

# Release gates: the two R14 checks plus the four LiveClip groups (DESIGN §3.2).
RELEASE_CHECKS = (
    'release_without_test_doubles', 'lightcraft_exists_and_hash',
    'liveclip_resources_ok', 'legacy_fixture_ok', 'liveclip_pipeline_ok', 'liveclip_shutdown_ok',
)

# DESIGN §9 item 11: an explicit file list instead of the whole licenses/ tree (which is the 1.11
# Python/.NET set). Only components that are in the package; licenses/python, nuget, comtypes,
# upstream/opencv*, upstream/proxy_tools, SOURCES.json and README.txt stay out (allowlist.json
# denies them, migration/l11c-2b2/README.md §3). The model has no licence text and none is
# invented (packaging/rust/THIRD_PARTY_NOTICES.txt §三).
LICENSE_FILES = tuple('licenses/lightcraft/' + name for name in (
    'ATTRIBUTION.md', 'FONT-LICENCES.txt', 'LICENSE-APACHE', 'LICENSE-brand.txt', 'LICENSE-MIT',
    'NOTICE', 'OFL-biz-ud-mincho.txt', 'OFL-biz-ud-pgothic.txt', 'OFL-lxgw-wenkai-lite.txt',
    'OFL-nanum-gothic.txt', 'OFL-noto-sans-arabic.txt', 'OFL-noto-sans-cjk-sc.txt',
    'OFL-noto-sans-devanagari.txt', 'OFL-noto-sans-georgian.txt', 'OFL-noto-sans-hebrew.txt',
    'OFL-noto-sans-symbols-2.txt', 'OFL-noto-sans-symbols.txt', 'OFL-noto-sans-thai.txt',
    'OFL-shippori-mincho.txt')) + (
    # L11b-2: byte copies from the materials directory for the pinned GPL FFmpeg build. Per the
    # 12-17 11:50 ruling (personal use only) no source archive or written offer is added.
    'licenses/ffmpeg/LICENSE', 'licenses/ffmpeg/ffmpeg-configure-record.txt') + (
    # L11c-2b2, from the L11b-1 inventory (migration/l11b/README.md §7): whisper.cpp/ggml in the
    # worker, the Rust summary (the per-crate files come from licenses/rust/INDEX.json, see
    # license_manifest) and the upstream texts of two npm packages that ship none.
    'licenses/whisper.cpp/LICENSE', 'licenses/whisper.cpp/EMBEDDED-NOTICES.txt',
    'licenses/whisper.cpp/SOURCE.json', 'licenses/rust/README.md',
    'licenses/upstream/astryx/LICENSE', 'licenses/upstream/stylex/LICENSE') + tuple(
    # the 16 npm production packages of ui/package-lock.json that reach ui_dist and have a
    # same-version text (migration/l11b/npm-licenses.md); @tauri-apps/api 2.13.0 and the nested
    # lucide-react 1.90.0 have none (NOTICE §六); lucide-react 1.72.0 and dev-only packages stay out
    f'licenses/npm/{folder}/{name}' for folder, text in (
        ('astryxdesign_core-0.4.7', 'LICENSE-package-family.txt'),
        ('astryxdesign_theme-neutral-0.4.7', 'LICENSE'),
        ('css-mediaquery-0.1.2', 'LICENSE'),
        ('formatjs_fast-memoize-3.1.7', 'LICENSE.md'),
        ('formatjs_icu-messageformat-parser-3.5.18', 'LICENSE.md'),
        ('formatjs_icu-skeleton-parser-2.1.11', 'LICENSE.md'),
        ('intl-messageformat-11.2.15', 'LICENSE.md'),
        ('invariant-2.2.4', 'LICENSE'),
        ('js-tokens-4.0.0', 'LICENSE'),
        ('loose-envify-1.4.0', 'LICENSE'),
        ('lucide-react-0.468.0', 'LICENSE'),
        ('react-19.3.1', 'LICENSE'),
        ('react-dom-19.3.1', 'LICENSE'),
        ('scheduler-0.28.0', 'LICENSE'),
        ('styleq-0.2.1', 'LICENSE'),
        ('stylexjs_stylex-0.17.5', 'LICENSE-upstream.txt'))
    for name in (text, 'package-attribution.json'))
RUST_LICENSE_INDEX = 'licenses/rust/INDEX.json'
ALLOWLIST_RELATIVE = 'packaging/rust/allowlist.json'
# L11c-2b2 (12-17 ruling): the Rust release NOTICE lives in packaging/rust/ and is packaged as the
# top-level THIRD_PARTY_NOTICES.txt. The repository-root THIRD_PARTY_NOTICES.txt is the 1.10
# baseline, which the 1.11 scripts (build_release.py, build_macos.py, packaging/migration_bundle.py)
# still copy; the Rust chain never reads it.
NOTICE_RELATIVE = 'packaging/rust/THIRD_PARTY_NOTICES.txt'
NOTICE_PACKAGED = 'THIRD_PARTY_NOTICES.txt'
NOTICE_MISSING = 'notice_source_missing'

# E3 (DESIGN §3.5): searched in the release EXE as UTF-8 and UTF-16LE. `R17*_` is R17, then
# letters/digits, then an underscore.
E3_PATTERNS = (
    'LiveClipStudio', '09-AIXKOM电商工具箱', 'app.asar', 'recording-tools',
    'AIXKOM_L3_PHASE2_MEDIA_TOOLS', 'R07_FAKE_', 'R09W_LOOPBACK_PORT', 'R16_LOOPBACK_PORT',
    'R16_CALLBACK_PORT', 'R16_AUTO_CALLBACK', 'R16B_CLOCK', 'R17*_', 'L10B_3_CHILD_',
    'AIXKOM_SPEECH_FIXTURE_', 'AIXKOM_LIGHTCRAFT_CLI',
)
# A hit is accepted only when it is registered here with a reason, mirrored in
# migration/l11a/README.md (E3).
E3_REGISTERED = {}
FORBIDDEN_FEATURES = ('test-doubles', 'loopback-fixture')


def digest(path):
    with Path(path).open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def write_json(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')


def run(command, **kwargs):
    if not kwargs.get('capture_output'):
        kwargs.setdefault('stderr', subprocess.STDOUT)
    return subprocess.run(command, check=kwargs.pop('check', True), creationflags=FLAGS, **kwargs)


def inventory(folder):
    return {p.relative_to(folder).as_posix(): digest(p)
            for p in sorted(folder.rglob('*')) if p.is_file() and p != folder / 'SHA256.json'}


def check_path(path):
    if not isinstance(path, str) or not path or path.startswith('/') or '\\' in path or ':' in path:
        raise ValueError(f'path must be a /-separated relative path under the install root: {path!r}')
    if any(part in ('', '.', '..') for part in path.split('/')):
        raise ValueError(f'path must not contain empty, . or .. segments: {path!r}')


def _omissions(value, found):
    """Schema 2 `omitted`, checked against the kinds already pinned in `artifacts`; the same rules
    as crates/self-test/build.rs. Returns the entries keyed by kind."""
    if not isinstance(value, list):
        raise ValueError('omitted must be an array')
    every = [kind for kind, _, _ in KINDS]
    result = {}
    for index, item in enumerate(value):
        label = f'omitted[{index}]'
        if not isinstance(item, dict):
            raise ValueError(f'{label} must be an object')
        unknown = set(item) - set(OMITTED_FIELDS)
        if unknown:
            raise ValueError(f'{label} has undefined fields {sorted(unknown)}')
        missing = [key for key in OMITTED_FIELDS if key not in item]
        if missing:
            raise ValueError(f'{label} is missing required fields {missing}')
        for key in OMITTED_FIELDS:
            if not isinstance(item[key], str) or not item[key].strip():
                raise ValueError(f'{label}.{key} must be a non-empty string')
        kind = item['kind']
        if kind not in every:
            raise ValueError(f'{label}.kind is unknown: {kind!r}')
        if kind not in OMITTABLE:
            raise ValueError(f'{label}.kind {kind} must not be omitted; only {list(OMITTABLE)} '
                             f'can be, and only together')
        if kind in found:
            raise ValueError(f'{label}.kind {kind} is also in artifacts; a kind is either pinned '
                             f'or omitted, never both')
        if kind in result:
            raise ValueError(f'{label}.kind is duplicated: {kind}')
        result[kind] = {key: item[key] for key in OMITTED_FIELDS}
    if (OMITTABLE[0] in result) != (OMITTABLE[1] in result):
        raise ValueError(f'{OMITTABLE[0]} and {OMITTABLE[1]} can only be omitted together, '
                         f'never one alone')
    return result


def _validate(doc, kinds):
    """Same rules as crates/self-test/build.rs. Every kind in `kinds` (the only kinds allowed in
    `artifacts`) must be pinned there or, in schema 2, declared in `omitted`. Returns
    {'pins': pins in `kinds` order, 'omitted': omitted entries in KINDS order}."""
    if not isinstance(doc, dict) or not {'schema', 'artifacts'} <= set(doc) \
            or not set(doc) <= set(TOP_KEYS):
        raise ValueError('top level must contain schema and artifacts, and nothing else except '
                         'omitted (schema 2)')
    if type(doc['schema']) is not int or doc['schema'] not in (1, 2):
        raise ValueError('schema must be 1 or 2')
    if doc['schema'] == 1 and 'omitted' in doc:
        raise ValueError('schema 1 does not allow omitted; an omission declaration needs schema 2')
    if not isinstance(doc['artifacts'], list):
        raise ValueError('artifacts must be an array')
    known = {kind: (path, origin) for kind, path, origin in kinds}
    every = {kind for kind, _, _ in KINDS}
    found = {}
    for index, item in enumerate(doc['artifacts']):
        label = f'artifacts[{index}]'
        if not isinstance(item, dict):
            raise ValueError(f'{label} must be an object')
        unknown = set(item) - set(REQUIRED) - set(OPTIONAL)
        if unknown:
            raise ValueError(f'{label} has undefined fields {sorted(unknown)}')
        missing = [key for key in REQUIRED if key not in item]
        if missing:
            raise ValueError(f'{label} is missing required fields {missing}')
        kind = item['kind']
        if isinstance(kind, str) and kind in every and kind not in known:
            raise ValueError(
                f'{label}.kind {kind} is not allowed here: the repository release-pins.json holds '
                f'only the external pins {[k for k, _, _ in kinds]}; the {kind} pin is computed by '
                f'the packaging run and appended to the HEAD copy only (L11c-2a), or the speech '
                f'pair is declared in omitted (schema 2, L11b-2)')
        if not isinstance(kind, str) or kind not in known:
            raise ValueError(f'{label}.kind is unknown: {kind!r}')
        if kind in found:
            raise ValueError(f'{label}.kind is duplicated: {kind}')
        path, origin = known[kind]
        check_path(item['path'])
        if item['path'] != path:
            raise ValueError(f'{label}.path must be {path}')
        size = item['bytes']
        if type(size) is not int or size <= 0:
            raise ValueError(f'{label}.bytes must be an integer greater than 0')
        sha = item['sha256']
        if not isinstance(sha, str) or not HEX.fullmatch(sha):
            raise ValueError(f'{label}.sha256 must be 64 uppercase hex digits')
        if item['origin'] != origin:
            raise ValueError(f'{label}.origin for {kind} must be {origin}')
        for key in ('source', 'approval'):
            if not isinstance(item[key], str) or not item[key].strip():
                raise ValueError(f'{label}.{key} must be a non-empty string')
        for key in OPTIONAL:
            if key in item and not isinstance(item[key], str):
                raise ValueError(f'{label}.{key} must be a string')
        found[kind] = {'kind': kind, 'path': path, 'bytes': size, 'sha256': sha}
    omitted = _omissions(doc['omitted'], found) if 'omitted' in doc else {}
    absent = [kind for kind, _, _ in kinds if kind not in found and kind not in omitted]
    if absent:
        raise ValueError(f'missing pins for {absent} (neither in artifacts nor declared in '
                         f'omitted)')
    return {'pins': [found[kind] for kind, _, _ in kinds if kind in found],
            'omitted': [omitted[kind] for kind, _, _ in KINDS if kind in omitted]}


def check_release_pins(doc):
    """Complete rules, as crates/self-test/build.rs compiles them: all four kinds pinned, or
    (schema 2) ffmpeg and ffprobe pinned with the speech pair omitted. Returns pins and omitted."""
    return _validate(doc, KINDS)


def check_repository_pins(doc):
    """The repository file: the three externals (the current file, L11b-2r), or (schema 2) the
    two media tools plus the speech pair omitted. speech_worker in artifacts is rejected even
    when well formed (L11c-2a ruling (b) of 12-15). Returns pins and omitted."""
    return _validate(doc, EXTERNAL_KINDS)


def validate_pins(doc):
    """`check_release_pins`, pins only (in KINDS order)."""
    return check_release_pins(doc)['pins']


def validate_external_pins(doc):
    """`check_repository_pins`, pins only (in KINDS order)."""
    return check_repository_pins(doc)['pins']


def read_pins_doc(path):
    path = Path(path)
    try:
        if path.stat().st_size > MAX_PINS_BYTES:
            raise ValueError(f'{path} is larger than 1 MiB')
        text = path.read_text(encoding='utf-8-sig')
    except OSError as error:
        raise ValueError(f'{path} is missing or unreadable ({error}); L11b-2 writes it') from error

    def unique(pairs):
        keys = [key for key, _ in pairs]
        if len(keys) != len(set(keys)):
            raise ValueError(f'duplicate key in {path}')
        return dict(pairs)

    def constant(name):
        raise ValueError(f'{name} is not valid JSON')

    try:
        return json.loads(text, object_pairs_hook=unique, parse_constant=constant)
    except json.JSONDecodeError as error:
        raise ValueError(f'{path} is not valid JSON ({error})') from error


def load_pins(path):
    return validate_pins(read_pins_doc(path))


def load_external_pins(path):
    return validate_external_pins(read_pins_doc(path))


def file_state(path):
    """Existence, size and SHA-256 of a file (all None-valued when it does not exist)."""
    path = Path(path)
    if not path.is_file():
        return {'exists': os.path.lexists(path), 'bytes': None, 'sha256': None}
    return {'exists': True, 'bytes': path.stat().st_size, 'sha256': digest(path).upper()}


def pins_match(reported, pins):
    if not isinstance(reported, list) or len(reported) != len(pins):
        return False
    for item, pin in zip(reported, pins):
        if not isinstance(item, dict) or set(item) != {'kind', 'bytes', 'sha256'}:
            return False
        if type(item['bytes']) is not int or item['kind'] != pin['kind'] \
                or item['bytes'] != pin['bytes'] or item['sha256'] != pin['sha256']:
            return False
    return True


def release_report(stdout, pins, omitted=()):
    """`omitted`: the pin file's omitted entries; the self-test must list exactly their kind and
    reason, in order (an empty list when nothing is omitted)."""
    try:
        records = [json.loads(line) for line in stdout.splitlines() if line.strip()]
    except json.JSONDecodeError as error:
        raise ValueError('Self-test output is not JSON') from error
    if len(records) != 1 or not isinstance(records[0], dict):
        raise ValueError('Self-test must output exactly one JSON object')
    report = records[0]
    for key in ('ok', 'temporary_root_removed'):
        if report.get(key) is not True:
            raise ValueError(f'Self-test {key} is not true: {report}')
    if report.get('release_tier') != TIER:
        raise ValueError(f'Self-test tier is {report.get("release_tier")!r}, expected {TIER}')
    checks = report.get('checks')
    if not isinstance(checks, dict) or not checks:
        raise ValueError('Self-test has no checks')
    missing = [key for key in RELEASE_CHECKS if checks.get(key) is not True]
    if missing:
        raise ValueError(f'Packaged self-test requires every release check to be true: {missing}')
    others = sorted(key for key, value in checks.items() if value is not True)
    if others:
        raise ValueError(f'Self-test checks are not true: {others}')
    if not pins_match(report.get('resource_pins'), pins):
        raise ValueError('Self-test resource_pins differ from release-pins.json')
    expected = [{'kind': entry['kind'], 'reason': entry['reason']} for entry in omitted]
    if report.get('omitted') != expected:
        raise ValueError(f'Self-test omitted {report.get("omitted")!r} differs from '
                         f'release-pins.json {expected!r}')
    return report


def isolated_environment(base, system_root):
    """E6: the self-test child gets only these variables; nothing from the build shell."""
    system_root = str(system_root).rstrip('\\')
    env = {'SystemRoot': system_root, 'WINDIR': system_root, 'PATH': system_root + '\\System32'}
    for key, name in (('TEMP', 'tmp'), ('LOCALAPPDATA', 'local'), ('APPDATA', 'roaming'),
                      ('USERPROFILE', 'profile')):
        folder = Path(base) / name
        folder.mkdir(parents=True, exist_ok=True)
        env[key] = str(folder)
    env['TMP'] = env['TEMP']
    return env


def _e3_regexes(name):
    if name == 'R17*_':
        return {'utf-8': re.compile(rb'R17[A-Za-z0-9]*_'),
                'utf-16-le': re.compile(rb'R\x001\x007\x00(?:[A-Za-z0-9]\x00)*_\x00')}
    return {encoding: re.compile(re.escape(name.encode(encoding)))
            for encoding in ('utf-8', 'utf-16-le')}


def e3_hits(blob, registered):
    """(pattern, encoding, count, first offset) for every unregistered E3 pattern found."""
    hits = []
    for name in E3_PATTERNS:
        if name in registered:
            continue
        for encoding, regex in _e3_regexes(name).items():
            offsets = [match.start() for match in regex.finditer(blob)]
            if offsets:
                hits.append((name, encoding, len(offsets), offsets[0]))
    return hits


def feature_graph_clean(tree):
    """E1: neither forbidden feature name appears in the release feature graph."""
    return not any(feature in tree for feature in FORBIDDEN_FEATURES)


def release_pins_enabled(inverted_tree):
    """E1 positive half: `cargo tree -i aixkom-self-test` shows release-bundle enabling release-pins."""
    return 'aixkom-self-test feature "release-pins"' in inverted_tree


def _read_json(path, what, limit=4 * MAX_PINS_BYTES):
    """Strict UTF-8 JSON (duplicate keys, NaN and Infinity refused); ValueError on any problem."""
    path = Path(path)
    try:
        if path.stat().st_size > limit:
            raise ValueError(f'{what} {path} is larger than {limit} bytes')
        text = path.read_text(encoding='utf-8-sig')
    except OSError as error:
        raise ValueError(f'{what} {path} is missing or unreadable ({error})') from error

    def unique(pairs):
        keys = [key for key, _ in pairs]
        if len(keys) != len(set(keys)):
            raise ValueError(f'duplicate key in {what} {path}')
        return dict(pairs)

    def constant(name):
        raise ValueError(f'{name} is not valid JSON')

    try:
        return json.loads(text, object_pairs_hook=unique, parse_constant=constant)
    except json.JSONDecodeError as error:
        raise ValueError(f'{what} {path} is not valid JSON ({error})') from error


def license_manifest(root):
    """Every licence file that goes into the ZIP (L11c-2b2): LICENSE_FILES, licenses/rust/INDEX.json
    and each per-crate file the index lists. The index must have been generated for this
    Cargo.lock and every listed file must have its recorded size and SHA-256; all of LICENSE_FILES
    must exist. Returns the sorted install-relative paths."""
    root = Path(root)
    index = _read_json(root / RUST_LICENSE_INDEX, 'Rust licence index')
    if not isinstance(index, dict) or not isinstance(index.get('packages'), list) \
            or not index['packages']:
        raise ValueError(f'{RUST_LICENSE_INDEX} must be an object with a non-empty packages array')
    lock = digest(root / 'Cargo.lock').upper()
    recorded = index.get('cargo_lock_sha256')
    if not isinstance(recorded, str) or recorded.upper() != lock:
        raise ValueError(f'{RUST_LICENSE_INDEX} was generated for Cargo.lock {recorded!r}, not '
                         f'{lock}; rerun migration/l11b/collect_rust_licenses.py')
    rust, problems = [], []
    for package in index['packages']:
        files = package.get('files') if isinstance(package, dict) else None
        if not isinstance(files, list):
            problems.append(f'{RUST_LICENSE_INDEX}: a package entry has no files array')
            continue
        for entry in files:
            if not isinstance(entry, dict):
                problems.append(f'{RUST_LICENSE_INDEX}: a file entry is not an object')
                continue
            relative = f"licenses/rust/{package.get('directory')}/{entry.get('name')}"
            try:
                check_path(relative)
            except ValueError as error:
                problems.append(str(error))
                continue
            path = root / relative
            if not path.is_file():
                problems.append(f'{relative} is missing')
            elif path.stat().st_size != entry.get('bytes') \
                    or digest(path) != str(entry.get('sha256', '')).lower():
                problems.append(f'{relative}: size or SHA-256 differs from {RUST_LICENSE_INDEX}')
            else:
                rust.append(relative)
    missing = [name for name in LICENSE_FILES if not (root / name).is_file()]
    if missing:
        problems.append(f'license manifest files missing: {missing}')
    if problems:
        more = f' (+{len(problems) - 20} more)' if len(problems) > 20 else ''
        raise ValueError('licence manifest rejected: ' + '; '.join(problems[:20]) + more)
    manifest = [*LICENSE_FILES, RUST_LICENSE_INDEX, *rust]
    folded = [name.casefold() for name in manifest]
    if len(set(folded)) != len(folded):
        raise ValueError('licence manifest has duplicate paths (ignoring case)')
    return sorted(manifest)


def copy_licenses(root, folder):
    """Copies the licence manifest of `root` (the HEAD copy) into `folder`; returns the manifest."""
    manifest = license_manifest(root)
    for name in manifest:
        destination = folder / name
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(root / name, destination)
    return manifest


def require_notice(root):
    """The Rust NOTICE of `root` (the HEAD copy); refused with the stable code NOTICE_MISSING when
    it is absent, not a regular file or empty. The root THIRD_PARTY_NOTICES.txt is never a fallback."""
    source = Path(root) / NOTICE_RELATIVE
    if not source.is_file() or source.stat().st_size == 0:
        raise ValueError(f'{NOTICE_MISSING}: {NOTICE_RELATIVE} is missing or empty in the HEAD copy')
    return source


def copy_notice(root, folder):
    """Copies the Rust NOTICE of `root` to the package's top-level THIRD_PARTY_NOTICES.txt."""
    source = require_notice(root)
    destination = Path(folder) / NOTICE_PACKAGED
    shutil.copy2(source, destination)
    return destination


def check_license_tree(folder, manifest):
    """licenses/ in the package holds exactly the manifest."""
    base = Path(folder)
    found = {p.relative_to(base).as_posix() for p in (base / 'licenses').rglob('*') if p.is_file()}
    if found != set(manifest):
        raise ValueError(f'licenses/ in the package differs from the licence manifest: unexpected '
                         f'{sorted(found - set(manifest))[:20]}, missing '
                         f'{sorted(set(manifest) - found)[:20]}')


# --- L11c-2b2: allowlist.json (DESIGN §4; migration/l11c-2b2/README.md §4) --------------------
ALLOWLIST_KEYS = ('schema', 'description', 'allow', 'deny')
ALLOW_KEYS = ('pattern', 'note')
DENY_KEYS = ('pattern', 'reason', 'except')
PATTERN_BAD = set('<>:"|\\') | {chr(code) for code in range(32)}


def glob_regex(pattern):
    """`*` = within one segment, `**/` = any number of whole segments, a trailing `**` = anything
    below, `?` = one character inside a segment; everything else is literal; case-insensitive."""
    out, index = [], 0
    while index < len(pattern):
        if pattern.startswith('**/', index):
            out.append('(?:[^/]+/)*')
            index += 3
        elif pattern.startswith('**', index):
            out.append('.*')
            index += 2
        elif pattern[index] == '*':
            out.append('[^/]*')
            index += 1
        elif pattern[index] == '?':
            out.append('[^/]')
            index += 1
        else:
            out.append(re.escape(pattern[index]))
            index += 1
    return re.compile(''.join(out), re.IGNORECASE | re.DOTALL)


def _pattern(item, label):
    pattern = item.get('pattern')
    if not isinstance(pattern, str) or not pattern.strip() or pattern.startswith('/') \
            or any(char in PATTERN_BAD for char in pattern):
        raise ValueError(f'{label}.pattern must be a non-empty relative /-pattern: {pattern!r}')
    if any(part in ('', '.', '..') for part in pattern.split('/')):
        raise ValueError(f'{label}.pattern has an empty, . or .. segment: {pattern!r}')
    return pattern, glob_regex(pattern)


def check_allowlist_rules(doc):
    """Validates the allowlist document; returns {'allow': [(pattern, regex)], 'deny':
    [(pattern, regex, reason, casefolded except paths)]}."""
    if not isinstance(doc, dict) or set(doc) != set(ALLOWLIST_KEYS):
        raise ValueError(f'allowlist top level must have exactly {list(ALLOWLIST_KEYS)}')
    if type(doc['schema']) is not int or doc['schema'] != 1:
        raise ValueError('allowlist schema must be 1')
    if not isinstance(doc['description'], str):
        raise ValueError('allowlist description must be a string')
    for key in ('allow', 'deny'):
        if not isinstance(doc[key], list) or not doc[key]:
            raise ValueError(f'allowlist {key} must be a non-empty array')
    allow, seen = [], set()
    for index, item in enumerate(doc['allow']):
        label = f'allow[{index}]'
        if not isinstance(item, dict) or 'pattern' not in item or not set(item) <= set(ALLOW_KEYS):
            raise ValueError(f'{label} must be an object with pattern and optional note only')
        if 'note' in item and not isinstance(item['note'], str):
            raise ValueError(f'{label}.note must be a string')
        pattern, regex = _pattern(item, label)
        if pattern.casefold() in seen:
            raise ValueError(f'{label}.pattern is duplicated: {pattern}')
        seen.add(pattern.casefold())
        allow.append((pattern, regex))
    deny, seen = [], set()
    for index, item in enumerate(doc['deny']):
        label = f'deny[{index}]'
        if not isinstance(item, dict) or not {'pattern', 'reason'} <= set(item) \
                or not set(item) <= set(DENY_KEYS):
            raise ValueError(f'{label} must be an object with pattern, reason and optional except')
        pattern, regex = _pattern(item, label)
        if pattern.casefold() in seen:
            raise ValueError(f'{label}.pattern is duplicated: {pattern}')
        seen.add(pattern.casefold())
        if not isinstance(item['reason'], str) or not item['reason'].strip():
            raise ValueError(f'{label}.reason must be a non-empty string')
        exceptions = item.get('except', [])
        if not isinstance(exceptions, list):
            raise ValueError(f'{label}.except must be an array of paths')
        for path in exceptions:
            check_path(path)
            if not regex.fullmatch(path):
                raise ValueError(f'{label}.except {path} is not matched by its own pattern')
            if not any(allowed.fullmatch(path) for _, allowed in allow):
                raise ValueError(f'{label}.except {path} is not in the allowlist')
        deny.append((pattern, regex, item['reason'], {path.casefold() for path in exceptions}))
    return {'allow': allow, 'deny': deny}


def load_allowlist(path):
    return check_allowlist_rules(_read_json(path, 'allowlist'))


def check_package_paths(paths, rules):
    """Every install-relative path against the rules: a blacklist hit (not excepted) or no
    whitelist hit rejects it. All offenders are listed in one ValueError; on success returns the
    path count and the hits per whitelist pattern."""
    problems = []
    hits = {pattern: 0 for pattern, _ in rules['allow']}
    for path in sorted(paths):
        try:
            check_path(path)
        except ValueError as error:
            problems.append(f'{path!r}: {error}')
            continue
        folded = path.casefold()
        denied = next((rule for rule in rules['deny']
                       if rule[1].fullmatch(path) and folded not in rule[3]), None)
        if denied is not None:
            problems.append(f'{path}: blacklisted by {denied[0]} ({denied[2]})')
            continue
        allowed = next((pattern for pattern, regex in rules['allow'] if regex.fullmatch(path)), None)
        if allowed is None:
            problems.append(f'{path}: not in the allowlist')
            continue
        hits[allowed] += 1
    if problems:
        raise ValueError(f'package paths rejected by {ALLOWLIST_RELATIVE} ({len(problems)}):\n'
                         + '\n'.join(problems[:200]))
    return {'paths': len(paths), 'deny_hits': 0, 'allow_hits': hits}


def check_zip_names(archive_path, top, expected):
    """The ZIP central directory holds exactly <top>/<each inventory path> and <top>/SHA256.json."""
    with ZipFile(archive_path) as zipped:
        names = zipped.namelist()
    wanted = {f'{top}/{name}' for name in expected} | {f'{top}/SHA256.json'}
    if len(names) != len(set(names)) or set(names) != wanted:
        raise ValueError(f'ZIP central directory differs from the assembled tree: unexpected '
                         f'{sorted(set(names) - wanted)[:20]}, missing {sorted(wanted - set(names))[:20]}, '
                         f'{len(names) - len(set(names))} duplicate')


def remove_tree(path, attempts=20, delay=0.5):
    """The self-tested EXE can stay locked for a moment after exit (seen in L11a, cleared in
    about 3 s with no process left); retry for a bounded time, then fail loudly."""
    for attempt in range(attempts):
        try:
            shutil.rmtree(path)
            return
        except FileNotFoundError:
            return
        except PermissionError:
            if attempt == attempts - 1:
                raise
            time.sleep(delay)


def verify_artifact(path, pin):
    if not path.is_file() or path.stat().st_size != pin['bytes'] or digest(path).upper() != pin['sha256']:
        raise ValueError(f'{pin["kind"]} at {path} does not match its pin')


def _is_link(entry):
    info = entry.stat(follow_symlinks=False)
    reparse = getattr(stat_module, 'FILE_ATTRIBUTE_REPARSE_POINT', 0x400)
    return entry.is_symlink() or bool(getattr(info, 'st_file_attributes', 0) & reparse)


def runtime_entries(source):
    """Sorted (relative /-path, is_dir) of everything under `source`, without following links; a
    link or junction anywhere is refused."""
    source = Path(source)
    if not source.is_dir():
        raise ValueError(f'--liveclip-runtime {source} is not a directory')
    entries, pending = [], [(source, '')]
    while pending:
        folder, prefix = pending.pop()
        with os.scandir(folder) as listing:
            for entry in listing:
                relative = prefix + entry.name
                if _is_link(entry):
                    raise ValueError(f'--liveclip-runtime contains a link or junction: {relative}')
                is_dir = entry.is_dir(follow_symlinks=False)
                entries.append((relative, is_dir))
                if is_dir:
                    pending.append((Path(entry.path), relative + '/'))
    return sorted(entries)


def _liveclip_relative(pin):
    return PurePosixPath(pin['path']).relative_to('runtime/liveclip')


def check_omitted_runtime(source, pins):
    """Omitted form (L11b-2): --liveclip-runtime holds exactly the pinned media tools (and their
    `bin/` folder). A worker, anything under or named `models`, or any other entry is refused."""
    files = {_liveclip_relative(pin).as_posix().casefold() for pin in pins}
    folders = {parent.as_posix().casefold() for pin in pins
               for parent in _liveclip_relative(pin).parents if parent.as_posix() != '.'}
    worker = PurePosixPath(WORKER_PATH).relative_to('runtime/liveclip').as_posix().casefold()
    for relative, is_dir in runtime_entries(source):
        folded = relative.casefold()
        if folded == worker:
            raise ValueError(
                f'{relative} exists in --liveclip-runtime: speech_worker is omitted '
                f'(release-pins.json schema 2), so no worker may be packaged')
        if folded == 'models' or folded.startswith('models/'):
            raise ValueError(
                f'{relative} exists in --liveclip-runtime: speech_model is omitted '
                f'(release-pins.json schema 2), so models/ must not exist')
        if (is_dir and folded not in folders) or (not is_dir and folded not in files):
            raise ValueError(
                f'{relative} is not allowed in --liveclip-runtime: with the speech pair omitted it '
                f'holds only {sorted(files)}')


def check_liveclip_runtime(source, pins, omitted=()):
    """--liveclip-runtime supplies only the externals; each is checked against its pin. Three-
    external form (L11c-2a): a worker in it is refused so an old build can never be packaged.
    Omitted form (L11b-2): see `check_omitted_runtime`."""
    if omitted:
        check_omitted_runtime(source, pins)
        for pin in pins:
            verify_artifact(Path(source) / _liveclip_relative(pin), pin)
        return
    stray = Path(source) / PurePosixPath(WORKER_PATH).relative_to('runtime/liveclip')
    if os.path.lexists(stray):
        raise ValueError(
            f'{stray} exists: --liveclip-runtime must hold only the external artifacts; '
            f'runtime/liveclip/bin/liveclip-asr-worker.exe is built by this packaging run')
    for pin in pins:
        if pin['kind'] == WORKER_KIND:
            raise ValueError('the worker is copied from this build, not from --liveclip-runtime')
        verify_artifact(Path(source) / PurePosixPath(pin['path']).relative_to('runtime/liveclip'), pin)


def check_liveclip_tree(folder, pins):
    """ZIP whitelist: runtime/liveclip in the package holds exactly the pinned files and their
    parent folders (with the speech pair omitted: bin/ffmpeg.exe and bin/ffprobe.exe only)."""
    base = Path(folder) / 'runtime/liveclip'
    expected = set()
    for pin in pins:
        relative = _liveclip_relative(pin)
        expected.add((relative.as_posix(), False))
        expected.update((parent.as_posix(), True) for parent in relative.parents
                        if parent.as_posix() != '.')
    found = set(runtime_entries(base))
    if found != expected:
        raise ValueError(f'runtime/liveclip in the package differs from the pins: unexpected '
                         f'{sorted(found - expected)}, missing {sorted(expected - found)}')


def copy_liveclip(pins, source, folder, omitted=()):
    """Copies exactly the pinned external artifacts from a runtime/liveclip source tree."""
    check_liveclip_runtime(source, pins, omitted)
    for pin in pins:
        relative = PurePosixPath(pin['path']).relative_to('runtime/liveclip')
        origin = source / relative
        verify_artifact(origin, pin)
        destination = folder / pin['path']
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(origin, destination)
        verify_artifact(destination, pin)


# --- L11c-1: release worker build (DESIGN §7, §9 item 5; migration/l11c-1/README.md) ---------
# The worker's build.rs stages CMake in temp_dir()/lc-<16 hex of OUT_DIR>. RC2136 hits the nested
# MSVC manifest probe: about 220 B passed, 238 B failed (migration/r04/RC2136.md:3). The nesting
# below TEMP was measured from CMakeConfigureLog.yaml of from-scratch builds
# (migration/l11c-1/measure_nested.py): the deepest path is the TryCompile C++ ABI object, 122 B
# below TEMP, before and after the /MT change, debug and release.
WORKER_PACKAGE = 'liveclip-asr-worker'
WORKER_KIND = 'speech_worker'
WORKER_PATH = 'runtime/liveclip/bin/liveclip-asr-worker.exe'
WORKER_MANIFEST = 'crates/liveclip-asr-worker/native/MANIFEST.sha256'
RC2136_PASS_BYTES = 220
WORKER_NESTED_BYTES = 122
WORKER_PATH_MARGIN_BYTES = 20
WORKER_PATH_BUDGET_BYTES = RC2136_PASS_BYTES - WORKER_PATH_MARGIN_BYTES
STAGING_NAME = re.compile(r'lc-[0-9a-f]{16}')
COMMIT = re.compile(r'[0-9a-f]{7,40}')


def worker_temp(profile_root, target):
    """Short ASCII TEMP for the worker build only: <profile>\\.aixb\\<8 hex of the target path>."""
    tag = hashlib.sha256(str(Path(target)).encode('utf-8')).hexdigest()[:8]
    return Path(profile_root) / '.aixb' / tag


def worker_path_check(temp):
    """Predicted deepest CMake path in bytes; ValueError when it is over budget or not ASCII."""
    text = str(temp)
    if not text.isascii():
        raise ValueError(f'worker build TEMP must be ASCII (RC2136 short path): {text!r}')
    predicted = len(text.encode('utf-8')) + WORKER_NESTED_BYTES
    if predicted > WORKER_PATH_BUDGET_BYTES:
        raise ValueError(
            f'worker build TEMP {text} is {len(text)} bytes; with the measured CMake nesting of '
            f'{WORKER_NESTED_BYTES} bytes its deepest path would be {predicted} bytes, over the '
            f'{WORKER_PATH_BUDGET_BYTES}-byte budget ({RC2136_PASS_BYTES} B known to pass minus '
            f'{WORKER_PATH_MARGIN_BYTES} B margin, migration/r04/RC2136.md). Use a shorter ASCII '
            f'profile root; build.rs is not changed.')
    return predicted


def worker_environment(base, temp, target):
    """A copy of `base` with TEMP/TMP and CARGO_TARGET_DIR set; `base` itself is not modified."""
    env = dict(base)
    env['TEMP'] = env['TMP'] = str(temp)
    env['CARGO_TARGET_DIR'] = str(target)
    return env


def package_name(package_id):
    """Name in a cargo package id, old (`name ver (src)`) or new (`url#name@ver`, `url#ver`)."""
    if '#' not in package_id:
        return package_id.split(' ')[0]
    url, fragment = package_id.rsplit('#', 1)
    return fragment.split('@')[0] if '@' in fragment else url.rstrip('/').rsplit('/', 1)[-1]


def build_script_root(out_dir):
    """The `cargo:root=` (cmake-rs staging) recorded by the build script run that owns `out_dir`."""
    out_dir = Path(out_dir)
    for record in (out_dir.parent / 'run' / 'stdout', out_dir.parent / 'output'):
        if record.is_file():
            roots = [line[len('cargo:root='):].strip()
                     for line in record.read_text(encoding='utf-8', errors='replace').splitlines()
                     if line.startswith('cargo:root=')]
            return [Path(root) for root in roots]
    return []


def owned_staging(out_dirs, temp, before):
    """lc-* directories this build created: recorded by the worker's own build script for its
    OUT_DIR, directly under the private TEMP, named lc-<16 hex>, and absent before the build."""
    owned = []
    for out_dir in out_dirs:
        for root in build_script_root(out_dir):
            if os.path.normcase(str(root.parent)) != os.path.normcase(str(temp)):
                continue
            if STAGING_NAME.fullmatch(root.name) and root.name not in before and root.is_dir():
                owned.append(root)
    return sorted(set(owned))


def worker_pin(exe, commit, root=ROOT):
    """The speech_worker pin in the release-pins.json schema (migration/l11a/README.md §1)."""
    if not isinstance(commit, str) or not COMMIT.fullmatch(commit):
        raise ValueError(f'commit must be a lowercase hex git hash: {commit!r}')
    exe = Path(exe)
    size = exe.stat().st_size
    if size <= 0:
        raise ValueError(f'{exe} is empty')
    manifest = digest(Path(root) / WORKER_MANIFEST).upper()
    return {
        'kind': WORKER_KIND, 'path': WORKER_PATH, 'bytes': size, 'sha256': digest(exe).upper(),
        'origin': 'build',
        'source': f'cargo build --release --offline --locked -p {WORKER_PACKAGE} @ {commit}',
        'approval': f'{commit} + native/MANIFEST.sha256 {manifest}',
    }


def _remove_if_empty(path):
    try:
        path.rmdir()
        return True
    except OSError:
        return False


def build_worker(target, commit, profile_root=None, base_env=None, root=ROOT, runner=run):
    """Release-build the worker into `target` with a short private TEMP; return its pin.

    Only the cargo child gets the short TEMP/TMP. Afterwards only the lc-* staging this build
    created is removed (also on failure), and the private TEMP folders are removed if empty.
    `root` is where cargo runs and whose native/MANIFEST.sha256 the approval names; L11c-2a
    passes the HEAD copy."""
    base_env = os.environ if base_env is None else base_env
    profile_root = profile_root or base_env.get('USERPROFILE')
    if not profile_root:
        raise RuntimeError('USERPROFILE is not set; pass profile_root')
    target = Path(target)
    temp = worker_temp(profile_root, target)
    predicted = worker_path_check(temp)
    created = [folder for folder in (temp.parent, temp) if not folder.exists()]
    temp.mkdir(parents=True, exist_ok=True)
    before = {entry.name for entry in temp.iterdir()}
    command = ['cargo', 'build', '--release', '--offline', '--locked', '-p', WORKER_PACKAGE,
               '--message-format=json-render-diagnostics']
    out_dirs, executables, removed = [], [], []
    try:
        result = runner(command, cwd=root, env=worker_environment(base_env, temp, target),
                        capture_output=True, text=True, encoding='utf-8', check=False)
        for line in (result.stdout or '').splitlines():
            try:
                message = json.loads(line)
            except json.JSONDecodeError:
                continue
            if not isinstance(message, dict) or package_name(message.get('package_id', '')) != WORKER_PACKAGE:
                continue
            if message.get('reason') == 'build-script-executed' and message.get('out_dir'):
                out_dirs.append(message['out_dir'])
            elif message.get('reason') == 'compiler-artifact' and message.get('executable') \
                    and 'bin' in message.get('target', {}).get('kind', []):
                executables.append(Path(message['executable']))
    finally:
        for staging in owned_staging(out_dirs, temp, before):
            remove_tree(staging)
            if staging.exists():
                raise ValueError(f'worker CMake staging was not removed: {staging}')
            removed.append(str(staging))
        left = sorted(entry.name for entry in temp.iterdir()) if temp.exists() else []
        for folder in reversed(created):
            _remove_if_empty(folder)
    if result.returncode != 0:
        tail = (result.stderr or '')[-4000:]
        hint = ' (RC2136: see migration/r04/RC2136.md)' if 'RC2136' in tail else ''
        raise ValueError(f'worker build failed with exit code {result.returncode}{hint}:\n{tail}')
    if len(executables) != 1 or not executables[0].is_file():
        raise ValueError(f'expected one worker executable, cargo reported {executables}')
    return {'pin': worker_pin(executables[0], commit, root), 'executable': str(executables[0]),
            'temp': str(temp), 'predicted_path_bytes': predicted,
            'budget_bytes': WORKER_PATH_BUDGET_BYTES, 'removed_staging': removed,
            'left_in_temp': left}


# --- L11c-2a: HEAD copy, worker pin appended in the copy only (migration/l11c-2/README.md) ----
# 12-16 ruling (a): the copy root is %USERPROFILE%\.aixc\<8 hex of repository root + HEAD>; the
# volume holding it must have at least MIN_FREE_BYTES free before the export (HEAD is about
# 104 MiB; the from-scratch release target in the copy takes most of the rest).
GIB = 1 << 30
MIN_FREE_BYTES = 4 * GIB
FULL_COMMIT = re.compile(r'[0-9a-f]{40}')
EXPORT_TIMEOUT = 600
PARTIAL = 'AIXKOMToolboxRust-Windows-x64.partial'
ARCHIVE = 'AIXKOMToolboxRust-Windows-x64.zip'
# Outputs of an earlier run, removed when a new run starts so none of them can be mistaken for it.
STALE_OUTPUTS = (ARCHIVE, PARTIAL, 'release-report.json', 'release-attempt.json',
                 'SHA256SUMS.txt', 'self-test.json', 'self-test-stdout.txt', 'self-test-stderr.txt')
# Windows device names and characters that cannot be (or alias when) extracted.
RESERVED_NAME = re.compile(r'(con|prn|aux|nul|com[0-9]|lpt[0-9])(\..*)?', re.IGNORECASE)
BAD_NAME_CHARS = set('<>:"|?*\\')


def copy_root_for(profile_root, root, commit):
    """<profile>\\.aixc\\<first 8 hex of SHA-256 of the repository root and HEAD>."""
    tag = hashlib.sha256(f'{Path(root)}\n{commit}'.encode('utf-8')).hexdigest()[:8]
    return Path(profile_root) / '.aixc' / tag


def space_preflight(target, usage=shutil.disk_usage):
    """Free space of the volume that will hold `target` (probed at its nearest existing ancestor);
    ValueError below MIN_FREE_BYTES."""
    probe = Path(target)
    while not probe.exists():
        if probe.parent == probe:
            raise ValueError(f'no existing ancestor of {target} to probe for free space')
        probe = probe.parent
    free = int(usage(str(probe)).free)
    result = {'target': str(target), 'probed': str(probe), 'free_bytes': free,
              'required_bytes': MIN_FREE_BYTES}
    if free < MIN_FREE_BYTES:
        raise ValueError(
            f'only {free / GIB:.2f} GiB free on the volume of {probe}; the HEAD copy and its release '
            f'target need at least {MIN_FREE_BYTES // GIB} GiB (MIN_FREE_BYTES). Free space on that '
            f'volume or use a USERPROFILE on another one; nothing was exported.')
    return result


def check_member_name(name):
    """A tar member must be a plain relative /-path that stays under the copy root on Windows."""
    if not isinstance(name, str) or not name or name.startswith('/'):
        raise ValueError(f'tar member must be a relative path: {name!r}')
    for part in name.split('/'):
        if part in ('', '.', '..'):
            raise ValueError(f'tar member has an empty, . or .. segment: {name!r}')
        if any(char in BAD_NAME_CHARS or ord(char) < 32 for char in part):
            raise ValueError(f'tar member has a drive, backslash or reserved character: {name!r}')
        if part.endswith(('.', ' ')) or RESERVED_NAME.fullmatch(part):
            raise ValueError(f'tar member name is not representable on Windows: {name!r}')


def extract_tar(stream, dest):
    """Extract a `git archive --format=tar` stream into the existing directory `dest`.

    Only regular files and directories are accepted; absolute, drive, `..`, `.`, empty-segment
    and backslash names, links, devices and case-insensitive duplicates raise ValueError before
    anything is written for them. Returns counts and the pax global `comment` (the commit)."""
    dest = Path(dest)
    base = os.path.normcase(os.path.abspath(dest))
    seen, files, directories, size = set(), 0, 0, 0
    try:
        with tarfile.open(fileobj=stream, mode='r|') as tar:
            for member in tar:
                check_member_name(member.name)
                key = member.name.casefold()
                if key in seen:
                    raise ValueError(f'tar member is duplicated (ignoring case): {member.name!r}')
                seen.add(key)
                target = dest.joinpath(*member.name.split('/'))
                full = os.path.normcase(os.path.abspath(target))
                if not full.startswith(base + os.sep):
                    raise ValueError(f'tar member escapes the copy root: {member.name!r}')
                if member.isdir():
                    target.mkdir(parents=True, exist_ok=True)
                    directories += 1
                elif member.isreg():
                    target.parent.mkdir(parents=True, exist_ok=True)
                    with tar.extractfile(member) as source, open(target, 'xb') as output:
                        shutil.copyfileobj(source, output, 1 << 20)
                    if target.stat().st_size != member.size:
                        raise ValueError(f'tar member was truncated: {member.name!r}')
                    files += 1
                    size += member.size
                else:
                    raise ValueError(f'tar member is not a regular file or directory '
                                     f'(type {member.type!r}): {member.name!r}')
            comment = tar.pax_headers.get('comment')
    except tarfile.TarError as error:
        raise ValueError(f'HEAD export is not a readable tar stream ({error})') from error
    return {'files': files, 'directories': directories, 'bytes': size, 'comment': comment}


# git's boolean spellings (case-insensitive); a key written without a value is also true.
AUTOCRLF_TRUE = ('true', 'yes', 'on', '1', '')
AUTOCRLF_ALLOWED = ('false', 'no', 'off', '0', 'input')


def autocrlf_preflight(git, root, runner=run):
    """12-16 ruling (b): refuse an autocrlf=true checkout before anything is exported. Its
    working Cargo.lock is CRLF while HEAD holds LF bytes, so the lock check after the export
    (kept as a second line) could only fail. Uses the caller's git against the repository, so
    system, global and local config all count. Returns the value, or None when it is not set."""
    result = runner([str(git), '-C', str(root), 'config', '--get', 'core.autocrlf'],
                    capture_output=True, text=True, encoding='utf-8', check=False)
    if result.returncode == 1:  # git config --get: the key is not set
        return None
    if result.returncode != 0:
        detail = (result.stderr or '').strip()[:500]
        raise ValueError(f'git config --get core.autocrlf failed with exit code '
                         f'{result.returncode}: {detail}')
    value = (result.stdout or '').strip()
    folded = value.lower()
    if folded in AUTOCRLF_ALLOWED:
        return value
    if folded in AUTOCRLF_TRUE:
        raise ValueError(
            f'core.autocrlf is {value!r} for this checkout. Package from a checkout with '
            f'core.autocrlf=false: with true the working Cargo.lock is CRLF and differs byte for '
            f'byte from HEAD, so the Cargo.lock check after the export would fail. Nothing was '
            f'exported. A new clone can use `git clone -c core.autocrlf=false ...`.')
    raise ValueError(f'core.autocrlf is {value!r}, which is not a value git accepts '
                     f'(expected false, input or true); fix the git config first')


EOL_HINT = ('; the copy holds the committed bytes, so a checkout made with core.autocrlf=true '
            '(CRLF working files with a clean git status) is rejected here. Package from a '
            'checkout with core.autocrlf=false.')


def export_head(git, root, copy, commit, popen=subprocess.Popen):
    """`git archive --format=tar HEAD` streamed into `copy`; nothing is registered in .git. The
    pax comment must be the commit recorded before the export (HEAD did not move).

    git archive applies core.autocrlf like a checkout does; it is forced off for this command
    (no config is written) so the copy holds the committed blob bytes. The repository has no
    text/eol attributes, so this is the only conversion that applies."""
    command = [str(git), '-C', str(root), '-c', 'core.autocrlf=false', 'archive', '--format=tar',
               'HEAD']
    process = popen(command, stdout=subprocess.PIPE, creationflags=FLAGS)
    try:
        stats = extract_tar(process.stdout, copy)
        while process.stdout.read(1 << 16):  # end-of-archive padding, so git is never cut off
            pass
    except BaseException:
        process.kill()
        process.wait(timeout=60)
        raise
    finally:
        process.stdout.close()
    code = process.wait(timeout=EXPORT_TIMEOUT)
    if code != 0:
        raise ValueError(f'git archive HEAD failed with exit code {code}')
    if stats['comment'] != commit:
        raise ValueError(f'git archive HEAD exported commit {stats["comment"]!r}, expected {commit}')
    return stats


def copy_environment(base, root, copy):
    """Environment for every cargo call in the copy: CARGO_TARGET_DIR is the copy's target (an
    inherited override is never trusted) and any single-path variable pointing into the repository
    (env.ps1's CMAKE_TOOLCHAIN_FILE) is pointed at the same file in the copy. `base` is unchanged."""
    env = dict(base)
    env.pop('AIXKOM_ENV_AUTO_TARGET_DIR', None)  # env.ps1 bookkeeping for the repository target
    prefix = os.path.normcase(os.path.normpath(str(root)))
    remapped = []
    for key, value in sorted(env.items()):
        if key == 'CARGO_TARGET_DIR' or not value or os.pathsep in value:
            continue
        normal = os.path.normpath(value)
        if not os.path.isabs(normal):
            continue
        folded = os.path.normcase(normal)
        if folded != prefix and not folded.startswith(prefix + os.sep):
            continue
        moved = Path(copy).joinpath(normal[len(prefix):].lstrip('\\/'))
        if not moved.exists():
            raise ValueError(f'{key}={value} points into the repository at a path that is not in '
                             f'HEAD; packaging builds only from the HEAD copy')
        env[key] = str(moved)
        remapped.append(key)
    env['CARGO_TARGET_DIR'] = str(Path(copy) / 'target')
    return env, remapped


def tree_bytes(folder):
    total = 0
    for parent, _, names in os.walk(folder):
        for name in names:
            try:
                total += os.lstat(os.path.join(parent, name)).st_size
            except OSError:
                pass
    return total


def clear_outputs(out):
    out.mkdir(parents=True, exist_ok=True)
    for name in STALE_OUTPUTS:
        (out / name).unlink(missing_ok=True)


def _lap(timings, key, started):
    timings[key] = round(time.monotonic() - started, 1)


def env_value(env, name):
    """Case-insensitive lookup: on Windows dict(os.environ) keeps only upper-case keys
    (SYSTEMROOT), while callers may pass the documented spelling (SystemRoot)."""
    if name in env:
        return env[name]
    folded = name.upper()
    return next((value for key, value in env.items() if key.upper() == folded), None)


def package(root, git, lightcraft, liveclip_runtime, profile_root=None, base_env=None,
            system_root=None, runner=run, popen=subprocess.Popen, disk_usage=shutil.disk_usage,
            lightcraft_pin=PIN):
    """The L11c-2a packaging flow. Returns the release report (also written to
    <root>/migration/l11/out/release-report.json); on failure after the copy exists writes
    release-attempt.json instead. The repository's release-pins.json is never written."""
    started = time.monotonic()
    root, git = Path(root), Path(git)
    base_env = dict(os.environ if base_env is None else base_env)
    profile_root = profile_root or env_value(base_env, 'USERPROFILE')
    if not profile_root:
        raise RuntimeError('USERPROFILE is not set; pass profile_root')
    profile_root = Path(profile_root)
    system_root = system_root or env_value(base_env, 'SystemRoot')
    if not system_root:
        raise RuntimeError('SystemRoot is not set')
    if not git.is_file():
        raise ValueError(f'--git {git} is not a file')
    out = root / OUT_RELATIVE
    pins_file = root / PINS_RELATIVE
    git_text = str(git)

    # The copy holds only HEAD, so a dirty tree would make the package differ from the worktree.
    # Only the packaging output (not ignored by .gitignore, never an input) is excluded.
    status = runner([git_text, '-C', str(root), 'status', '--porcelain', '--', '.',
                     f':(exclude){OUT_RELATIVE}'],
                    capture_output=True, text=True, encoding='utf-8')
    if status.stdout.strip():
        raise ValueError(f'working tree is not clean; commit or remove these first:\n'
                         f'{status.stdout[:2000]}')
    # Before the space preflight and git archive; the forced -c core.autocrlf=false on the export
    # and the Cargo.lock check stay as the second line.
    autocrlf = autocrlf_preflight(git, root, runner)
    commit = runner([git_text, '-C', str(root), 'rev-parse', '--verify', 'HEAD^{commit}'],
                    capture_output=True, text=True, encoding='utf-8').stdout.strip()
    if not FULL_COMMIT.fullmatch(commit):
        raise ValueError(f'git rev-parse HEAD returned {commit!r}, not a full lowercase hash')
    clear_outputs(out)

    repository_pins = file_state(pins_file)
    repository = check_repository_pins(read_pins_doc(pins_file))
    externals, omitted = repository['pins'], repository['omitted']
    lightcraft = Path(lightcraft).resolve()
    if digest(lightcraft / 'lightcraft-cli.exe') != lightcraft_pin:
        raise ValueError('LightCraft CLI differs from build_release.py pin')
    runtime = Path(liveclip_runtime).resolve()
    check_liveclip_runtime(runtime, externals, omitted)
    copy = copy_root_for(profile_root, root, commit)
    if not str(copy).isascii():
        raise ValueError(f'copy root must be a short ASCII path: {copy}')
    if os.path.lexists(copy):
        raise ValueError(f'copy root {copy} already exists (another run, or left over); it is not '
                         f'touched. Remove it once you know nothing uses it.')
    space = space_preflight(copy, usage=disk_usage)

    aixc_created = not copy.parent.exists()
    copy.mkdir(parents=True)
    target = copy / 'target'
    candidate = out / PARTIAL
    timings = {}
    state = {'commit': commit, 'core_autocrlf': autocrlf, 'copy_root': str(copy),
             'space_preflight': space,
             'repository_pins_before': repository_pins, 'resource_pins': None,
             'omitted': omitted, 'timings_s': timings}
    error = None
    try:
        lap = time.monotonic()
        state['export'] = export_head(git, root, copy, commit, popen)
        _lap(timings, 'export', lap)
        lock, copy_lock = file_state(root / 'Cargo.lock'), file_state(copy / 'Cargo.lock')
        if not copy_lock['exists'] or copy_lock != lock:
            raise ValueError(f'Cargo.lock in the HEAD copy ({copy_lock["sha256"]}) differs from the '
                             f'repository ({lock["sha256"]}){EOL_HINT}')
        state['cargo_lock_sha256'] = lock['sha256']
        copy_pins = copy / PINS_RELATIVE
        if file_state(copy_pins) != repository_pins:
            raise ValueError(f'{PINS_RELATIVE} in the HEAD copy differs from the repository '
                             f'file{EOL_HINT}')
        env, state['environment_remapped'] = copy_environment(base_env, root, copy)
        # L11c-2b2: the rules and the Rust NOTICE come from HEAD like every other input; both are
        # checked before any build (the NOTICE again when it is copied at assembly)
        require_notice(copy)
        rules = load_allowlist(copy / ALLOWLIST_RELATIVE)
        state['allowlist_sha256'] = digest(copy / ALLOWLIST_RELATIVE).upper()

        if omitted:
            # L11b-2: the speech pair is omitted, so no worker is built and nothing is appended;
            # the copy's file stays byte-identical to the repository (checked again after the
            # main build).
            state['worker_build'] = {'skipped': 'speech_worker and speech_model are omitted '
                                                '(release-pins.json schema 2)'}
            checked = check_release_pins(read_pins_doc(copy_pins))
            if checked['omitted'] != omitted:
                raise ValueError(f'omitted in the HEAD copy differs from the repository file')
        else:
            lap = time.monotonic()
            worker = build_worker(target, commit, profile_root=profile_root, base_env=env,
                                  root=copy, runner=runner)
            _lap(timings, 'worker_build', lap)
            state['worker_build'] = {key: value for key, value in worker.items() if key != 'pin'}
            doc = read_pins_doc(copy_pins)
            doc['artifacts'].append(worker['pin'])
            write_json(copy_pins, doc)  # the copy only; build.rs reads this fixed relative path
            checked = check_release_pins(read_pins_doc(copy_pins))
        pins = checked['pins']
        by_kind = {item['kind']: item for item in read_pins_doc(copy_pins)['artifacts']}
        records = [by_kind[pin['kind']] for pin in pins]
        state['resource_pins'] = records

        lap = time.monotonic()
        locked = ['--offline', '--locked']
        in_copy = {'cwd': copy, 'env': env}
        runner(['cargo', 'build', '--release', *locked, '-p', PACKAGE, '--features', FEATURES],
               **in_copy)
        _lap(timings, 'main_build', lap)
        if omitted:
            if file_state(copy_pins) != repository_pins:
                raise ValueError(f'{PINS_RELATIVE} in the HEAD copy changed; with the speech pair '
                                 f'omitted it must stay identical to the repository file')
            state['copy_pins_identical'] = True
        # cargo metadata unifies dev-dependencies across the workspace (src-tauri's dev-dependency
        # enables live-source/loopback-fixture), so it checks only test-doubles, as in R14.
        metadata = json.loads(runner(['cargo', 'metadata', *locked, '--format-version', '1',
                                      '--features', f'{PACKAGE}/{FEATURES}'], capture_output=True,
                                     text=True, encoding='utf-8', **in_copy).stdout)
        if any('test-doubles' in node['features'] for node in metadata['resolve']['nodes']):
            raise ValueError('test-doubles enabled in release dependency graph')
        tree = ['cargo', 'tree', '-e', 'no-dev,features', '-p', PACKAGE, '--features', FEATURES,
                *locked]
        graph = runner(tree, capture_output=True, text=True, encoding='utf-8', **in_copy).stdout
        if not feature_graph_clean(graph):
            raise ValueError('E1: test-doubles or loopback-fixture in the release feature graph')
        inverted = runner([*tree, '-i', 'aixkom-self-test'], capture_output=True, text=True,
                          encoding='utf-8', **in_copy).stdout
        if not release_pins_enabled(inverted):
            raise ValueError('E1: release-bundle did not enable aixkom-self-test/release-pins')
        built = target / 'x86_64-pc-windows-msvc/release' / EXE
        hits = e3_hits(built.read_bytes(), E3_REGISTERED)
        if hits:
            raise ValueError(f'E3: unregistered strings in release EXE: {hits}')

        worker_pin_entry = next((pin for pin in pins if pin['kind'] == WORKER_KIND), None)
        external_pins = [pin for pin in pins if pin['kind'] != WORKER_KIND]
        lap = time.monotonic()
        with tempfile.TemporaryDirectory(prefix='stage-', dir=out) as staged:
            folder = Path(staged) / 'AIXKOMToolboxRust'
            folder.mkdir()
            shutil.copy2(built, folder / EXE)
            shutil.copytree(copy / 'source/ui_dist', folder / 'ui_dist')
            if not (folder / 'ui_dist/index.html').is_file():
                raise ValueError('Missing UI entry')
            shutil.copytree(lightcraft, folder / 'runtime/lightcraft',
                            ignore=shutil.ignore_patterns('*.pdb', '*.log'))
            copy_liveclip(external_pins, runtime, folder, omitted)
            if worker_pin_entry is not None:
                worker_exe = Path(worker['executable'])
                verify_artifact(worker_exe, worker_pin_entry)
                (folder / WORKER_PATH).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(worker_exe, folder / WORKER_PATH)
                verify_artifact(folder / WORKER_PATH, worker_pin_entry)
            check_liveclip_tree(folder, pins)
            licenses = copy_licenses(copy, folder)
            check_license_tree(folder, licenses)
            copy_notice(copy, folder)  # packaging/rust/THIRD_PARTY_NOTICES.txt, not the root file
            shutil.copy2(copy / 'packaging/rust/README.md', folder / 'README.md')
            shutil.copy2(copy / 'Cargo.lock', folder / 'Cargo.lock')
            write_json(folder / 'build-info.json', {
                'profile': 'release', 'features': [FEATURES], 'release_tier': TIER,
                'test_doubles': False, 'lightcraft_sha256': lightcraft_pin, 'commit': commit,
                'resource_pins': records, 'omitted': omitted,
                'webview2': 'system Evergreen prerequisite',
            })
            expected = inventory(folder)
            # L11c-2b2 (DESIGN §4): every path against allowlist.json, before SHA256.json exists
            state['allowlist'] = check_package_paths(expected, rules)
            state['license_files'] = len(licenses)
            write_json(folder / 'SHA256.json', expected)
            _lap(timings, 'assembly', lap)
            lap = time.monotonic()
            with ZipFile(candidate, 'w', ZIP_DEFLATED, compresslevel=5) as zipped:
                for file in sorted(folder.rglob('*')):
                    if file.is_file():
                        zipped.write(file, file.relative_to(folder.parent))
            check_zip_names(candidate, folder.name, expected)
            _lap(timings, 'zip', lap)
            clean = tempfile.mkdtemp(prefix='clean-', dir=out)
            try:
                base = Path(clean)
                with ZipFile(candidate) as zipped:
                    zipped.extractall(base / 'pkg')
                extracted = base / 'pkg' / folder.name
                if inventory(extracted) != expected or \
                        digest(extracted / 'SHA256.json') != digest(folder / 'SHA256.json'):
                    raise ValueError('Extracted file checksum mismatch')
                for pin in pins:
                    verify_artifact(extracted / pin['path'], pin)
                check_liveclip_tree(extracted, pins)
                isolated = isolated_environment(base / 'env', system_root)
                lap = time.monotonic()
                result = runner([str(extracted / EXE), '--self-test'], cwd=extracted, env=isolated,
                                capture_output=True, text=True, encoding='utf-8',
                                timeout=SELF_TEST_TIMEOUT, check=False)
                _lap(timings, 'self_test', lap)
                (out / 'self-test-stdout.txt').write_text(result.stdout, encoding='utf-8')
                (out / 'self-test-stderr.txt').write_text(result.stderr, encoding='utf-8')
                report = release_report(result.stdout, pins, omitted)
                write_json(out / 'self-test.json', report)
                if result.returncode != 0:
                    raise ValueError(f'Self-test exit code {result.returncode}')
                extracted_bytes = sum(p.stat().st_size for p in extracted.rglob('*') if p.is_file())
            finally:
                remove_tree(clean)
            if Path(clean).exists():
                raise ValueError(f'clean directory was not removed: {clean}')
    except BaseException as exc:
        error = exc
        raise
    finally:
        # Every path: remove the copy, then prove the repository file is as it was.
        state['copy_bytes'] = tree_bytes(copy)
        removal_error = None
        try:
            remove_tree(copy)
        except OSError as exc:
            removal_error = exc
        copy_removed = not os.path.lexists(copy)
        if copy_removed and aixc_created:
            _remove_if_empty(copy.parent)
        after = file_state(pins_file)
        state.update(copy_removed=copy_removed, repository_pins_after=after,
                     repository_pins_unchanged=after == repository_pins)
        problems = []
        if not copy_removed:
            problems.append(f'copy root was not removed: {copy} ({removal_error})')
        if after != repository_pins:
            problems.append(f'repository {PINS_RELATIVE} changed during packaging: '
                            f'{repository_pins} -> {after}')
        if error is not None or problems:
            candidate.unlink(missing_ok=True)
            _lap(timings, 'total', started)
            message = f'{type(error).__name__}: {error}' if error is not None else None
            write_json(out / 'release-attempt.json', {
                'status': 'failed', 'error': message and message[:4000], 'problems': problems,
                **state})
        if problems:
            raise RuntimeError('; '.join(problems))

    archive = out / ARCHIVE
    candidate.replace(archive)
    _lap(timings, 'total', started)
    summary = {'archive': str(archive), 'zip_bytes': archive.stat().st_size,
               'sha256': digest(archive), 'extracted_bytes': extracted_bytes,
               'files': len(expected) + 1, 'release_tier': TIER, 'resource_pins': records,
               'clean_directory_verified': True, 'temporary_directories_removed': True,
               **{key: value for key, value in state.items() if key != 'resource_pins'},
               'self_test': report}
    write_json(out / 'release-report.json', summary)
    (out / 'SHA256SUMS.txt').write_text(f'{digest(archive)}  {archive.name}\n', encoding='ascii')
    return summary


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--lightcraft', required=True, type=Path)
    parser.add_argument('--liveclip-runtime', required=True, type=Path,
                        help='runtime/liveclip source tree with only the external artifacts: '
                             'bin/ffmpeg.exe and bin/ffprobe.exe when release-pins.json omits '
                             'the speech pair (schema 2), otherwise also '
                             'models/whisper/ggml-model.bin')
    parser.add_argument('--git', required=True, type=Path,
                        help='git.exe used for status, config --get core.autocrlf, rev-parse '
                             'and archive of HEAD')
    args = parser.parse_args()
    if os.environ.get('CARGO_NET_OFFLINE') != 'true':
        raise RuntimeError('Run build.ps1 under tools/dev/env.ps1')
    os.chdir(ROOT)
    summary = package(ROOT, args.git, args.lightcraft, args.liveclip_runtime)
    print(json.dumps(summary, ensure_ascii=False))


if __name__ == '__main__':
    main()
