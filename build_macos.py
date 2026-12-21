"""Assemble a standalone Finder application from verified, platform-native artifacts.

First run packaging/macos/fetch_dependencies.py arm64, build the Vite UI, and
publish runtime/mac-arm64/{engine,lightcraft}. The host need not run macOS.
"""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path, PurePosixPath
import plistlib
import posixpath
import stat
import sys
import subprocess
import tarfile
import tempfile
import zipfile

from PIL import Image
from source.app_version import APP_VERSION

ROOT=Path(__file__).resolve().parent
CACHE=ROOT/'build/mac-downloads'
PACKAGING=ROOT/'packaging/macos'
APP='AIXKOMToolbox.app/Contents'
RES=APP+'/Resources'
SITE=RES+'/lib/python3.12/site-packages'
VERSION=APP_VERSION.removesuffix('.0')
LAUNCHER='AIXKOMToolbox'


def archive_name(name):
    p=PurePosixPath(name)
    if p.is_absolute() or '..' in p.parts or '\\' in name or ':' in name:
        raise ValueError(f'Unexpected archive member: {name}')
    return p.as_posix()


def entry(target,name,data,mode=0o644):
    member=zipfile.ZipInfo(archive_name(name))
    member.create_system=3
    member.external_attr=(mode if stat.S_IFMT(mode) else stat.S_IFREG|mode)<<16
    target.writestr(member,data,compress_type=zipfile.ZIP_DEFLATED,compresslevel=5)


def add_tree(target,folder,prefix,executable_names=()):
    for p in sorted(folder.rglob('*')):
        if not p.is_file() or p.name.endswith(('.pyc','.pdb','.log')):
            continue
        entry(target,prefix+'/'+p.relative_to(folder).as_posix(),p.read_bytes(),0o755 if p.name in executable_names else 0o644)


def verify_hash(file,row):
    with file.open('rb') as stream:
        actual=hashlib.file_digest(stream,'sha256').hexdigest()
    if actual!=row['sha256']:
        raise ValueError(f'Official input SHA-256 mismatch: {file}')


def add_python(target,source):
    with tarfile.open(source,'r:gz') as tar:
        for item in tar:
            path=PurePosixPath(archive_name(item.name))
            if not path.parts or path.parts[0]!='python' or item.isdir():
                continue
            tail=PurePosixPath(*path.parts[1:]).as_posix()
            if tail=='bin/python3.12':
                # py2app resolves this helper from its own bundle and sets PYTHONHOME
                # to Contents/Resources when the helper is a regular executable.
                entry(target,APP+'/MacOS/python',tar.extractfile(item).read(),0o755)
                continue
            if tail=='lib/libpython3.12.dylib':
                # The native launcher resolves relative runtime paths through the
                # Cocoa private-frameworks URL. Keep that standard directory present.
                entry(target,APP+'/Frameworks/libpython3.12.dylib',tar.extractfile(item).read(),0o755)
                continue
            if not tail.startswith(('lib/','licenses/','share/')) or '/__pycache__/' in tail:
                continue
            if tail.startswith('lib/python3.12/site-packages/'):
                continue
            if item.issym():
                if posixpath.isabs(item.linkname) or not posixpath.normpath(posixpath.join(RES,tail,'..',item.linkname)).startswith(RES+'/'):
                    raise ValueError(f'Unexpected tar link {item.name}')
                # Materialize relocatable manual/pkg-config aliases, allowing signing
                # on a Windows volume without privileged symlink creation.
                entry(target,RES+'/'+tail,tar.extractfile(item).read(),0o644)
            elif item.isfile() or item.islnk():
                entry(target,RES+'/'+tail,tar.extractfile(item).read(),item.mode&0o777)


def mac_webview_sources(name,data):
    """Cocoa already decodes the NSURL. Preserve literal percent sequences and folder names."""
    replacements={
        'webview/util.py':[
            (b"urllib.parse.unquote(item[0]) == file['name']",b"item[0] == file['name']"),
            (b'urllib.parse.unquote(path[0][1])',b'path[0][1]'),
        ],
        'webview/platforms/cocoa.py':[
            (b'os.path.basename(os.path.dirname(file_path))',b'os.path.basename(os.path.normpath(file_path))'),
        ],
    }
    for old,new in replacements.get(name,()):
        if data.count(old)!=1:
            raise ValueError(f'Upstream pywebview drag-and-drop implementation changed: {name}')
        data=data.replace(old,new,1)
    return data


