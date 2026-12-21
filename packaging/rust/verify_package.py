"""L11c-2b2: clean-extraction check of a release ZIP (migration/l11/DESIGN.md §6 rows 154-155).

    python -X utf8 -B packaging/rust/verify_package.py <ZIP> [--sums SHA256SUMS.txt]
        [--work-root DIR] [--allowlist FILE] [--timeout 180]

1. SHA256SUMS.txt (default: next to the ZIP) holds exactly one line `<sha256>  <ZIP name>` and
   it matches the ZIP.
2. Every member is checked before anything is written: exactly one top folder
   AIXKOMToolboxRust/, plain relative /-paths (no absolute or drive path, backslash, `.`, `..` or
   empty segment, Windows reserved name or character), regular unencrypted files only, no
   duplicates ignoring case.
3. Extraction into a fresh directory under the work root (default: TEMP): the files must be
   exactly the keys of the packaged SHA256.json plus SHA256.json itself, each with its SHA-256;
   every path passes allowlist.json; runtime/liveclip holds exactly the pins in build-info.json.
4. A second extraction under <work root>\\验收 包\\<long Chinese folder>, chosen so that the
   install root is longer than 200 characters; the same checks there, then `<EXE> --self-test`
   with the install root as working directory and the E6 environment of archive.py (SystemRoot,
   WINDIR, isolated TEMP/TMP/LOCALAPPDATA/APPDATA/USERPROFILE, PATH=System32). The one-line
   JSON report must pass archive.release_report against build-info.json (ok=true, tier, every
   check true, resource_pins and omitted equal) and the exit code must be 0.
5. Both trees (and 验收 包, which must not exist beforehand) are removed, also on failure.

Exit code 0 = passed, 1 = a check failed, 2 = bad input. A JSON summary goes to stdout. Files
are written only under the work root. Paths are used with the \\\\?\\ prefix, so the deepest
files (over 260 characters) are handled without the LongPathsEnabled policy.
"""
import argparse
import hashlib
import json
import os
import shutil
import stat as stat_module
import subprocess
import sys
import tempfile
import time
from pathlib import Path, PurePosixPath
from zipfile import BadZipFile, ZipFile

HERE = Path(__file__).resolve().parent
if str(HERE) not in sys.path:  # also under python -I, which does not add the script folder
    sys.path.insert(0, str(HERE))
import archive  # noqa: E402

TOP = 'AIXKOMToolboxRust'
DEEP_PARENT = '验收 包'
DEEP_UNIT = '长路径中文目录验收用例'
DEEP_MIN_CHARS = 201          # the install root must be longer than 200 characters
DEEP_TARGET_CHARS = 210
DEEP_MAX_CHARS = 240          # keeps the EXE and working directory below MAX_PATH
CHUNK = 1 << 20


class InputError(ValueError):
    """Bad arguments or environment: exit code 2."""


class CheckError(ValueError):
    """A failed check: exit code 1."""


def long_path(path):
    """`path` as an absolute \\\\?\\ path on Windows (no MAX_PATH limit); unchanged elsewhere."""
    text = os.path.abspath(str(path))
    if os.name != 'nt' or text.startswith('\\\\?\\'):
        return text
    if text.startswith('\\\\'):
        return '\\\\?\\UNC\\' + text[2:]
    return '\\\\?\\' + text


def file_sha256(path):
    digest = hashlib.sha256()
    with open(long_path(path), 'rb') as stream:
        while chunk := stream.read(CHUNK):
            digest.update(chunk)
    return digest.hexdigest()


