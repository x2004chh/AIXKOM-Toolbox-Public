"""Build a private, self-contained migration ZIP from a verified Windows release.

Only the copy is changed. SQLite is snapshotted with its backup API while the
installed app may remain open. Windows-bound login secrets are not exported.
"""
from __future__ import annotations

import argparse
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
from datetime import datetime, timezone
from zipfile import ZIP_DEFLATED, ZipFile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'source'))
from app_version import APP_VERSION

JSON_DATA = (
    'preferences.json', 'session.json', 'history.json', 'last_job.json',
    'import_folders.json', 'platform_rules.json', 'watermark_presets.json',
    'watermarks.json', 'qianchuan-legacy-selections-v1.json',
)
DATA_FOLDERS = ('watermarks', '修图副本', 'LightCraft')
SOURCE_FOLDERS = ('source', 'ui', 'tests', 'engine', 'packaging', 'docs', 'licenses')
SOURCE_FILES = (
    'README.md', 'CLAUDE_HANDOFF.md', 'requirements-build.txt',
    'build.ps1', 'build_release.py', 'build_macos.py',
    'THIRD_PARTY_NOTICES.txt', '.gitignore',
)
IGNORED = {'node_modules', '__pycache__', '.pytest_cache', '.git', '.dotnet-home', '.nuget', '.cache', 'bin', 'obj'}


def digest(path):
    with Path(path).open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def write_json(path, value):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')


def read_stable_json(path):
    """Reject a changing or incomplete JSON file instead of archiving partial data."""
    path = Path(path)
    if path.is_symlink() or not path.is_file():
        raise ValueError(f'Invalid data file: {path.name}')
    for _ in range(4):
        before = path.stat()
        content = path.read_bytes()
        after = path.stat()
        if (before.st_mtime_ns, before.st_size) == (after.st_mtime_ns, after.st_size):
            return json.loads(content.decode('utf-8-sig'))
    raise RuntimeError(f'Data changed repeatedly while copying: {path.name}')


def copy_tree(source, target, *, source_code=False):
    source, target = Path(source), Path(target)
    if source.is_symlink():
        raise ValueError(f'Symbolic links are not included: {source}')
    target.mkdir(parents=True, exist_ok=True)
    for path in sorted(source.iterdir()):
        if source_code and (path.name in IGNORED or path.suffix in {'.pyc', '.pyo', '.log'}):
            continue
        if path.is_symlink() or (hasattr(path, 'is_junction') and path.is_junction()):
            raise ValueError(f'Linked paths are not included: {path}')
        out = target / path.name
        if path.is_dir():
            copy_tree(path, out, source_code=source_code)
        elif path.is_file():
            shutil.copy2(path, out)


def database_summary(database):
    with closing(sqlite3.connect(Path(database).resolve().as_uri() + '?mode=ro', uri=True)) as db:
        integrity = db.execute('PRAGMA integrity_check').fetchone()[0]
        if integrity != 'ok':
            raise ValueError('SQLite integrity check failed')
        tables = [row[0] for row in db.execute(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name"
        )]
        counts = {name: db.execute('SELECT COUNT(*) FROM "' + name.replace('"', '""') + '"').fetchone()[0]
                  for name in tables}
    return {'integrity': integrity, 'table_counts': counts}


def snapshot_database(source, target):
    target = Path(target)
    target.parent.mkdir(parents=True, exist_ok=True)
    with closing(sqlite3.connect(Path(source).resolve().as_uri() + '?mode=ro', uri=True)) as origin:
        with closing(sqlite3.connect(target)) as copied:
            origin.backup(copied)
    return database_summary(target)


def snapshot_data(source, target):
    source, target = Path(source).resolve(), Path(target).resolve()
    if target == source or target.is_relative_to(source) or source.is_relative_to(target):
        raise ValueError('Migration data must be outside the installed data directory')
    target.mkdir(parents=True, exist_ok=True)
    copied_json = []
    for name in JSON_DATA:
        if (source / name).is_file():
            write_json(target / name, read_stable_json(source / name))
            copied_json.append(name)
    for name in DATA_FOLDERS:
        if (source / name).is_dir():
            copy_tree(source / name, target / name)
    # A verified account hint contains no cookie or token; actual login is renewed
    # on the destination machine through the official UI.
    hint = source / '千川专用会话' / 'verified.json'
    if hint.is_file():
        write_json(target / '千川专用会话' / 'verified.json', read_stable_json(hint))
    db_summary = snapshot_database(source / 'qianchuan.sqlite3', target / 'qianchuan.sqlite3')
    image_count, copied_images, missing_images = 0, {}, []
    session_path = target / 'session.json'
    if session_path.is_file():
        session = read_stable_json(session_path)
        for item in session.get('items', []):
            if not isinstance(item, dict) or not item.get('path'):
                continue
            original = Path(item['path']).resolve()
            image_count += 1
            # Internal editable image copies and imported files both travel with
            # this package. Keep original-root references for startup relocation.
            if original.is_relative_to(source) and (target / original.relative_to(source)).is_file():
                continue
            if not original.is_file():
                missing_images.append({'id': item.get('id'), 'name': item.get('name', original.name)})
                continue
            key = os.path.normcase(str(original))
            if key not in copied_images:
                safe_name = hashlib.sha256(str(original).encode('utf-8')).hexdigest()[:16] + original.suffix.lower()
                rel = Path('imported-assets') / safe_name
                (target / rel).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(original, target / rel)
                copied_images[key] = rel
            item['path'] = str(source / copied_images[key])
            # These are import navigation hints, not product names or categories.
            if item.get('import_root'):
                item['import_root'] = str(source / 'imported-assets')
        session['output'] = str(source / 'exports')
        write_json(session_path, session)
    (target / 'exports').mkdir(exist_ok=True)
    if missing_images:
        raise ValueError('Current image source files are missing: ' + json.dumps(missing_images, ensure_ascii=False))
    return {
        'snapshot_at': datetime.now(timezone.utc).isoformat(),
        'json_files': copied_json, 'current_images': image_count,
        'copied_external_images': len(copied_images), 'database': db_summary,
        'login_transfer': 'Official login required on a different Windows machine',
        'historical_export_files': 'Records retained; external historical output folders not copied',
    }


