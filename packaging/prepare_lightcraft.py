"""Fetch or reuse the official macOS universal CLI and verify the pinned release checksum."""
from concurrent.futures import ThreadPoolExecutor
import hashlib
import os
from pathlib import Path
import re
import shutil
import time
from urllib.request import Request, urlopen
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
NAME = 'lightcraft-cli-0.21.1-macos-universal.zip'
URL = 'https://github.com/storytold/lightcraft/releases/download/v0.21.1/' + NAME
SHA256 = '58086b9d224d02b5ec9ed08e76da04ba1dc5d51d3c285cdea417358fa7ea06e2'
CACHE = ROOT / 'build' / 'dependencies'


def download():
    CACHE.mkdir(parents=True, exist_ok=True)
    archive = CACHE / NAME
    if archive.is_file():
        with archive.open('rb') as stream:
            if hashlib.file_digest(stream, 'sha256').hexdigest() == SHA256:
                return archive
    parts = CACHE / (NAME + '.parts')
    parts.mkdir(exist_ok=True)
    headers = {'Range': 'bytes=0-0', 'User-Agent': 'AIXKOM-build'}
    with urlopen(Request(URL, headers=headers), timeout=60) as reply:
        if reply.status == 200:
            with archive.open('wb') as out:
                shutil.copyfileobj(reply, out)
            total = 0
        else:
            total = int(reply.headers['Content-Range'].split('/')[-1])
    step = 1024 * 1024
    def part(start):
        end = min(start + step, total) - 1
        dest = parts / str(start)
        for attempt in range(6):
            offset = dest.stat().st_size if dest.exists() else 0
            if offset == end + 1 - start:
                return dest
            first = start + offset
            try:
                request = Request(URL, headers={**headers, 'Range': f'bytes={first}-{end}'})
                with urlopen(request, timeout=90) as reply:
                    if reply.headers.get('Content-Range', '').lower() != f'bytes {first}-{end}/{total}':
                        raise OSError('Unexpected GitHub release range')
                    with dest.open('ab') as out:
                        while chunk := reply.read(64 * 1024):
                            out.write(chunk)
            except OSError:
                if attempt == 5:
                    raise
                time.sleep(1 + attempt)
        if dest.stat().st_size != end + 1 - start:
            raise OSError('Incomplete release range')
        return dest
    if total:
        with ThreadPoolExecutor(max_workers=16) as pool, archive.open('wb') as out:
            for filename in pool.map(part, range(0, total, step)):
                with filename.open('rb') as stream:
                    shutil.copyfileobj(stream, out)
    with archive.open('rb') as stream:
        if hashlib.file_digest(stream, 'sha256').hexdigest() != SHA256:
            raise ValueError('LightCraft release checksum did not match')
    return archive


def main():
    path = download()
    with ZipFile(path) as archive:
        binaries = [info for info in archive.infolist() if Path(info.filename).name == 'lightcraft-cli']
        if len(binaries) != 1:
            raise ValueError('Expected one universal macOS CLI')
        for arch in ('arm64', 'x64'):
            target = ROOT / 'runtime' / ('mac-' + arch) / 'lightcraft' / 'lightcraft-cli'
            target.parent.mkdir(parents=True, exist_ok=True)
            with archive.open(binaries[0]) as src, target.open('wb') as out:
                shutil.copyfileobj(src, out)
            os.chmod(target, 0o755)
        print('Verified macOS universal CLI:', path, binaries[0].file_size, flush=True)


if __name__ == '__main__':
    main()