def check_sums(zip_path, sums_path):
    """SHA256SUMS.txt: one `<hex>  <name>` line for this ZIP; returns the ZIP's SHA-256."""
    try:
        text = Path(sums_path).read_text(encoding='ascii')
    except (OSError, UnicodeDecodeError) as error:
        raise InputError(f'cannot read {sums_path} ({error})') from error
    lines = [line for line in text.splitlines() if line.strip()]
    if len(lines) != 1 or '  ' not in lines[0]:
        raise CheckError(f'{sums_path} must hold exactly one line "<sha256>  <name>"')
    recorded, name = lines[0].split('  ', 1)
    if name != Path(zip_path).name:
        raise CheckError(f'{sums_path} names {name!r}, not {Path(zip_path).name!r}')
    actual = file_sha256(zip_path)
    if recorded.strip().lower() != actual:
        raise CheckError(f'SHA-256 of {Path(zip_path).name} is {actual}, SHA256SUMS.txt says '
                         f'{recorded.strip()}')
    return actual


def check_members(zipped):
    """All member names and types, before anything is written; returns the infos."""
    infos, seen, problems = zipped.infolist(), set(), []
    for info in infos:
        name = info.filename
        try:
            archive.check_member_name(name)
        except ValueError as error:
            problems.append(str(error))
            continue
        parts = name.split('/')
        if parts[0] != TOP or len(parts) < 2:
            problems.append(f'member is not under {TOP}/: {name!r}')
            continue
        kind = stat_module.S_IFMT(info.external_attr >> 16)  # 0 when only permission bits are set
        if info.is_dir() or (kind and kind != stat_module.S_IFREG):
            problems.append(f'member is not a regular file: {name!r}')
            continue
        if info.flag_bits & 0x1:
            problems.append(f'member is encrypted: {name!r}')
            continue
        if name.casefold() in seen:
            problems.append(f'member is duplicated (ignoring case): {name!r}')
            continue
        seen.add(name.casefold())
    if problems:
        raise CheckError('ZIP members rejected before extraction:\n' + '\n'.join(problems[:50]))
    if not infos:
        raise CheckError('ZIP is empty')
    return infos


def extract(zipped, infos, dest):
    """Writes each checked member under `dest` (which must exist and be empty)."""
    base = os.path.normcase(long_path(dest))
    for info in infos:
        target = long_path(Path(dest).joinpath(*info.filename.split('/')))
        if not os.path.normcase(target).startswith(base + os.sep):
            raise CheckError(f'member escapes the extraction root: {info.filename!r}')
        os.makedirs(os.path.dirname(target), exist_ok=True)
        with zipped.open(info) as source, open(target, 'xb') as output:
            shutil.copyfileobj(source, output, CHUNK)
        if os.stat(target).st_size != info.file_size:
            raise CheckError(f'member was truncated: {info.filename!r}')


def tree_files(root):
    """Install-relative /-paths of every file under `root`; links and junctions are refused."""
    found, base = [], long_path(root)
    for parent, folders, names in os.walk(base):
        for name in [*folders, *names]:
            full = os.path.join(parent, name)
            info = os.lstat(full)
            if stat_module.S_ISLNK(info.st_mode) or \
                    getattr(info, 'st_file_attributes', 0) & stat_module.FILE_ATTRIBUTE_REPARSE_POINT:
                raise CheckError(f'link or junction in the extracted tree: {full}')
        for name in names:
            found.append(os.path.relpath(os.path.join(parent, name), base).replace(os.sep, '/'))
    return sorted(found)


def read_json(path, what):
    try:
        with open(long_path(path), encoding='utf-8') as stream:
            return json.load(stream)
    except (OSError, ValueError) as error:
        raise CheckError(f'{what} is missing or not JSON ({error})') from error