def copy_source(root, target):
    for name in SOURCE_FOLDERS:
        if (root / name).is_dir():
            copy_tree(root / name, target / name, source_code=True)
    for name in SOURCE_FILES:
        if (root / name).is_file():
            target.mkdir(parents=True, exist_ok=True)
            shutil.copy2(root / name, target / name)
    for name in ('engine', 'lightcraft'):
        copy_tree(root / 'runtime' / name, target / 'runtime' / name)


def write_instructions(base, snapshot):
    text = f'''AIXKOM 电商工具箱 {APP_VERSION} 迁移包

一、在另一台 Windows 电脑上使用
1. 完整解压此 ZIP 到有写入权限的普通目录，例如 D:\\AIXKOM工具箱。
2. 双击“打开工具箱.cmd”，或运行“成品\\AIXKOMToolbox\\AIXKOMToolbox.exe”。
3. 商品清单、排除记录、货号、抖音号、计划设置、批次和回执均从随包数据恢复。
4. 这是便携版本。今后移动或备份时，请保留整个目录，尤其是 portable.json 和 portable-data。

数据快照时间（UTC）：{snapshot['snapshot_at']}
当前图片清单：{snapshot['current_images']} 张，原图/修图副本已随包复制。
新导出文件默认保存到：成品\\AIXKOMToolbox\\portable-data\\exports。
历史任务及导出路径记录保留，原电脑其他目录中的历史导出文件未打包。

二、首次换电脑登录
千川、抖店网页登录和 API 授权由 Windows / 官方平台保护，无法保证复制后免登录。
此包不导出浏览器 Cookie、API 密钥或 Windows 绑定的授权令牌。
在新电脑完成一次官方登录/授权后，可继续使用已有商品、设置、批次和回执。
原批次不会自动发布，恢复时仍需核对投放户和待处理范围；待回执项不会重复创建。
运行环境为 Windows 10/11 x64 和 Microsoft Edge WebView2 Runtime。

三、新版使用顺序
登录与接入 → 查漏 → 筛选与排除 → 计划设置 → 批量建计划。
网页登录、API、混合模式可以明确选择；混合模式查漏用两路、建计划用网页。
同投放户切换接入方式保留商品选择；不同投放户及批次分别保存。

四、源码与校验
源码目录包含 Python、React 前端、图片引擎源码、测试、构建脚本、锁定依赖和 Windows 引擎。
修改源码不会自动改变已打包 EXE。重新构建方法见“源码修改与打包.txt”。
迁移快照摘要见 migration-snapshot.json，文件 SHA256 清单见 SHA256.json。
本压缩包是个人数据副本，请仅在你管理的电脑保存。
'''
    (base / '迁移与启动说明.txt').write_text(text, encoding='utf-8-sig')
    (base / '源码修改与打包.txt').write_text('''源码修改与打包

成品无需安装 Python 或 Node.js。以下仅供后续修改源码时使用。
1. 在“源码”目录按 requirements-build.txt 建立 Python 虚拟环境并安装依赖。
2. 安装兼容 ui/package.json 的 Node.js，在 ui 目录运行 npm ci，再运行 npm run build。
3. 未修改图片引擎时，可复用 runtime/engine 和 runtime/lightcraft；运行 python build_release.py。
4. 如修改 engine 下的 C# 源码，安装该项目要求的 .NET SDK，使用 build.ps1 重建。
5. 验证：python -m unittest discover -s tests -p "test_*.py"；ui 目录 node --test tests/*.test.mjs。
   浏览器界面测试还需 Playwright 与 Chromium：npm install --no-save playwright；npx playwright install chromium。
   如使用本机 Chrome，可设置 CHROMIUM_EXECUTABLE。缺少浏览器依赖的用例会跳过，不算通过。
6. 发布前运行 python packaging/windows_archive.py，验证完整解压后的 EXE。

重要源码：
ui/src/Qianchuan.jsx：五步流程与 API / 网页方式切换。
ui/src/QianchuanWorkflow.jsx：步骤导航与接入页。
source/desktop.py：桌面桥接、启动与批次调度。
source/portable_data.py：便携数据目录和迁移路径。
packaging/migration_bundle.py：成品、源码和本机数据迁移打包。

真实线上发布和离线测试分开；不要用实际投放户执行自动化回归。
''', encoding='utf-8-sig')
    (base / '打开工具箱.cmd').write_text(
        '@echo off\nchcp 65001 >nul\nstart "" "%~dp0成品\\AIXKOMToolbox\\AIXKOMToolbox.exe"\n',
        encoding='utf-8', newline='\r\n')


