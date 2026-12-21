"""Offline portable build. Invoke with the original recorder venv's python -IB,
after prepare.py. The output is a separate Python environment inside a NEW staging
directory. The original recorder, environment and stores are never modified.
Pass --verify after PyInstaller to validate both raw files and compressed modules.
"""
import argparse
import ast
import hashlib
import os
from pathlib import Path
import re
import shutil
import stat
import sys


# This is the audited StreamGet 4.0.10 layout. Match field names and offsets,
# never values. Refuse to guess when the dependency changes.
PATCH = {
    'acfun/live_stream.py': {23: ('cookie', 1)},
    'bilibili/live_stream.py': {33: ('cookie', 1)},
    'douyin/live_stream.py': {29: ('cookie', 1), 78: ('cookie', 1), 246: ('verifyFp', 1)},
    'douyin/utils.py': {19: ('cookie', 1), 25: ('cookie', 1), 85: ('cookie', 1),
                        114: ('verifyFp', 1), 120: ('msToken', 1)},
    'douyu/live_stream.py': {15: ('DEFAULT_DID', 1)},
    'haixiu/live_stream.py': {42: ('access_token', 1), 44: ('access_token', 1)},
    'piaopiao/live_stream.py': {32: ('token', 1)},
    'popkontv/live_stream.py': {100: ('Authorization', 1)},
    'tiktok/live_stream.py': {26: ('cookie', 1), 35: ('cookie', 1)},
    'twitcasting/live_stream.py': {30: ('cookie', 1)},
    'twitch/live_stream.py': {170: ('play_session_id', 2)},
    'weibo/live_stream.py': {17: ('default_cookie', 1)},
}


def scrub(path, edits, forbidden):
    data = path.read_text(encoding='utf-8-sig')
    lines = data.encode().splitlines(keepends=True)
    start = [0]
    for line in lines:
        start.append(start[-1] + len(line))
    changes = []
    counts = {}
    for node in ast.walk(ast.parse(data)):
        if not isinstance(node, ast.Constant) or not isinstance(node.value, str):
            continue
        if node.lineno not in edits or len(node.value) < 20:
            continue
        marker = edits[node.lineno][0]
        if marker.encode() not in lines[node.lineno - 1][:node.col_offset]:
            raise ValueError(f"Check field {path.name} line {node.lineno}")
        forbidden.add(node.value.encode())
        changes.append((start[node.lineno-1] + node.col_offset,
                        start[node.end_lineno-1] + node.end_col_offset))
        counts[node.lineno] = counts.get(node.lineno, 0) + 1
    if counts != {n: count for n, (_, count) in edits.items()}:
        raise ValueError("Review new StreamGet layout before building")
    result = data.encode()
    for a, b in sorted(changes, reverse=True):
        result = result[:a] + b"''" + result[b:]
    compile(result, path.name, 'exec')
    return result


def prepare(site, stage, replacements):
    if (stage/'dist').exists() or (stage/'build').exists():
        raise ValueError("Use a fresh stage")
    if not (stage/'native/Aix.Recorder.spec').is_file():
        raise ValueError("Run prepare.py first")
    env = stage / 'private-env'
    env.mkdir()
    (env/'Scripts').mkdir()
    for name in ('python.exe', 'pythonw.exe'):
        shutil.copyfile(Path(sys.prefix)/'Scripts'/name, env/'Scripts'/name)
    (env/'pyvenv.cfg').write_text(
        f'home = {sys.base_prefix}\ninclude-system-site-packages = false\n'
        f'version = {sys.version.split()[0]}\n', encoding='utf-8')
    target = env/'Lib/site-packages'
    for root, dirs, files in os.walk(site):
        here = Path(root)
        dirs[:] = [d for d in dirs if d not in ('__pycache__', 'pip', 'SelfTest')]
        for d in dirs:
            if (here/d).lstat().st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
                raise ValueError("Linked dependency directory")
        for f in files:
            orig = here/f
            if orig.suffix.lower() in ('.pyc', '.pyo') or f == 'direct_url.json':
                continue
            if orig.lstat().st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
                raise ValueError("Linked dependency file")
            dest = target/orig.relative_to(site)
            dest.parent.mkdir(exist_ok=True, parents=True)
            if orig in replacements:
                dest.write_bytes(replacements[orig])
            else:
                shutil.copyfile(orig, dest)
    print('Created isolated recorder environment with', len(replacements), 'sanitized files')