def check_tree(root, rules):
    """SHA256.json against the files, allowlist.json, the pins of build-info.json. Returns the
    pins and omitted entries from build-info.json and the deepest path length."""
    files = tree_files(root)
    expected = read_json(Path(root) / 'SHA256.json', 'SHA256.json')
    if not isinstance(expected, dict) or not expected:
        raise CheckError('SHA256.json must be a non-empty object')
    present = set(files) - {'SHA256.json'}
    extra, missing = sorted(present - set(expected)), sorted(set(expected) - present)
    mismatched = sorted(name for name in present & set(expected)
                        if file_sha256(Path(root) / name) != str(expected[name]).lower())
    if extra or missing or mismatched:
        raise CheckError(f'extracted files differ from SHA256.json: not listed {extra[:20]}, '
                         f'missing {missing[:20]}, SHA-256 differs {mismatched[:20]}')
    try:
        archive.check_package_paths(files, rules)
    except ValueError as error:
        raise CheckError(str(error)) from error
    info = read_json(Path(root) / 'build-info.json', 'build-info.json')
    records = info.get('resource_pins') if isinstance(info, dict) else None
    omitted = info.get('omitted', []) if isinstance(info, dict) else None
    if not isinstance(records, list) or not records or not isinstance(omitted, list):
        raise CheckError('build-info.json has no resource_pins or omitted array')
    pins = []
    for record in records:
        if not isinstance(record, dict) or not {'kind', 'path', 'bytes', 'sha256'} <= set(record):
            raise CheckError(f'build-info.json resource_pins entry is malformed: {record!r}')
        path = Path(root).joinpath(*PurePosixPath(record['path']).parts)
        if record['path'] not in files or os.stat(long_path(path)).st_size != record['bytes'] \
                or file_sha256(path).upper() != record['sha256']:
            raise CheckError(f'{record["kind"]} at {record["path"]} does not match build-info.json')
        pins.append({key: record[key] for key in ('kind', 'path', 'bytes', 'sha256')})
    pinned = {pin['path'] for pin in pins}
    stray = [name for name in files if name.startswith('runtime/liveclip/') and name not in pinned]
    if stray:
        raise CheckError(f'runtime/liveclip holds files that are not pinned: {stray}')
    deepest = max(len(long_path(Path(root) / name)) - len('\\\\?\\') for name in files)
    return {'pins': pins, 'omitted': omitted, 'files': len(files), 'deepest_path_chars': deepest}