def add_dist(target,file,row,arch):
    if row['kind']=='runtime':
        add_python(target,file)
    elif row['kind']=='source':
        # proxy_tools is a pure Python module published only as an sdist.
        with tarfile.open(file) as tar:
            member=next(p for p in tar if p.name.endswith('/proxy_tools/__init__.py'))
            entry(target,SITE+'/proxy_tools/__init__.py',tar.extractfile(member).read())
    else:
        with zipfile.ZipFile(file) as dist:
            if row['kind']=='launcher':
                name='main-arm64' if arch=='arm64' else 'main-x86_64'
                entry(target,APP+'/MacOS/'+LAUNCHER,dist.read('py2app/apptemplate/prebuilt/'+name),0o755)
                license_name=next(n for n in dist.namelist() if n.endswith('/licenses/LICENSE.txt'))
                entry(target,RES+'/licenses/py2app/LICENSE.txt',dist.read(license_name))
                return
            for member in dist.infolist():
                n=archive_name(member.filename)
                if member.is_dir() or n.startswith('webview/lib/WebBrowserInterop') or n.endswith(('.dll','.exe','.pdb')):
                    continue
                if '.data/' in n:
                    if '.data/purelib/' in n or '.data/platlib/' in n:
                        n=n.split('.data/',1)[1].split('/',1)[1]
                    else:
                        continue
                data=dist.read(member)
                if row['name'].startswith('pywebview-'):
                    data=mac_webview_sources(n,data)
                entry(target,SITE+'/'+n,data,0o755 if n.endswith(('.so','.dylib')) else 0o644)


def seal(archive,arch,audit,signer):
    """Ad-hoc sign native children as needed, then seal the complete bundle."""
    if sys.platform=='win32':
        verifier=CACHE/signer['name']
        verify_hash(verifier,signer)
        with zipfile.ZipFile(verifier) as tools:
            executable=next(n for n in tools.namelist() if n.endswith('/rcodesign.exe') or n=='rcodesign.exe')
            binary=CACHE/'rcodesign.exe'
            binary.write_bytes(tools.read(executable))
        child=[str(binary),'sign']
        outer=child+['--shallow']
    elif sys.platform=='darwin':
        child=outer=['/usr/bin/codesign','--force','--sign','-','--timestamp=none']
    else:
        raise RuntimeError('A Windows or macOS builder is required to sign the application')
    rebuilt=archive.with_suffix('.sealed')
    # A short workspace-relative path avoids long redirected AppContainer temp paths.
    with tempfile.TemporaryDirectory(prefix='mac-',dir=ROOT/'build') as scratch, zipfile.ZipFile(archive) as previous:
        base=Path(scratch).resolve()
        bundle=base/APP.split('/')[0]
        previous.extractall(base)
        for info in previous.infolist():
            member=base.joinpath(*PurePosixPath(info.filename).parts)
            mode=info.external_attr>>16
            if sys.platform=='darwin':
                member.chmod(mode&0o777)
            with member.open('rb') as f:
                if f.read(4) not in audit.MAGICS:
                    continue
            native=audit.inspect_native(member.read_bytes(),audit.CPUS[arch])
            if native['signature']!='verified-code-pages':
                subprocess.run([*child,str(member)],check=True)
        subprocess.run([*outer,str(bundle)],check=True)
        original={i.filename:i.external_attr>>16 for i in previous.infolist()}
        with zipfile.ZipFile(rebuilt,'w') as signed:
            for f in sorted(base.rglob('*')):
                if f.is_file():
                    name=f.relative_to(base).as_posix()
                    entry(signed,name,f.read_bytes(),original.get(name,0o644))
    rebuilt.replace(archive)


def check_release_payload(archive,tools):
    """Verify shipping UI, Python, licenses and both native workers against their build inputs."""
    inputs=[]
    for folder,prefix in [(ROOT/'source/ui_dist','app/ui_dist'),(ROOT/'source/assets','app/assets'),
                          (tools/'engine','app/engine'),(tools/'lightcraft','app/lightcraft'),(ROOT/'licenses','licenses')]:
        for path in folder.rglob('*'):
            if path.is_file() and not path.name.endswith(('.pyc','.pdb','.log')):
                inputs.append((path,prefix+'/'+path.relative_to(folder).as_posix()))
    inputs.extend((p,'app/'+p.name) for p in (ROOT/'source').glob('*.py'))
    inputs.extend((ROOT/f,Path(f).name) for f in ('THIRD_PARTY_NOTICES.txt','docs/使用说明.md','docs/验证记录.md'))
    with zipfile.ZipFile(archive) as z:
        for src,dest in inputs:
            with src.open('rb') as local,z.open(RES+'/'+dest) as published:
                if hashlib.file_digest(local,'sha256').digest()!=hashlib.file_digest(published,'sha256').digest():
                    raise ValueError(f'Published item differs from current build input: {src}')
    return len(inputs)


