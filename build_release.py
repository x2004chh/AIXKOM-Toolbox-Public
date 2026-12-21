"""Build the Windows folder release after publishing the worker and building the UI."""
from pathlib import Path
import hashlib
import os
import shutil
import ssl
import subprocess
import sys
import PyInstaller.__main__
from comtypes.client import GetModule
from PIL import Image, ImageDraw, ImageFont
from source.app_version import APP_VERSION

root = Path(__file__).resolve().parent
release_version = APP_VERSION
dist_path = root / '成品' / release_version
required = ('source/ui_dist/index.html', 'runtime/engine/Aixkom.Engine.exe',
            'runtime/lightcraft/lightcraft-cli.exe', 'licenses/lightcraft/NOTICE')
if not all((root / path).is_file() for path in required):
    raise SystemExit('Build ui and publish engine first. See build.ps1.')
with (root / 'runtime/lightcraft/lightcraft-cli.exe').open('rb') as stream:
    if hashlib.file_digest(stream, 'sha256').hexdigest() != '3c05bb500af6e220b741be8863fbaeacd463ccd2eb27905dd53673883e2a087c':
        raise SystemExit('Unexpected LightCraft CLI. Expected the signed Windows x64 v0.21.1 binary.')
if not list((root / 'source/ui_dist/assets').glob('ColorGrade-*.js')):
    raise SystemExit('Build the color grading UI before packaging.')
liveclip_archive = Path(os.environ.get(
    'AIXKOM_LIVECLIP_ARCHIVE',
    'dependencies/liveclip-studio.zip'))
if not liveclip_archive.is_file():
    raise SystemExit('Set AIXKOM_LIVECLIP_ARCHIVE to the verified LiveClip Studio 1.8.3 Windows portable ZIP.')
shutil.copy2(root / 'engine/rules/platform_rules.json', root / 'source/assets/platform_rules.json')
icon = root / 'source/assets/aixkom.ico'
im = Image.new('RGBA', (256, 256))
d = ImageDraw.Draw(im)
d.rounded_rectangle((5, 5, 251, 251), radius=54, fill='#191b21')
font = ImageFont.truetype('C:/Windows/Fonts/arialbd.ttf', 170)
d.text((53, 20), 'A', font=font, fill='#fafafa')
d.ellipse((179, 178, 203, 202), fill='#7de4dd')
im.save(icon, sizes=[(16,16),(24,24),(32,32),(48,48),(64,64),(128,128),(256,256)])
GetModule('UIAutomationCore.dll')
# This runtime loads its certificate policy from a file alongside ssl.py.
# Check the build interpreter first, then keep the same layout in the bundle.
ssl.create_default_context()
ssl_policy = Path(ssl.__file__).with_name('codex-rejected-cas.pem')
ssl_data = ['--add-data', f'{ssl_policy};.'] if ssl_policy.is_file() else []
PyInstaller.__main__.run([
    str(root / 'source/desktop.py'), '--noconfirm', '--onedir', '--windowed',
    '--name', 'AIXKOMToolbox', '--icon', str(icon),
    '--distpath', str(dist_path), '--workpath', str(root / 'build' / f'pyinstaller-{release_version}'),
    '--specpath', str(root / 'build'),
    '--add-data', f'{root / "source/ui_dist"};ui_dist',
    '--add-data', f'{root / "source/assets"};assets',
    *ssl_data,
    '--collect-all', 'webview', '--hidden-import', 'clr_loader',
    '--hidden-import', 'comtypes.gen.UIAutomationClient',
    '--exclude-module', 'tkinter', '--exclude-module', 'PyQt5',
    '--exclude-module', 'PyQt6', '--exclude-module', 'PySide2', '--exclude-module', 'PySide6',
])
release = dist_path / 'AIXKOMToolbox'
shutil.copytree(root / 'runtime/engine', release / '_internal/engine', dirs_exist_ok=True,
                ignore=shutil.ignore_patterns('*.pdb', '*.log'))
shutil.copytree(root / 'runtime/lightcraft', release / '_internal/lightcraft', dirs_exist_ok=True)
subprocess.run([sys.executable, str(root / 'packaging/liveclip_bundle.py'), str(liveclip_archive),
                str(release / '_internal/liveclip')], check=True)
for src, dest in [('docs/使用说明.md','使用说明.md'), ('docs/验证记录.md','验证记录.md'),
                  ('docs/千川批次存档与异常处理.md','千川批次存档与异常处理.md'),
                  ('THIRD_PARTY_NOTICES.txt','THIRD_PARTY_NOTICES.txt')]:
    if (root / src).is_file(): shutil.copy2(root / src, release / dest)
if (root / 'licenses').is_dir():
    shutil.copytree(root / 'licenses', release / 'licenses', dirs_exist_ok=True)
print('Release:', release)