def deep_install_root(work_root):
    """<work root>\\验收 包\\<long Chinese folder>\\AIXKOMToolboxRust, 201-240 characters long."""
    parent = Path(os.path.abspath(work_root)) / DEEP_PARENT
    fixed = len(str(parent)) + 1 + 1 + len(TOP)
    count = max(DEEP_TARGET_CHARS - fixed, len(DEEP_UNIT))
    name = (DEEP_UNIT * (count // len(DEEP_UNIT) + 1))[:count]
    root = parent / name / TOP
    if not DEEP_MIN_CHARS <= len(str(root)) <= DEEP_MAX_CHARS or len(name) > 240:
        raise InputError(f'work root {work_root} is too long for a {DEEP_MIN_CHARS}-'
                         f'{DEEP_MAX_CHARS} character install root (got {len(str(root))})')
    return parent, root


def remove(path, attempts=20, delay=0.5):
    """Bounded retry (the self-tested EXE can stay locked for a moment); True when gone."""
    target = long_path(path)
    for _ in range(attempts):
        if not os.path.lexists(target):
            return True
        try:
            shutil.rmtree(target)
        except FileNotFoundError:
            return True
        except OSError:
            time.sleep(delay)
    return not os.path.lexists(target)


def run_self_test(root, env_base, system_root, timeout, runner):
    env = archive.isolated_environment(env_base, system_root)
    command = [str(Path(root) / archive.EXE), '--self-test']
    try:
        result = runner(command, cwd=str(root), env=env, capture_output=True, text=True,
                        encoding='utf-8', timeout=timeout, check=False)
    except subprocess.TimeoutExpired as error:
        raise CheckError(f'self-test did not finish within {timeout} s') from error
    return result, env


def verify(zip_path, sums_path=None, work_root=None, allowlist=None, timeout=archive.SELF_TEST_TIMEOUT,
           system_root=None, runner=archive.run):
    """Runs steps 1-5; returns the summary or raises InputError / CheckError."""
    started = time.monotonic()
    zip_path = Path(zip_path)
    if not zip_path.is_file():
        raise InputError(f'{zip_path} is not a file')
    sums_path = Path(sums_path) if sums_path else zip_path.with_name('SHA256SUMS.txt')
    work_root = Path(work_root or tempfile.gettempdir())
    if not work_root.is_dir():
        raise InputError(f'work root {work_root} is not a directory')
    system_root = system_root or os.environ.get('SystemRoot') or os.environ.get('SYSTEMROOT')
    if not system_root:
        raise InputError('SystemRoot is not set')
    try:
        rules = archive.load_allowlist(allowlist or HERE / 'allowlist.json')
    except ValueError as error:
        raise InputError(str(error)) from error
    deep_parent, deep_root = deep_install_root(work_root)
    if os.path.lexists(deep_parent):
        raise InputError(f'{deep_parent} already exists (another run, or left over); it is not '
                         f'touched. Remove it once nothing uses it.')
    summary = {'zip': str(zip_path), 'timings_s': {}}
    timings = summary['timings_s']
    summary['sha256'] = check_sums(zip_path, sums_path)
    clean = Path(tempfile.mkdtemp(prefix='vp-clean-', dir=work_root))
    removed = {}
    try:
        try:
            with ZipFile(zip_path) as zipped:
                infos = check_members(zipped)
                summary['members'] = len(infos)
                lap = time.monotonic()
                extract(zipped, infos, clean / 'pkg')
                timings['clean_extract'] = round(time.monotonic() - lap, 1)
                first = check_tree(clean / 'pkg' / TOP, rules)
                summary['clean'] = {'root': str(clean / 'pkg' / TOP), 'files': first['files']}
                deep_root.parent.mkdir(parents=True)
                lap = time.monotonic()
                extract(zipped, infos, deep_root.parent)
                timings['deep_extract'] = round(time.monotonic() - lap, 1)
        except BadZipFile as error:
            raise CheckError(f'{zip_path} is not a readable ZIP ({error})') from error
        second = check_tree(deep_root, rules)
        summary['deep'] = {'root': str(deep_root), 'root_chars': len(str(deep_root)),
                           'files': second['files'],
                           'deepest_path_chars': second['deepest_path_chars']}
        lap = time.monotonic()
        result, env = run_self_test(deep_root, clean / 'env', system_root, timeout, runner)
        timings['self_test'] = round(time.monotonic() - lap, 1)
        summary['self_test_env'] = sorted(env)
        try:
            report = archive.release_report(result.stdout, second['pins'], second['omitted'])
        except ValueError as error:
            raise CheckError(f'self-test rejected: {error}') from error
        if result.returncode != 0:
            raise CheckError(f'self-test exit code {result.returncode}')
        summary['self_test'] = {'ok': report['ok'], 'release_tier': report['release_tier'],
                                'checks': len(report['checks'])}
    finally:
        removed['clean'] = remove(clean)
        removed['deep'] = remove(deep_parent)
        summary['removed'] = removed
        timings['total'] = round(time.monotonic() - started, 1)
    if not all(removed.values()):
        raise CheckError(f'temporary trees were not removed: {removed}')
    summary['ok'] = True
    return summary


def main(argv=None, stdout=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('zip', help='AIXKOMToolboxRust-Windows-x64.zip')
    parser.add_argument('--sums', help='SHA256SUMS.txt (default: next to the ZIP)')
    parser.add_argument('--work-root', help='where the two extractions go (default: TEMP)')
    parser.add_argument('--allowlist', help='allowlist.json (default: next to this script)')
    parser.add_argument('--timeout', type=int, default=archive.SELF_TEST_TIMEOUT)
    args = parser.parse_args(argv)
    stdout = stdout or sys.stdout
    try:
        summary = verify(args.zip, args.sums, args.work_root, args.allowlist, args.timeout)
    except InputError as error:
        print(f'verify_package.py: {error}', file=sys.stderr)
        return 2
    except CheckError as error:
        print(f'verify_package.py: FAILED: {error}', file=sys.stderr)
        return 1
    print(json.dumps(summary, ensure_ascii=False), file=stdout)
    return 0


if __name__ == '__main__':
    sys.exit(main())
