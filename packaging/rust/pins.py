"""L11b-2r: compute the repository packaging/rust/release-pins.json, read-only.

Hashes <materials>/recording-tools/ffmpeg.exe, recording-tools/ffprobe.exe and
models/whisper/ggml-model.bin and prints the complete document (schema 2, the three external
pins, no `omitted`) to stdout as UTF-8 JSON with LF line endings. Nothing is written, ever. The
worker pin is not here: archive.py builds the worker and appends its pin to the disposable HEAD
copy only (L11c-2a).

    python -X utf8 -B -I packaging/rust/pins.py E:\\aixkom-materials
    python -X utf8 -B -I packaging/rust/pins.py E:\\aixkom-materials --compare packaging/rust/release-pins.json

A materials path that, after normalisation (case-insensitive, `/` or `\\`, trailing separators,
`.`/`..`, a `\\\\?\\` prefix), equals or lies under a red-line directory is rejected before any
filesystem access. Every existing component of the materials path, every folder between it and
each input file, and the three files themselves must be ordinary (no symbolic link or junction),
so a link cannot lead the read into a red line.
"""
import argparse
import hashlib
import json
import ntpath
import os
import stat
import sys
from pathlib import Path

# Red lines of the L11b-2 order: never read, written or listed.
RED_LINES = (
    'E:\\LiveClipStudio',
    'E:\\直播素材',
    'E:\\直播回放下载',
    'C:\\Users\\SampleUser\\AppData\\Local\\AIXKOM电商工具箱',
)
LOCAL_APP_NAME = 'AIXKOM电商工具箱'

# (kind, install-relative path, file under the materials directory). The external kinds of
# build.rs KINDS, in that order.
EXTERNALS = (
    ('ffmpeg', 'runtime/liveclip/bin/ffmpeg.exe', 'recording-tools/ffmpeg.exe'),
    ('ffprobe', 'runtime/liveclip/bin/ffprobe.exe', 'recording-tools/ffprobe.exe'),
    ('speech_model', 'runtime/liveclip/models/whisper/ggml-model.bin',
     'models/whisper/ggml-model.bin'),
)
SOURCE = 'gyan.dev 9.0.2-essentials_build（configure --enable-gpl --enable-version3，无 --enable-nonfree）'
APPROVAL = '参考摘要，未随源码分发。请自行核对来源和使用许可。'
VERSION = '9.0.2-essentials_build-www.gyan.dev'
LICENSE = 'GPL-3.0-or-later'
MODEL_SOURCE = '外部 Whisper 模型，来源和量化方式未核实'
MODEL_APPROVAL = '参考摘要，未随源码分发。请自行核对来源和使用许可。'
MODEL_LICENSE = '未核实，不随源码分发'
CHUNK = 1 << 20


def normalize(text):
    """Lexical, case-folded absolute Windows path without a trailing separator."""
    text = os.fspath(text)
    if not isinstance(text, str) or not text.strip() or '\0' in text:
        raise ValueError('素材目录路径为空或无效')
    text = text.strip().replace('/', '\\')
    for prefix in ('\\\\?\\', '\\\\.\\'):
        if text.startswith(prefix):
            text = text[len(prefix):]
            break
    full = ntpath.normcase(ntpath.normpath(ntpath.abspath(text)))
    drive, rest = ntpath.splitdrive(full)
    rest = rest.rstrip('\\')
    return drive + (rest or '\\')


def red_lines():
    lines = list(RED_LINES)
    local = os.environ.get('LOCALAPPDATA')
    if local:
        lines.append(ntpath.join(local, LOCAL_APP_NAME))
    return [normalize(line) for line in lines]


def red_line_of(path):
    """The red line `path` equals or lies under, or None. Purely lexical: touches nothing."""
    candidate = normalize(path)
    suffix = '\\appdata\\local\\' + LOCAL_APP_NAME.casefold()
    if candidate.endswith(suffix) or suffix + '\\' in candidate:
        return candidate[:candidate.index(suffix) + len(suffix)]
    for line in red_lines():
        if candidate == line or candidate.startswith(line.rstrip('\\') + '\\'):
            return line
    return None