def file_manifest(folder):
    return {p.relative_to(folder).as_posix(): digest(p) for p in sorted(folder.rglob('*'))
            if p.is_file() and p != folder / 'SHA256.json'}


def build_bundle(root, source_data):
    version = APP_VERSION
    release = root / '成品' / version / 'AIXKOMToolbox'
    if not (release / 'AIXKOMToolbox.exe').is_file():
        raise FileNotFoundError('Build and verify the Windows release first')
    output = root / '成品' / f'AIXKOM电商工具箱_{version}_源码成品数据迁移包.zip'
    candidate = output.with_suffix('.partial')
    name = f'AIXKOM电商工具箱_{version}_迁移包'
    build = root / 'build'
    build.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='migration-stage-', dir=build) as stage_dir:
        stage = Path(stage_dir) / name
        executable_dir = stage / '成品' / 'AIXKOMToolbox'
        copy_tree(release, executable_dir)
        # The regular release's manifest does not describe portable data. The
        # outer manifest below covers the complete, exact migration distribution.
        (executable_dir / 'SHA256.json').unlink(missing_ok=True)
        copy_source(root, stage / '源码')
        evidence = stage / '验收记录'
        evidence.mkdir()
        for original, title in (
            ('qa-1931-python-tests.log', '后端回归.txt'),
            ('qa-1931-ui-tests-final.log', '前端测试.txt'),
            ('qa-1931-portable-tests.log', '便携数据测试.txt'),
            ('qa-1931-migration-tests.log', '迁移脚本测试.txt'),
            (f'release-v{version.replace(".", "")}-self-test.json', '成品离线自检.json'),
        ):
            if (build / original).is_file():
                shutil.copy2(build / original, evidence / title)
        snapshot = snapshot_data(source_data, executable_dir / 'portable-data')
        write_json(executable_dir / 'portable.json', {
            'format': 'aixkom-toolbox-portable', 'version': 1,
            'data_directory': 'portable-data', 'source_data_root': str(source_data.resolve()),
        })
        write_instructions(stage, snapshot)
        write_json(stage / 'migration-snapshot.json', {'version': APP_VERSION, **snapshot})
        expected = file_manifest(stage)
        write_json(stage / 'SHA256.json', expected)
        with ZipFile(candidate, 'w', ZIP_DEFLATED, compresslevel=5) as archive:
            for p in sorted(stage.rglob('*')):
                if p.is_file():
                    archive.write(p, p.relative_to(stage.parent))
        with tempfile.TemporaryDirectory(prefix='migration-verify-', dir=build) as verify_dir:
            verify = Path(verify_dir)
            with ZipFile(candidate) as archive:
                archive.extractall(verify)
            unpacked = verify / name
            if file_manifest(unpacked) != expected:
                raise ValueError('Migration extraction differs from the manifest')
            app = unpacked / '成品' / 'AIXKOMToolbox'
            if database_summary(app / 'portable-data' / 'qianchuan.sqlite3') != snapshot['database']:
                raise ValueError('Migration database differs from snapshot')
            report = verify / 'portable-check.json'
            env = {**os.environ, 'LOCALAPPDATA': str(verify / 'isolated-appdata'),
                   'TEMP': str(verify), 'TMP': str(verify)}
            subprocess.run([str(app / 'AIXKOMToolbox.exe'), '--portable-check', str(report)],
                           cwd=verify, env=env, check=True, timeout=90,
                           creationflags=subprocess.CREATE_NO_WINDOW)
            checks = json.loads(report.read_text(encoding='utf-8'))
            if not checks.get('ok'):
                raise ValueError('Portable EXE check failed: ' + json.dumps(checks, ensure_ascii=False))
            write_json(build / f'migration-v{version.replace(".", "")}-portable-check.json', checks)
        candidate.replace(output)
        result = {'archive': str(output), 'bytes': output.stat().st_size,
                  'sha256': digest(output), 'verified_files': len(expected) + 1,
                  'version': APP_VERSION, **snapshot}
        write_json(build / f'migration-v{version.replace(".", "")}-report.json', result)
    print(json.dumps(result, ensure_ascii=False))
    return result


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--data-root', type=Path,
                        default=Path(os.environ.get('LOCALAPPDATA', '')) / 'AIXKOM电商工具箱')
    args = parser.parse_args()
    build_bundle(ROOT, args.data_root)


if __name__ == '__main__':
    main()
