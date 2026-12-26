"""L11b-1：离线盘点 Rust 发行依赖与 whisper.cpp 的许可原文。

只读输入：Cargo.toml、Cargo.lock、本机 cargo registry 缓存、crates/liveclip-asr-worker/native。
写入：licenses/rust/、licenses/whisper.cpp/、migration/l11b/rust-inventory.json。
不联网、不构建：cargo metadata / cargo tree 一律 --offline --locked。

用法（仓库根目录，使用已有解释器）：
    python -X utf8 -B -I migration/l11b/collect_rust_licenses.py
    python -X utf8 -B -I migration/l11b/collect_rust_licenses.py --host-features release-bundle   # L11c 复算
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[2]
LOCK_SHA256 = 'CC0450D53051C7B7341C2D2EF29F9775FEAF9B878CDB449DEFCA0A4E03155074'
TARGET = 'x86_64-pc-windows-msvc'
HOST = 'aixkom-toolbox-rustdev'
WORKER = 'liveclip-asr-worker'
ARTIFACTS = (HOST, WORKER)
# 主 EXE 额外启用的特性（--host-features）；None 表示默认特性。L11c 用 release-bundle 复算。
HOST_FEATURES = None
RUST_OUT = ROOT / 'licenses' / 'rust'
WHISPER_OUT = ROOT / 'licenses' / 'whisper.cpp'
REPORT = ROOT / 'migration' / 'l11b' / 'rust-inventory.json'
NATIVE = ROOT / 'crates' / 'liveclip-asr-worker' / 'native'
CRATES_IO = 'registry+https://github.com/rust-lang/crates.io-index'
FLAGS = getattr(subprocess, 'CREATE_NO_WINDOW', 0)

LICENSE_NAME = re.compile(r'^(licen[cs]e|copying|notice|copyright|unlicense|patents?)([-._ ].*)?$', re.I)
# 内嵌原生库（C/汇编源码或预编译库）子目录中的许可类文件。
NESTED_NAME = re.compile(r'^(licen[cs]e|copying|notice|copyright|unlicense|patents?|authors|ftl|gplv2|readme\.ijg)'
                         r'([-._ ].*)?$', re.I)
NATIVE_SOURCE = {'.c', '.cc', '.cpp', '.cxx', '.h', '.hpp', '.asm', '.s'}
PREBUILT = {'.lib', '.dll', '.a', '.so', '.dylib', '.obj', '.o'}
SKIP_DIRS = {'tests', 'test', 'test-data', 'examples', 'benches', '.github', 'fuzz'}
# 只在对应特性启用时才编译的子目录：(包名, 子目录, 任一特性)
CONDITIONAL_DIRS = [('libsqlite3-sys', 'sqlcipher', ('bundled-sqlcipher', 'bundled-sqlcipher-vendored-openssl'))]
COMMON = {'MIT', 'Apache-2.0', 'BSD-2-Clause', 'BSD-3-Clause', 'ISC', 'Zlib', 'Unlicense', '0BSD',
          'BSL-1.0', 'Unicode-3.0', 'Unicode-DFS-2016', 'CC0-1.0', 'MIT-0'}
COPYLEFT = re.compile(r'^(A?GPL|LGPL|MPL|EPL|CDDL|EUPL|OSL|CPAL|SSPL|CC-BY-SA)', re.I)
# 每个许可标识对应若干组“同时出现”的特征短语（已小写、空白折叠）。
MARKERS = {
    'MIT': [('permission is hereby granted, free of charge',)],
    'MIT-0': [('permission is hereby granted, free of charge',)],
    'Apache-2.0': [('apache license', 'version 2.0')],
    'BSD-2-Clause': [('redistribution and use in source and binary forms',)],
    'BSD-3-Clause': [('redistribution and use in source and binary forms', 'neither the name')],
    'ISC': [('permission to use, copy, modify, and',)],
    '0BSD': [('permission to use, copy, modify, and/or distribute',)],
    'Zlib': [("provided 'as-is'",), ('altered source versions must be plainly marked',)],
    'Unlicense': [('free and unencumbered software released into the public domain',)],
    'Unicode-3.0': [('unicode license v3',), ('unicode, inc.',)],
    'Unicode-DFS-2016': [('unicode, inc.',), ('unicode data files and software',)],
    'BSL-1.0': [('boost software license',)],
    'CC0-1.0': [('cc0 1.0',), ('creative commons legal code',)],
    'MPL-2.0': [('mozilla public license',)],
}


def sha256(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def cargo_exe():
    found = shutil.which('cargo')
    if found:
        return found
    fallback = Path(os.environ.get('CARGO_HOME') or Path.home() / '.cargo') / 'bin' / 'cargo.exe'
    if not fallback.is_file():
        raise SystemExit('找不到 cargo')
    return str(fallback)


ENV = {**os.environ, 'CARGO_NET_OFFLINE': 'true', 'RUSTUP_AUTO_INSTALL': '0'}
CARGO = cargo_exe()
COMMANDS = []


def cargo(args, check=True):
    COMMANDS.append('cargo ' + ' '.join(args))
    result = subprocess.run([CARGO, *args], cwd=ROOT, env=ENV, capture_output=True, text=True,
                            encoding='utf-8', creationflags=FLAGS)
    if check and result.returncode:
        raise SystemExit(f'cargo {args} 失败：{result.stderr[-2000:]}')
    return result


def lock_hash():
    return sha256(ROOT / 'Cargo.lock').upper()


# ---------- SPDX 表达式 ----------

def spdx_parse(expr):
    tokens = re.findall(r'\(|\)|[^\s()]+', expr.replace('/', ' OR '))
    pos = 0

    def peek():
        return tokens[pos] if pos < len(tokens) else None

    def take():
        nonlocal pos
        pos += 1
        return tokens[pos - 1]

    def atom():
        if peek() == '(':
            take()
            node = disjunction()
            if take() != ')':
                raise ValueError(expr)
            return node
        ident = take()
        exception = None
        if peek() and peek().upper() == 'WITH':
            take()
            exception = take()
        return ('id', ident, exception)

    def conjunction():
        items = [atom()]
        while peek() and peek().upper() == 'AND':
            take()
            items.append(atom())
        return items[0] if len(items) == 1 else ('and', items)

    def disjunction():
        items = [conjunction()]
        while peek() and peek().upper() == 'OR':
            take()
            items.append(conjunction())
        return items[0] if len(items) == 1 else ('or', items)

    node = disjunction()
    if pos != len(tokens):
        raise ValueError(expr)
    return node


def spdx_ids(node):
    if node[0] == 'id':
        return [node[1] + (f' WITH {node[2]}' if node[2] else '')]
    return [i for child in node[1] for i in spdx_ids(child)]


def spdx_eval(node, ok):
    if node[0] == 'id':
        return ok(node[1])
    values = [spdx_eval(child, ok) for child in node[1]]
    return all(values) if node[0] == 'and' else any(values)


def normalise(text):
    text = text.lower().replace('’', "'").replace('‘', "'")
    return re.sub(r'\s+', ' ', text)


def detect(text):
    text = normalise(text)
    return sorted(ident for ident, groups in MARKERS.items()
                  if any(all(part in text for part in group) for group in groups))


# ---------- 依赖图 ----------

def tree(package, edges, features=None):
    args = ['tree', '--offline', '--locked', '-e', edges, '--target', TARGET, '-p', package,
            '--prefix', 'none', '--format', '{p}|{l}']
    if features:
        args += ['--features', features]
    result = cargo(args, check=False)
    if result.returncode:
        return None, result.stderr.strip()[-600:]
    found = set()
    for line in result.stdout.splitlines():
        line = line.strip()
        if not line or line.startswith('['):
            continue
        if line.endswith(' (*)'):
            line = line[:-4]
        left = line.rpartition('|')[0]
        match = re.match(r'^(\S+) v(\S+)', left)
        if not match:
            raise SystemExit(f'无法解析 cargo tree 行：{line}')
        found.add((match[1], match[2]))
    return found, None


def feature_hits(package, features=None):
    args = ['tree', '--offline', '--locked', '-e', 'normal,build,features', '--target', TARGET, '-p', package]
    if features:
        args += ['--features', features]
    result = cargo(args)
    text = result.stdout
    return {key: text.count(needle) for key, needle in (
        ('test-doubles', 'feature "test-doubles"'),
        ('loopback-fixture', 'feature "loopback-fixture"'),
        ('tauri/test', 'tauri feature "test"'))}


def license_files(folder, license_file):
    found, problems = {}, []
    for path in sorted(folder.iterdir()):
        if path.is_file() and LICENSE_NAME.match(path.name) and path.suffix.lower() != '.rs':
            found[path.name] = path
        elif path.is_dir() and path.name.lower() in ('licenses', 'license'):
            for inner in sorted(path.rglob('*')):
                if inner.is_file():
                    found[inner.relative_to(folder).as_posix()] = inner
    if license_file:
        candidate = (folder / license_file).resolve()
        if candidate.is_file():
            try:
                rel = candidate.relative_to(folder.resolve()).as_posix()
            except ValueError:
                rel = candidate.name
            found.setdefault(rel, candidate)
        else:
            problems.append('license_file_missing')
    return found, problems


def native_scan(folder, name, links, features):
    sources, prebuilt, nested, skipped = 0, [], {}, []
    for path in sorted(folder.rglob('*')):
        if not path.is_file():
            continue
        rel = path.relative_to(folder)
        if any(part.lower() in SKIP_DIRS for part in rel.parts[:-1]):
            continue
        conditional = [c for c in CONDITIONAL_DIRS if c[0] == name and rel.parts[0] == c[1]]
        if conditional and not any(f in features for f in conditional[0][2]):
            if NESTED_NAME.match(path.name):
                skipped.append(rel.as_posix())
            continue
        suffix = path.suffix.lower()
        if suffix in NATIVE_SOURCE:
            sources += 1
        elif suffix in PREBUILT:
            prebuilt.append(rel.as_posix())
        elif len(rel.parts) > 1 and NESTED_NAME.match(path.name):
            nested[rel.as_posix()] = path
    # 没有 build.rs 也不声明 links 的 crate 不会编译 C 源码（如 walkdir 的 compare/、brotli 的 scripts/）。
    uncompiled = 0
    if not links and not (folder / 'build.rs').is_file():
        uncompiled, sources = sources, 0
    if not (sources or prebuilt or links):
        return None
    return {'links': links, 'source_files': sources, 'prebuilt': prebuilt, 'nested': nested,
            'skipped_conditional': skipped, 'uncompiled_source_files': uncompiled}


def collect_rust(metadata):
    node_features = {node['id']: node['features'] for node in metadata['resolve']['nodes']}
    by_key = {}
    for package in metadata['packages']:
        by_key.setdefault((package['name'], package['version']), []).append(package)

    def resolve(key):
        candidates = by_key.get(key, [])
        if len(candidates) != 1:
            raise SystemExit(f'{key} 在 metadata 中匹配到 {len(candidates)} 个包')
        return candidates[0]

    sets, first_party, extras, feature_checks = {}, {}, {}, {}
    for artifact in ARTIFACTS:
        base = HOST_FEATURES if artifact == HOST else None
        full, error = tree(artifact, 'normal,build', base)
        linked, error2 = tree(artifact, 'normal,no-proc-macro', base)
        if error or error2:
            raise SystemExit(error or error2)
        third = {k for k in full if resolve(k)['source'] is not None}
        sets[artifact] = {'all': third, 'linked': {k for k in linked if k in third}}
        first_party[artifact] = sorted(f'{n} {v}' for n, v in full if resolve((n, v))['source'] is None)
        feature_checks[artifact] = feature_hits(artifact, base)
        variants = {'dev 边（-e normal,build,dev）': ('normal,build,dev', base)}
        if artifact == HOST:
            variants['--features test-doubles'] = ('normal,build', 'test-doubles')
            variants['--features live-source/loopback-fixture'] = ('normal,build', 'live-source/loopback-fixture')
        extras[artifact] = {}
        for label, (edges, features) in variants.items():
            if artifact == HOST and features != base:
                features = ','.join(f for f in (base, features) if f)
            found, error = tree(artifact, edges, features)
            if found is None:
                extras[artifact][label] = {'error': error}
                continue
            added = sorted(f'{n} {v}' for n, v in found - full if resolve((n, v))['source'] is not None)
            internal = sorted(f'{n} {v}' for n, v in found - full if resolve((n, v))['source'] is None)
            extras[artifact][label] = {'third_party_added': added, 'first_party_added': internal}

    keys = sorted(set().union(*(s['all'] for s in sets.values())))
    entries = []
    for key in keys:
        package = resolve(key)
        name, version = key
        folder = Path(package['manifest_path']).parent
        expression = package.get('license')
        license_file = package.get('license_file')
        flags, files = [], []
        if package['source'] != CRATES_IO:
            flags.append('non_crates_io_source')
        native = None
        if not folder.is_dir():
            flags.append('source_missing_from_cache')
            found = {}
        else:
            found, problems = license_files(folder, license_file)
            flags += problems
            native = native_scan(folder, name, package.get('links'), node_features.get(package['id'], []))
        detected = set()
        destination = RUST_OUT / f'{name}-{version}'
        copies = [(rel, path, 'crate') for rel, path in found.items()]
        if native:
            copies += [(rel, path, 'bundled-native') for rel, path in native['nested'].items() if rel not in found]
            if native['source_files']:
                flags.append('bundled_native_code')
            if native['prebuilt']:
                flags.append('bundled_prebuilt_binary')
        for rel, path, scope in copies:
            target = destination / rel
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(path, target)
            text_ids = detect(path.read_bytes().decode('utf-8', errors='replace'))
            if scope == 'crate':
                detected.update(text_ids)
            files.append({'name': rel, 'scope': scope, 'bytes': target.stat().st_size,
                          'sha256': sha256(target), 'detected': text_ids})
        if not any(f['scope'] == 'crate' for f in files):
            flags.append('no_license_text')
        if not expression and not license_file:
            flags.append('license_field_empty')
        if not expression and license_file:
            flags.append('license_file_only')
        ids, without_text, satisfied, copyleft, unusual = [], [], None, [], []
        if expression:
            if '/' in expression:
                flags.append('legacy_slash_syntax')
            node = spdx_parse(expression)
            ids = spdx_ids(node)
            bases = sorted({i.split(' WITH ')[0] for i in ids})
            unknown = [b for b in bases if b not in MARKERS]
            without_text = [b for b in bases if b in MARKERS and b not in detected]
            if unknown:
                flags.append('text_check_manual')
            elif any(f['scope'] == 'crate' for f in files):
                satisfied = spdx_eval(node, lambda ident: ident in detected)
                if not satisfied:
                    flags.append('texts_do_not_cover_expression')
            copyleft = sorted({b for b in bases if COPYLEFT.match(b)})
            if copyleft:
                mandatory = not spdx_eval(node, lambda ident: not COPYLEFT.match(ident))
                flags.append('copyleft_mandatory' if mandatory else 'copyleft_alternative')
            unusual = sorted({i for i in ids if i.split(' WITH ')[0] not in COMMON or ' WITH ' in i})
            if unusual:
                flags.append('unusual_license')
            if 'Apache-2.0' in bases and any(LICENSE_NAME.match(Path(f['name']).name) and
                                             Path(f['name']).name.upper().startswith('NOTICE') for f in files):
                flags.append('apache_with_notice')
        entries.append({
            'name': name, 'version': version, 'license': expression, 'license_file': license_file,
            'source': package['source'], 'cache_path': str(folder),
            'artifacts': {a: ('linked' if key in sets[a]['linked'] else 'build-time')
                          for a in ARTIFACTS if key in sets[a]['all']},
            'directory': f'{name}-{version}' if files else None,
            'files': files, 'license_ids': ids, 'ids_without_text': without_text,
            'texts_cover_expression': satisfied, 'copyleft': copyleft, 'unusual': unusual,
            'native': None if not native else {k: v for k, v in native.items() if k != 'nested'} | {
                'nested_license_files': sorted(native['nested'])},
            'flags': sorted(set(flags)),
        })
    return entries, sets, first_party, extras, feature_checks


# ---------- whisper.cpp ----------

NOTICE_LINE = re.compile(r'copyright|spdx-license-identifier|licensed under|permission is hereby granted', re.I)
COMMENT = re.compile(r'^\s*(//|/\*|\*|#|\*/)')


def collect_whisper():
    manifest = NATIVE / 'MANIFEST.sha256'
    lines = manifest.read_text(encoding='utf-8').splitlines()
    header = [line for line in lines if line.startswith('#')]
    crate = re.search(r'(\S+\.crate) SHA-256 ([0-9a-f]{64})', ' '.join(header))
    entries = {}
    for line in lines:
        match = re.match(r'^([0-9a-f]{64})\s+(.+)$', line)
        if match:
            entries[match[2]] = match[1]
    mismatches = [rel for rel, digest in entries.items()
                  if not (NATIVE / rel).is_file() or sha256(NATIVE / rel) != digest]
    cmake = (NATIVE / 'whisper.cpp/CMakeLists.txt').read_text(encoding='utf-8')
    ggml_cmake = (NATIVE / 'whisper.cpp/ggml/CMakeLists.txt').read_text(encoding='utf-8')
    whisper_version = re.search(r'project\("whisper\.cpp" VERSION (\S+)\)', cmake)[1]
    ggml_version = '.'.join(re.search(rf'set\(GGML_VERSION_{part} (\d+)\)', ggml_cmake)[1]
                            for part in ('MAJOR', 'MINOR', 'PATCH'))
    WHISPER_OUT.mkdir(parents=True, exist_ok=True)
    source = NATIVE / 'whisper.cpp/LICENSE'
    shutil.copyfile(source, WHISPER_OUT / 'LICENSE')
    license_entries = sorted(rel for rel in entries if LICENSE_NAME.match(Path(rel).name))
    notices, blocks = [], []
    for rel in sorted(entries):
        path = NATIVE / rel
        text_lines = path.read_bytes().decode('utf-8', errors='replace').splitlines()
        hits = [i for i, text in enumerate(text_lines) if NOTICE_LINE.search(text)]
        if not hits or Path(rel).name == 'LICENSE':
            continue
        for i in hits:
            notices.append({'file': rel, 'line': i + 1, 'text': text_lines[i].strip()[:200]})
        start = hits[0]
        while start > 0 and COMMENT.match(text_lines[start - 1]):
            start -= 1
        end = hits[0]
        while end + 1 < len(text_lines) and COMMENT.match(text_lines[end + 1]) and end - start < 60:
            end += 1
        blocks.append(f'===== {rel}（第 {start + 1}–{end + 1} 行，原样摘录）=====\n' +
                      '\n'.join(text_lines[start:end + 1]) + '\n')
    embedded = WHISPER_OUT / 'EMBEDDED-NOTICES.txt'
    embedded.write_text(
        '以下为 crates/liveclip-asr-worker/native/whisper.cpp 中含版权或许可字样的源文件头部注释原样摘录，\n'
        '由 migration/l11b/collect_rust_licenses.py 生成；是否需要随 NOTICE 单列由 L11b-2/L11c 复核。\n\n'
        + ('\n'.join(blocks) if blocks else '（未发现）\n'), encoding='utf-8', newline='\n')
    record = {
        'component': 'whisper.cpp（含 ggml）CPU 构建子集',
        'vendored_path': 'crates/liveclip-asr-worker/native/whisper.cpp',
        'origin_archive': crate[1] if crate else None,
        'origin_archive_sha256': crate[2] if crate else None,
        'whisper_cpp_version': whisper_version, 'ggml_version': ggml_version,
        'manifest': 'crates/liveclip-asr-worker/native/MANIFEST.sha256',
        'manifest_sha256': sha256(manifest).upper(), 'manifest_files': len(entries),
        'manifest_mismatches': mismatches,
        'license_files_in_subset': license_entries,
        'copied': [{'name': 'LICENSE', 'from': 'crates/liveclip-asr-worker/native/whisper.cpp/LICENSE',
                    'bytes': (WHISPER_OUT / 'LICENSE').stat().st_size,
                    'sha256': sha256(WHISPER_OUT / 'LICENSE'),
                    'manifest_sha256': entries.get('whisper.cpp/LICENSE')},
                   {'name': 'EMBEDDED-NOTICES.txt', 'generated': True, 'sha256': sha256(embedded)}],
        'license': 'MIT', 'detected': detect(source.read_text(encoding='utf-8')),
        'ggml_separate_license_present': any('/ggml/' in f'/{rel}' and LICENSE_NAME.match(Path(rel).name)
                                             for rel in license_entries),
        'embedded_notices': notices,
        'not_in_registry_cache': '本机 registry src/cache 中没有 whisper-rs-sys；源码只来自仓内 vendored 子集',
    }
    (WHISPER_OUT / 'SOURCE.json').write_text(json.dumps(record, ensure_ascii=False, indent=2) + '\n',
                                             encoding='utf-8', newline='\n')
    return record


# ---------- 输出 ----------

def distribution(entries, artifact):
    table = {}
    for entry in entries:
        kind = entry['artifacts'].get(artifact)
        if kind:
            row = table.setdefault(entry['license'] or '（空）', {'linked': 0, 'build-time': 0})
            row[kind] += 1
    return dict(sorted(table.items(), key=lambda item: (-sum(item[1].values()), item[0])))


def flagged(entries, flag):
    return [f"{e['name']} {e['version']}" for e in entries if flag in e['flags']]


def write_readme(entries, stats, extras, cargo_version):
    def pkg_list(flag):
        rows = [e for e in entries if flag in e['flags']]
        if not rows:
            return '无。\n'
        return '\n'.join(f"- `{e['name']} {e['version']}`：`{e['license'] or '（空）'}`；"
                         f"{'、'.join(f'{a}={k}' for a, k in e['artifacts'].items())}"
                         + (f"；无原文的标识：{', '.join(e['ids_without_text'])}" if e['ids_without_text'] else '')
                         for e in rows) + '\n'

    out = ['# Rust 依赖许可原文\n',
           '本目录由 `migration/l11b/collect_rust_licenses.py` 离线生成（L11b-1），不要手改；依赖变化时重跑脚本。\n',
           f'- Cargo.lock SHA-256：`{LOCK_SHA256}`',
           f'- 工具链：`{cargo_version}`，目标 `{TARGET}`',
           '- 依赖图：`cargo tree --offline --locked -e normal,build --target x86_64-pc-windows-msvc -p <制品>`；'
           '“链接”取自 `-e normal,no-proc-macro`，其余为“构建期”（build 脚本依赖与过程宏及其依赖）。不含 dev-dependencies。',
           '- 原文来源：`cargo metadata` 给出的 `manifest_path` 所在目录（本机 registry 缓存），文件逐字节复制，未改写。',
           '- 目录名为 `<name>-<version>/`；`INDEX.json` 记录 name、version、license、license_file、source、'
           '各制品中的角色（linked / build-time）、复制的文件名及 SHA-256。\n',
           (f'主 EXE 统计时额外启用特性 `{HOST_FEATURES}`（未启用 `test-doubles`）。' if HOST_FEATURES else
            '主 EXE 统计的是默认特性（未启用 `test-doubles`）。') +
           'L11a 将增加的 `release-bundle` 特性按设计只切换内部 crate、'
           '不新增第三方依赖；L11c 须用 `--host-features release-bundle` 重跑并与本目录比对。\n',
           '## 统计\n', '| 制品 | 第三方包 | 链接进二进制 | 仅构建期 | 第一方 crate |', '|---|---|---|---|---|']
    for artifact in ARTIFACTS:
        s = stats[artifact]
        out.append(f"| `{artifact}` | {s['third_party']} | {s['linked']} | {s['build_time']} | {s['first_party']} |")
    out.append(f"\n两个制品合计不同的第三方包 {stats['union']} 个，已复制原文的包 {stats['with_text']} 个，"
               f"文件 {stats['files']} 个。\n")
    for artifact in ARTIFACTS:
        out += [f'### `{artifact}` 许可表达式分布\n', '| 表达式 | 链接 | 构建期 |', '|---|---|---|']
        for expression, row in stats['distribution'][artifact].items():
            out.append(f"| `{expression}` | {row['linked']} | {row['build-time']} |")
        out.append('')
    sections = [
        ('copyleft（必选，无法选择其他许可）', 'copyleft_mandatory'),
        ('copyleft（表达式中有可选替代）', 'copyleft_alternative'),
        ('不常见许可或带 WITH 例外', 'unusual_license'),
        ('缓存中缺许可原文', 'no_license_text'),
        ('license 字段为空且无 license-file', 'license_field_empty'),
        ('只有 license-file', 'license_file_only'),
        ('license-file 指向的文件不存在', 'license_file_missing'),
        ('Apache-2.0 且带 NOTICE', 'apache_with_notice'),
        ('已有原文不能覆盖表达式（需补原文或人工核对）', 'texts_do_not_cover_expression'),
        ('含特征库未收录的许可标识，需人工核对原文', 'text_check_manual'),
        ('非 crates.io 来源', 'non_crates_io_source'),
        ('registry 缓存中缺源码目录', 'source_missing_from_cache'),
    ]
    out.append('## 需要注意的包\n')
    for title, flag in sections:
        out += [f'### {title}\n', pkg_list(flag)]
    out += ['## 内嵌原生代码或预编译库的包\n',
            '下列包含 C/C++/汇编源码、预编译库或声明 `links`。子目录中的许可类文件以 `scope=bundled-native` '
            '复制到同一目录（保留相对路径），不计入 crate 自身许可表达式的覆盖判断。'
            '“条件目录”指只在对应特性启用时才编译、本次未复制的子目录。\n',
            '| 包 | 主 EXE | worker | links | C/汇编文件 | 预编译库 | 子目录许可文件 | 条件目录（未复制） |',
            '|---|---|---|---|---|---|---|---|']
    for e in entries:
        n = e['native']
        if n and (n['source_files'] or n['prebuilt'] or n['nested_license_files']):
            out.append(f"| `{e['name']} {e['version']}` | {e['artifacts'].get(HOST, '—')} | "
                       f"{e['artifacts'].get(WORKER, '—')} | {n['links'] or '—'} | {n['source_files']} | "
                       f"{'<br>'.join(n['prebuilt']) or '—'} | {'<br>'.join(n['nested_license_files']) or '—'} | "
                       f"{'<br>'.join(n['skipped_conditional']) or '—'} |")
    out.append('')
    out.append('## 只在测试特性或 dev 边下才引入的包\n')
    for artifact, variants in extras.items():
        for label, value in variants.items():
            if 'error' in value:
                out.append(f'- `{artifact}` {label}：命令失败，{value["error"]}')
            else:
                added = value['third_party_added']
                out.append(f'- `{artifact}` {label}：新增第三方 {len(added)} 个'
                           + (f"（{', '.join(f'`{a}`' for a in added)}）" if added else '')
                           + '；这些包不在上表，也不复制原文。')
    out += ['', '## 全表\n', '| 包 | 版本 | 许可 | 主 EXE | worker | 文件 |', '|---|---|---|---|---|---|']
    for e in entries:
        files = '、'.join(f['name'] for f in e['files']) or '**缺**'
        out.append(f"| `{e['name']}` | {e['version']} | `{e['license'] or e['license_file'] or '（空）'}` | "
                   f"{e['artifacts'].get(HOST, '—')} | {e['artifacts'].get(WORKER, '—')} | {files} |")
    (RUST_OUT / 'README.md').write_text('\n'.join(out) + '\n', encoding='utf-8', newline='\n')


def main():
    global HOST_FEATURES
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--host-features', help='主 EXE 额外启用的 Cargo 特性（逗号分隔），如 release-bundle')
    HOST_FEATURES = parser.parse_args().host_features or None
    if HOST_FEATURES and 'test-doubles' in HOST_FEATURES:
        raise SystemExit('发行盘点不允许启用 test-doubles')
    if lock_hash() != LOCK_SHA256:
        raise SystemExit(f'Cargo.lock 哈希不符：{lock_hash()}')
    for folder in (RUST_OUT, WHISPER_OUT):
        if folder.exists():
            shutil.rmtree(folder)
    RUST_OUT.mkdir(parents=True)
    cargo_version = cargo(['--version']).stdout.strip()
    metadata = json.loads(cargo(['metadata', '--offline', '--locked', '--format-version', '1']).stdout)
    entries, sets, first_party, extras, feature_checks = collect_rust(metadata)
    whisper = collect_whisper()
    stats = {a: {'third_party': len(sets[a]['all']), 'linked': len(sets[a]['linked']),
                 'build_time': len(sets[a]['all']) - len(sets[a]['linked']),
                 'first_party': len(first_party[a])} for a in ARTIFACTS}
    stats.update({'union': len(entries), 'with_text': sum(1 for e in entries if e['files']),
                  'files': sum(len(e['files']) for e in entries),
                  'distribution': {a: distribution(entries, a) for a in ARTIFACTS}})
    index = {'schema': 1, 'generated_by': 'migration/l11b/collect_rust_licenses.py',
             'cargo_lock_sha256': LOCK_SHA256, 'cargo': cargo_version, 'target': TARGET,
             'artifacts': {a: {'features': (HOST_FEATURES or 'default（未启用 test-doubles）') if a == HOST else 'default',
                               'third_party': stats[a]['third_party'], 'linked': stats[a]['linked'],
                               'build_time': stats[a]['build_time'], 'first_party': first_party[a]}
                           for a in ARTIFACTS},
             'packages': [{k: e[k] for k in ('name', 'version', 'license', 'license_file', 'source', 'artifacts',
                                             'directory', 'files', 'native', 'flags')} for e in entries]}
    (RUST_OUT / 'INDEX.json').write_text(json.dumps(index, ensure_ascii=False, indent=2) + '\n', encoding='utf-8',
                                         newline='\n')
    write_readme(entries, stats, extras, cargo_version)
    flags = sorted({f for e in entries for f in e['flags']})
    report = {'cargo_lock_sha256': LOCK_SHA256, 'cargo': cargo_version, 'commands': sorted(set(COMMANDS)),
              'stats': stats, 'feature_checks': feature_checks, 'extras': extras,
              'flags': {f: flagged(entries, f) for f in flags},
              'copyleft': [{'package': f"{e['name']} {e['version']}", 'license': e['license'],
                            'artifacts': e['artifacts'], 'flags': e['flags']} for e in entries if e['copyleft']],
              'unusual': [{'package': f"{e['name']} {e['version']}", 'license': e['license'],
                           'ids': e['unusual'], 'artifacts': e['artifacts']} for e in entries if e['unusual']],
              'ids_without_text': {f"{e['name']} {e['version']}": e['ids_without_text']
                                   for e in entries if e['ids_without_text']},
              'native': [{'package': f"{e['name']} {e['version']}", 'artifacts': e['artifacts'], **e['native']}
                         for e in entries if e['native'] and (e['native']['source_files'] or e['native']['prebuilt']
                                                              or e['native']['nested_license_files'])],
              'whisper': whisper}
    REPORT.parent.mkdir(parents=True, exist_ok=True)
    REPORT.write_text(json.dumps(report, ensure_ascii=False, indent=2) + '\n', encoding='utf-8', newline='\n')
    if lock_hash() != LOCK_SHA256:
        raise SystemExit('运行后 Cargo.lock 哈希改变')
    print(json.dumps({'stats': {a: stats[a] for a in ARTIFACTS}, 'union': stats['union'],
                      'with_text': stats['with_text'], 'files': stats['files'],
                      'flags': {f: len(v) for f, v in report['flags'].items()},
                      'feature_checks': feature_checks,
                      'whisper_mismatches': len(whisper['manifest_mismatches']),
                      'whisper_notices': len(whisper['embedded_notices'])}, ensure_ascii=False))


if __name__ == '__main__':
    main()