def is_link(path):
    info = os.lstat(path)
    attributes = getattr(info, 'st_file_attributes', 0)
    return stat.S_ISLNK(info.st_mode) or bool(attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT)


def ordinary_root(materials):
    """The materials directory, checked: not a red line and no linked component."""
    line = red_line_of(materials)
    if line is not None:
        raise ValueError(f'素材目录路径落在红线目录 {line} 下，拒绝读取')
    root = Path(normalize(materials))
    for part in [*reversed(root.parents), root]:
        if part == Path(part.anchor):
            continue
        try:
            linked = is_link(part)
        except OSError as error:
            raise ValueError(f'素材目录不存在或不是目录：{root}（{error}）') from error
        if linked:
            raise ValueError(f'素材目录路径含符号链接或目录联接：{part}')
    if not root.is_dir():
        raise ValueError(f'素材目录不存在或不是目录：{root}')
    return root


def metadata(kind):
    """source, approval, (version,) license of one external kind, in output order."""
    if kind == 'speech_model':
        return {'source': MODEL_SOURCE, 'approval': MODEL_APPROVAL, 'license': MODEL_LICENSE}
    return {'source': SOURCE, 'approval': APPROVAL, 'version': VERSION, 'license': LICENSE}


def file_pin(root, kind, install_path, relative):
    parts = relative.split('/')
    path = root.joinpath(*parts)
    label = f'{kind}（{relative}）'
    folder = root
    for name in parts[:-1]:  # a junctioned models/ or recording-tools/ could point anywhere
        folder = folder / name
        try:
            linked = is_link(folder)
        except OSError as error:
            raise ValueError(f'{label} 不存在或无法读取（{error}）') from error
        if linked:
            raise ValueError(f'{label} 的上级目录是符号链接或目录联接：{folder}')
    try:
        info = os.lstat(path)
    except OSError as error:
        raise ValueError(f'{label} 不存在或无法读取（{error}）') from error
    if is_link(path) or not stat.S_ISREG(info.st_mode):
        raise ValueError(f'{label} 不是普通文件')
    digest = hashlib.sha256()
    size = 0
    with path.open('rb') as stream:
        while chunk := stream.read(CHUNK):
            digest.update(chunk)
            size += len(chunk)
    if size <= 0 or size != os.lstat(path).st_size or size != info.st_size:
        raise ValueError(f'{label} 长度为 0 或读取期间发生变化')
    return {'kind': kind, 'path': install_path, 'bytes': size,
            'sha256': digest.hexdigest().upper(), 'origin': 'external', **metadata(kind)}


def pins_document(materials):
    root = ordinary_root(materials)
    return {'schema': 2, 'artifacts': [file_pin(root, *item) for item in EXTERNALS]}


def render(document):
    return (json.dumps(document, ensure_ascii=False, indent=2) + '\n').encode('utf-8')


def main(argv=None, stdout=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('materials', help='素材目录，例如 E:\\aixkom-materials')
    parser.add_argument('--compare', metavar='FILE',
                        help='只读比对：FILE 与计算结果逐字节一致时退出码 0，否则 1')
    args = parser.parse_args(argv)
    stdout = stdout if stdout is not None else sys.stdout.buffer
    try:
        data = render(pins_document(args.materials))
    except ValueError as error:
        print(f'pins.py: {error}', file=sys.stderr)
        return 2
    if args.compare is None:
        stdout.write(data)
        stdout.flush()
        return 0
    try:
        same = Path(args.compare).read_bytes() == data
    except OSError as error:
        print(f'pins.py: 无法读取 {args.compare}（{error}）', file=sys.stderr)
        return 1
    print('pins.py: 一致' if same else 'pins.py: 不一致', file=sys.stderr)
    return 0 if same else 1


if __name__ == '__main__':
    sys.exit(main())
