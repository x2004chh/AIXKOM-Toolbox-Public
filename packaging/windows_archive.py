"""Seal a PyInstaller folder release and run the extracted executable's offline checks."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from zipfile import ZIP_DEFLATED, ZipFile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'source'))
from app_version import APP_VERSION


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def main():
    version = APP_VERSION
    release_root = ROOT / '成品'
    folder = release_root / version / 'AIXKOMToolbox'
    manifest = folder / 'SHA256.json'
    exe = 'AIXKOMToolbox.exe'
    if not (folder / exe).is_file():
        raise FileNotFoundError(folder / exe)
    files = sorted(p for p in folder.rglob('*') if p.is_file() and p != manifest)
    expected = {p.relative_to(folder).as_posix(): digest(p) for p in files}
    manifest.write_text(json.dumps(expected, indent=2, ensure_ascii=False) + '\n', encoding='utf-8')
    archive = release_root / f'AIXKOM电商工具箱_{version}_Windows_x64.zip'
    candidate = archive.with_suffix('.partial')
    with ZipFile(candidate, 'w', ZIP_DEFLATED, compresslevel=5) as target:
        for file in [*files, manifest]:
            target.write(file, file.relative_to(folder.parent))
    build_dir = ROOT / 'build'
    build_dir.mkdir(exist_ok=True)
    report_file = build_dir / f'release-v{version.replace(".", "")}-self-test.json'
    with tempfile.TemporaryDirectory(prefix='verify-win-', dir=build_dir) as tmp:
        base = Path(tmp)
        with ZipFile(candidate) as zipped:
            zipped.extractall(base)
        copy = base / folder.name
        actual = {p.relative_to(copy).as_posix(): digest(p) for p in copy.rglob('*')
                  if p.is_file() and p.name != manifest.name}
        if actual != expected or digest(copy / manifest.name) != digest(manifest):
            raise ValueError('The extracted files differ from the packaged build')
        isolated = {**os.environ, 'TEMP': tmp, 'TMP': tmp, 'LOCALAPPDATA': tmp}
        result = base / 'result.json'
        subprocess.run([str(copy / exe), '--self-test', str(result)], cwd=copy, env=isolated,
                       check=True, timeout=180, creationflags=subprocess.CREATE_NO_WINDOW)
        report = json.loads(result.read_text(encoding='utf-8'))
        checks = ('ok', 'frozen', 'qianchuan_https_ready', 'grade_ok', 'grade_overlay_ok',
                  'content_anchor_ok', 'multi_watermark_ok', 'original_unchanged', 'liveclip_bundle_ok')
        if not all(report.get(check) is True for check in checks):
            raise ValueError(report)
        report_file.write_bytes(result.read_bytes())
    candidate.replace(archive)
    print(json.dumps({'archive': str(archive), 'bytes': archive.stat().st_size,
                      'sha256': digest(archive), 'verified_files': len(files) + 1}, ensure_ascii=False))


if __name__ == '__main__':
    main()