def build(arch):
    deps=json.loads((PACKAGING/'dependencies.json').read_text(encoding='utf8'))
    signer=next(r for r in deps if r['kind']=='signer')
    deps=[r for r in deps if r['arch'] in ('all',arch)]
    for dep in deps:
        verify_hash(CACHE/dep['name'],dep)
    tools=ROOT/'runtime'/('mac-'+arch)
    for f in [tools/'lightcraft/lightcraft-cli',tools/'engine/Aixkom.Engine',ROOT/'source/ui_dist/index.html']:
        if not f.is_file():
            raise FileNotFoundError(f)
    release=ROOT/'成品/macOS'/VERSION
    release.mkdir(parents=True,exist_ok=True)
    final=release/f'AIXKOM电商工具箱_{VERSION}_macOS_{arch}.zip'
    candidate=final.with_suffix('.partial')
    plist={
        'CFBundleName':'AIXKOM 电商工具箱','CFBundleDisplayName':'AIXKOM 电商工具箱',
        'CFBundleIdentifier':'com.aixkom.ecommerce.toolbox','CFBundleExecutable':LAUNCHER,
        'CFBundlePackageType':'APPL','CFBundleInfoDictionaryVersion':'6.0',
        'CFBundleShortVersionString':APP_VERSION,'CFBundleVersion':APP_VERSION,
        'CFBundleIconFile':'AIXKOM.icns','NSHighResolutionCapable':True,
        'NSPrincipalClass':'NSApplication','LSMinimumSystemVersion':'14.0',
        'LSEnvironment':{'PYTHONDONTWRITEBYTECODE':'1','PYTHONNOUSERSITE':'1'},
        'PyExecutableName':'python','PyMainFileNames':['__boot__'],'PyResourcePackages':[],
        'PyRuntimeLocations':['@executable_path/../Frameworks/libpython3.12.dylib'],
        'NSAppTransportSecurity':{'NSAllowsLocalNetworking':True},
    }
    with zipfile.ZipFile(candidate,'w') as target:
        entry(target,APP+'/Info.plist',plistlib.dumps(plist))
        entry(target,APP+'/PkgInfo',b'APPL????')
        icon=io.BytesIO()
        with Image.open(ROOT/'source/assets/aixkom.ico') as im:
            im.convert('RGBA').save(icon,format='ICNS')
        entry(target,RES+'/AIXKOM.icns',icon.getvalue())
        entry(target,RES+'/__boot__.py',(PACKAGING/'__boot__.py').read_bytes())
        for dep in deps:
            add_dist(target,CACHE/dep['name'],dep,arch)
        for module in sorted((ROOT/'source').glob('*.py')):
            entry(target,RES+'/app/'+module.name,module.read_bytes())
        for n in ('assets','ui_dist'):
            add_tree(target,ROOT/'source'/n,RES+'/app/'+n)
        add_tree(target,tools/'engine',RES+'/app/engine',('Aixkom.Engine','createdump'))
        add_tree(target,tools/'lightcraft',RES+'/app/lightcraft',('lightcraft-cli',))
        add_tree(target,ROOT/'licenses',RES+'/licenses')
        for f in ('THIRD_PARTY_NOTICES.txt','docs/使用说明.md','docs/验证记录.md'):
            entry(target,RES+'/'+Path(f).name,(ROOT/f).read_bytes())
    from importlib.util import module_from_spec,spec_from_file_location
    spec=spec_from_file_location('mac_archive_audit',PACKAGING/'audit.py')
    audit=module_from_spec(spec);spec.loader.exec_module(audit)
    seal(candidate,arch,audit,signer)
    result=audit.verify(candidate,arch)
    result['payload_files_equal_to_inputs']=check_release_payload(candidate,tools)
    candidate.replace(final)
    result['archive']=final.name
    (ROOT/'build'/f'mac-release-{arch}.json').write_text(json.dumps(result,ensure_ascii=False,indent=2),encoding='utf8')
    print(final,flush=True)
    print(json.dumps({k:v for k,v in result.items() if k not in ('native','architectures')},ensure_ascii=False))


if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch',choices=['arm64','x64'],default='arm64')
    build(parser.parse_args().arch)