def verify(stage, forbidden, replacements):
    from PyInstaller.archive.readers import CArchiveReader
    root = stage/'dist/Aix.Recorder'
    checks = (
        rb'-----BEGIN (?:RSA |EC |OPENSSH |DSA |ENCRYPTED )?PRIVATE KEY-----',
        rb'(?i)(?:sessionid(?:_ss)?|ttwid|passport_csrf_token|sid_guard|auth_token)=[A-Za-z0-9%_+\-./=]{12,}',
        rb'(?i)[a-z]:[\\/]+users[\\/]+(?!administrator[\\/]|admini~1[\\/]|runneradmin[\\/]|<user>[\\/])[^\\/ \0]{2,24}[\\/]+(?:\.cargo|\.aix|AppData)',
    )
    compiled = tuple(re.compile(c) for c in checks)
    def safe(label, data):
        if not data:
            return
        if 'SelfTest' in label or any(pattern.search(data) for pattern in compiled) or any(x in data for x in forbidden):
            raise ValueError('Private or test material found in ' + label)
    for path, data in replacements.items():
        rel = path.relative_to(Path(sys.prefix)/'Lib/site-packages')
        if (root/'_internal'/rel).read_bytes() != data:
            raise ValueError('Unsanitized StreamGet source: ' + rel.as_posix())
    archive = CArchiveReader(str(root/'Aix.Recorder.exe'))
    for name in archive.toc:
        if name != 'PYZ.pyz':
            safe(name, archive.extract(name))
    pyz = archive.open_embedded_archive('PYZ.pyz')
    for name in pyz.toc:
        safe(name, pyz.extract(name, raw=True))
    for name in ('app.adapters.douyin', 'app.adapters.highest', 'app.services.quality_guard',
                 'app.adapters.douyin_cdp', 'streamget', 'Crypto.Cipher.AES'):
        if name not in pyz.toc:
            raise ValueError("Incomplete recorder package: " + name)
    digest = hashlib.sha256()
    files = sorted((p.relative_to(root).as_posix(), p) for p in root.rglob('*') if p.is_file())
    for name, path in files:
        if path.lstat().st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
            raise ValueError('Link in portable package')
        data = path.read_bytes()
        safe(name, data)
        digest.update(name.encode() + bytes(1) + hashlib.sha256(data).digest())
    print('Verified', len(files), 'files and', len(pyz.toc), 'modules', digest.hexdigest())
    (stage/'verified.sha256').write_text(digest.hexdigest(),encoding='ascii')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('stage', type=Path)
    parser.add_argument('--verify', action='store_true')
    args = parser.parse_args()
    stage = args.stage.resolve(strict=True)
    site = Path(sys.prefix)/'Lib/site-packages'
    if stage.is_relative_to(Path(sys.prefix)) or Path(sys.prefix).is_relative_to(stage):
        raise ValueError("Stage must be separate from original interpreter")
    if not (site/'streamget-4.0.10.dist-info').is_dir():
        raise ValueError("Requires the reviewed StreamGet version")
    forbidden, replacements = set(), {}
    for rel, edits in PATCH.items():
        path = site/'streamget/platforms'/rel
        replacements[path] = scrub(path, edits, forbidden)
    js = site/'streamget/js/haixiu.js'
    data = js.read_bytes()
    found = [s for s in forbidden if s in data]
    if len(found) != 1 or data.count(found[0]) != 1:
        raise ValueError("Review upstream JS before building")
    replacements[js] = data.replace(found[0], b'')
    if args.verify:
        verify(stage, forbidden, replacements)
    else:
        prepare(site, stage, replacements)


if __name__ == '__main__':
    main()
