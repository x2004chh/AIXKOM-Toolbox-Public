"""Download pinned CPython and native PyPI distributions into the build cache."""
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import shutil
import sys
import time
import urllib.request


LOCK = Path(__file__).with_name('dependencies.json')
PROJECT = LOCK.resolve().parents[2]
CACHE = PROJECT / 'build' / 'mac-downloads'
ARCHIVES = json.loads(LOCK.read_text(encoding='utf8'))


def sha(path):
    with path.open('rb') as src:
        return hashlib.file_digest(src,'sha256').hexdigest()


def transfer(url, dest, headers=None, expected=None):
    for attempt in range(4):
        try:
            request=urllib.request.Request(url, headers=dict(headers or {}, **{'User-Agent':'AIXKOM-macOS-builder'}))
            with urllib.request.urlopen(request,timeout=90) as response:
                if expected and response.headers.get('Content-Range')!=expected:
                    raise IOError(f'Range response mismatch for {dest.name}')
                with dest.open('wb') as file:
                    shutil.copyfileobj(response,file,262144)
            return
        except (TimeoutError,OSError):
            if attempt == 3:
                raise
            time.sleep(2**attempt)


def fetch(item):
    archive=CACHE / item['name']
    if archive.is_file() and sha(archive)==item['sha256']:
        return archive
    part=archive.with_name(archive.name+'.download')
    if item['kind']=='runtime':
        chunkdir=CACHE/'chunks'/item['name']
        chunkdir.mkdir(parents=True,exist_ok=True)
        request=urllib.request.Request(item['url'],headers={'Range':'bytes=0-0','User-Agent':'AIXKOM-macOS-builder'})
        with urllib.request.urlopen(request,timeout=80) as response:
            header=response.headers.get('Content-Range')
        if header:
            size=int(header.split('/')[-1]); step=1024*1024
            def piece(start):
                length=min(step,size-start)
                path=chunkdir/str(start)
                if not path.exists() or path.stat().st_size!=length:
                    end=start+length-1
                    transfer(item['url'],path,{'Range':f'bytes={start}-{end}'},f'bytes {start}-{end}/{size}')
                if path.stat().st_size!=length:
                    raise IOError(f'Archive fragment incomplete: {path}')
                return path
            with ThreadPoolExecutor(max_workers=8) as pool, part.open('wb') as file:
                for path in pool.map(piece,range(0,size,step)):
                    with path.open('rb') as src:
                        shutil.copyfileobj(src,file)
        else:
            transfer(item['url'],part)
    else:
        transfer(item['url'],part)
    if sha(part)!=item['sha256']:
        raise IOError(f'SHA-256 mismatch: {item["name"]}')
    part.replace(archive)
    print('Verified',archive.name,flush=True)
    return archive


if __name__=='__main__':
    CACHE.mkdir(parents=True,exist_ok=True)
    wanted={*sys.argv[1:],'all'} if len(sys.argv)>1 else {'all','arm64','x64'}
    if sys.platform=='win32':
        wanted.add('windows-builder')
    with ThreadPoolExecutor(max_workers=5) as pool:
        list(pool.map(fetch,[i for i in ARCHIVES if i['arch'] in wanted]))
