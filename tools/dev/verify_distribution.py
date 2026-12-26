"""Check an explicit clean export, never export the private Git history or a user's data."""
import argparse, hashlib, os, subprocess, zipfile
from pathlib import Path, PurePosixPath
from tempfile import TemporaryDirectory

ROOT=Path(__file__).resolve().parents[2]
SOURCES=('crates/','src-tauri/','ui/src/','tools/dev/','Cargo.lock','Cargo.toml')
BAD={bytes.fromhex(x) for x in ('cc72ead6c1289deeefdc4156c49a6fb3cda7053c9d364a942f545662f9e3bd43','8f116bfe98e648ef966a37f79f1925d20ed5b561bdd159ef57f8263d1f0af165')}
def check(name,data,public=True):
    p=PurePosixPath(name.replace('\\','/'))
    if any(x in ('.git','..','browser-profile','node_modules','target') for x in p.parts) or ('douyin-publish' in p.parts and not name.startswith('ui/src/modules/douyin-publish/')) or p.suffix.lower() in ('.dpapi','.sqlite','.sqlite3','.db','.pem','.pfx','.key','.bundle','.lnk','.env','.log'):
        raise ValueError('private entry '+name)
    if hashlib.sha256(data).digest() in BAD or any(t in data for t in BAD):
        raise ValueError('private portrait '+name)
    tokens=Path(os.environ['AIXKOM_PRIVATE_IDENTIFIERS']).read_text('utf8').splitlines()
    if not tokens or not all(tokens):raise ValueError("private deny list missing")
    if public:
        tokens+=['C:'+sep+'Users'+sep for sep in ('/','\\')]+['E:'+sep+'A codex' for sep in ('/','\\')]
    lower=data.lower()
    for t in tokens:
        if any(t.encode(enc).lower() in lower for enc in ('utf8','utf-16le')):
            raise ValueError('private identifier or path '+name)
def audit(folder,allowed):
    seen=set()
    for f in folder.rglob('*'):
        if f.is_symlink() or getattr(f.stat(),'st_file_attributes',0)&1024:raise ValueError('link')
        if not f.is_file():continue
        n=f.relative_to(folder).as_posix()
        if n not in allowed:raise ValueError('not listed '+n)
        check(n,f.read_bytes())
        seen.add(n)
    if seen!=allowed:raise ValueError('incomplete manifest')
def main():
    ap=argparse.ArgumentParser()
    ap.add_argument('--stage',action='store_true')
    ap.add_argument('--manifest',type=Path)
    ap.add_argument('--folder',type=Path)
    ap.add_argument('--zip',type=Path)
    a=ap.parse_args()
    if a.stage:
        def git(*args):return subprocess.check_output(['git',*args],cwd=ROOT)
        for line in git('diff','--cached','--name-only','--diff-filter=ACMR','-z').decode().split('\0'):
            if line:check(line,git('show',':'+line))
    elif a.manifest and a.folder and a.zip:
        allowed=set(a.manifest.read_text('utf8').splitlines())
        audit(a.folder,allowed)
        with TemporaryDirectory() as d, zipfile.ZipFile(a.zip) as z:
            seen=set()
            for item in z.infolist():
                n=item.filename
                if item.is_dir():continue
                if n not in allowed or n.casefold() in seen or '\\' in n or ':' in n or n.startswith('/') or '..' in PurePosixPath(n).parts:raise ValueError('invalid entry')
                seen.add(n.casefold())
                b=z.read(item)
                check(n,b)
                if b!=(a.folder/n).read_bytes():raise ValueError('changed '+n)
                p=Path(d)/n
                p.parent.mkdir(parents=True,exist_ok=True)
                p.write_bytes(b)
            audit(Path(d),allowed)
    else:ap.error('use --stage or --manifest allow.txt --folder clean-export --zip release.zip')
    print('PASS distribution privacy checks')
if __name__=='__main__':main()
