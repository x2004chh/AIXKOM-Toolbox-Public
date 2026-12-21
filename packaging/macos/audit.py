"""Read Apple Mach-O headers and CodeDirectory page hashes without executing code."""
import hashlib
import json
from pathlib import Path
import plistlib
import posixpath
import stat
import struct
import zipfile


MAGICS={b'\xce\xfa\xed\xfe',b'\xcf\xfa\xed\xfe',b'\xca\xfe\xba\xbe',b'\xca\xfe\xba\xbf'}
CPUS={'arm64':0x100000c,'x64':0x1000007}


def slice_for(data,cpu):
    if data[:4] in (b'\xca\xfe\xba\xbe',b'\xca\xfe\xba\xbf'):
        wide=data[:4]==b'\xca\xfe\xba\xbf'
        size=32 if wide else 20
        for idx in range(struct.unpack_from('>I',data,4)[0]):
            p=8+idx*size
            if struct.unpack_from('>I',data,p)[0]==cpu:
                offset,length=struct.unpack_from('>QQ' if wide else '>II',data,p+8)
                return memoryview(data)[offset:offset+length]
        return None
    if struct.unpack_from('<I',data,4)[0]==cpu:
        return memoryview(data)


def codedir(data,signature,special_files=None,expected_cdhash=None):
    p,length=signature
    blob=data[p:p+length]
    if len(blob)<12 or struct.unpack_from('>I',blob)[0]!=0xfade0cc0:
        return 'unsupported-signature-format'
    verified=0
    matched_cdhash=False
    for i in range(struct.unpack_from('>I',blob,8)[0]):
        _,index=struct.unpack_from('>II',blob,12+i*8)
        cd=blob[index:]
        if struct.unpack_from('>I',cd)[0]!=0xfade0c02:
            continue
        if special_files and not struct.unpack_from('>I',cd,12)[0]&0x2:
            return 'expected-ad-hoc-application-signature'
        hash_offset=struct.unpack_from('>I',cd,16)[0]
        slots,limit=struct.unpack_from('>II',cd,28)
        digest_size,algorithm,_,shift=struct.unpack_from('4B',cd,36)
        func={1:hashlib.sha1,2:hashlib.sha256,3:hashlib.sha256,4:hashlib.sha384}.get(algorithm)
        if not func:
            continue
        cd_size=struct.unpack_from('>I',cd,4)[0]
        if expected_cdhash and func(cd[:cd_size]).digest()[:20]==expected_cdhash:
            matched_cdhash=True
        for slot,file in (special_files or {}).items():
            special_slots=struct.unpack_from('>I',cd,24)[0]
            start=hash_offset-slot*digest_size
            if (slot>special_slots or start<0 or
                    cd[start:start+digest_size]!=func(file).digest()[:digest_size]):
                return 'invalid-special-slot-'+str(slot)
        step=(1<<shift) if shift else limit
        if not step or slots!=(limit+step-1)//step or limit>len(data):
            return 'unsupported-page-layout'
        for n in range(slots):
            a=hash_offset+n*digest_size
            if func(data[step*n:min(step*(n+1),limit)]).digest()[:digest_size]!=cd[a:a+digest_size]:
                return 'invalid-page-hash'
        verified+=1
    if expected_cdhash and not matched_cdhash:
        return 'invalid-resource-cdhash'
    return 'verified-code-pages' if verified else 'no-supported-code-directory'


def inspect_native(raw,cpu,special_files=None,expected_cdhash=None):
    data=slice_for(raw,cpu)
    if data is None:
        raise ValueError('Missing requested Mach-O CPU slice')
    count=struct.unpack_from('<I',data,16)[0]
    pos=32 if bytes(data[:4])==b'\xcf\xfa\xed\xfe' else 28
    deps=[]; runpaths=[]; signature=None; minimum=0
    for i in range(count):
        kind,length=struct.unpack_from('<II',data,pos)
        cmd=kind&0x7fffffff
        if length<8 or pos+length>len(data):
            raise ValueError('Invalid Mach-O load command')
        if cmd in (0xc,0x18,0x1f,0x23,0x1c):
            offset=struct.unpack_from('<I',data,pos+8)[0]
            name=bytes(data[pos+offset:pos+length]).split(b'\x00',1)[0].decode('utf8')
            (runpaths if cmd==0x1c else deps).append(name)
        if cmd==0x1d:
            signature=struct.unpack_from('<II',data,pos+8)
        if cmd in (0x24,0x32):
            minimum=struct.unpack_from('<I',data,pos+(8 if cmd==0x24 else 12))[0]
        pos+=length
    return {'min_os':'.'.join(map(str,(minimum>>16,(minimum>>8)&255,minimum&255))),
            'min_os_code':minimum,'dependencies':deps,'runpaths':runpaths,
            'signature':codedir(data,signature,special_files,expected_cdhash) if signature else 'absent'}


def verify(archive,arch):
    contents='AIXKOMToolbox.app/Contents'
    resources=contents+'/Resources'
    site=resources+'/lib/python3.12/site-packages'
    with zipfile.ZipFile(archive) as z:
        original=z.namelist()
        names=set(original)
        if len(names)!=len(original) or z.testzip() is not None:
            raise ValueError('Duplicate or corrupt ZIP member')
        plist=plistlib.loads(z.read(contents+'/Info.plist'))
        launcher=contents+'/MacOS/'+plist['CFBundleExecutable']
        cli=resources+'/app/lightcraft/lightcraft-cli'
        engine=resources+'/app/engine/Aixkom.Engine'
        for required in (launcher,contents+'/MacOS/python',cli,engine):
            info=z.getinfo(required)
            if info.external_attr>>16&0o111==0:
                raise ValueError(f'Missing execute permission: {required}')
        for suffix in ('__boot__.py','lib/python3.12/encodings/__init__.py',
                       '使用说明.md','验证记录.md',
                       'app/desktop.py','app/ui_dist/index.html',
                       'app/assets/默认水印.png','app/assets/platform_rules.json'):
            z.getinfo(resources+'/'+suffix)
        for suffix in ('objc/__init__.py','AppKit/__init__.py','WebKit/__init__.py','Security/__init__.py',
                       'Quartz/__init__.py','webview/platforms/cocoa.py','PIL/Image.py','proxy_tools/__init__.py','bottle.py'):
            z.getinfo(site+'/'+suffix)
        for file in ('libhostfxr.dylib','libhostpolicy.dylib','libcoreclr.dylib','libOpenCvSharpExtern.dylib',
                     'libSkiaSharp.dylib','Aixkom.Engine.dll','Models/haarcascade_frontalface_default.xml'):
            z.getinfo(resources+'/app/engine/'+file)
        config=json.loads(z.read(resources+'/app/engine/Aixkom.Engine.runtimeconfig.json'))
        frameworks=[f['name'] for f in config['runtimeOptions'].get('includedFrameworks',[])]
        deps=json.loads(z.read(resources+'/app/engine/Aixkom.Engine.deps.json'))
        if 'Microsoft.NETCore.App' not in frameworks or not deps['runtimeTarget']['name'].endswith('/osx-'+arch):
            raise ValueError('Incorrect bundled .NET runtime configuration')
        drop_util=z.read(site+'/webview/util.py')
        cocoa=z.read(site+'/webview/platforms/cocoa.py')
        if (b"item[0] == file['name']" not in drop_util or
                b"file['pywebviewFullPath'] = path[0][1]" not in drop_util or
                b'os.path.basename(os.path.normpath(file_path))' not in cocoa):
            raise ValueError('Missing Cocoa native-path compatibility fixes')
        seal=z.read(contents+'/_CodeSignature/CodeResources')
        files2=plistlib.loads(seal)['files2']
        secured=set()
        nested_hashes={}
        for file,record in files2.items():
            if isinstance(record,dict) and 'cdhash' in record:
                nested_hashes[contents+'/'+file]=record['cdhash']
                continue
            if not isinstance(record,dict) or 'hash2' not in record:
                continue
            with z.open(contents+'/'+file) as src:
                if hashlib.file_digest(src,'sha256').digest()!=record['hash2']:
                    raise ValueError(f'Bundle CodeResources SHA-256 mismatch: {file}')
            secured.add(contents+'/'+file)
        if any(n.startswith(resources+'/') and n not in secured for n in names):
            raise ValueError('Resources missing from signed bundle manifest')
        if contents+'/MacOS/python' not in nested_hashes:
            raise ValueError('Python helper missing from signed bundle manifest')
        objects={}
        for name in names:
            mode=z.getinfo(name).external_attr>>16
            if stat.S_ISLNK(mode):
                resolved=posixpath.normpath(posixpath.join(posixpath.dirname(name),z.read(name).decode()))
                if resolved not in names and not any(n.startswith(resolved+'/') for n in names):
                    raise ValueError(f'Unresolved bundle symlink: {name} -> {resolved}')
            with z.open(name) as stream:
                if stream.read(4) not in MAGICS:
                    continue
                try:
                    special={1:z.read(contents+'/Info.plist'),3:seal} if name==launcher else None
                    objects[name]=inspect_native(z.read(name),CPUS[arch],special,nested_hashes.get(name))
                except Exception as exc:
                    raise ValueError(f'{name}: {exc}') from exc
        for file in (launcher,cli,engine,contents+'/MacOS/python',contents+'/Frameworks/libpython3.12.dylib'):
            if file not in objects:
                raise ValueError(f'Expected Mach-O missing: {file}')
        invalid=[];unresolved=[]
        for name,info in objects.items():
            working=posixpath.dirname(name)
            program=posixpath.dirname(
                engine if name.startswith(posixpath.dirname(engine)+'/') else
                cli if name.startswith(posixpath.dirname(cli)+'/') else launcher
            )
            def resolve(path):
                for prefix,base in [('@loader_path',working),('@executable_path',program)]:
                    if path==prefix or path.startswith(prefix+'/'):
                        return posixpath.normpath(posixpath.join(base,path[len(prefix):].lstrip('/')))
                return path
            if info['signature']!='verified-code-pages':
                invalid.append([name,info['signature']])
            for lib in info['dependencies']:
                if lib.startswith(('/usr/lib/','/System/Library/')):
                    continue
                if resolve(lib) in names:
                    continue
                if lib.startswith('@rpath/'):
                    tail=lib.removeprefix('@rpath/')
                    if any(posixpath.normpath(posixpath.join(resolve(p),tail)) in names for p in info['runpaths']):
                        continue
                unresolved.append([name,lib])
        if invalid or unresolved:
            raise ValueError(f'Invalid Mach-O code pages: {invalid}. Unresolved non-system libraries: {unresolved}')
        release_minimum=max((i['min_os_code'] for i in objects.values()),default=0)
        requested=tuple(int(x) for x in plist['LSMinimumSystemVersion'].split('.'))
        os_min=tuple(release_minimum>>n&255 for n in (16,8,0))
        if (*requested,0,0)[:3]<os_min:
            raise ValueError(f'Minimum version in Info.plist too low for {os_min}')
        with Path(archive).open('rb') as file:
            digest=hashlib.file_digest(file,'sha256').hexdigest()
        return {'arch':arch,'version':plist['CFBundleVersion'],'files':len(names),'mach_o_objects':len(objects),
                'code_pages_verified':sum(info['signature']=='verified-code-pages' for info in objects.values()),
                'sha256':digest,'zip_bytes':Path(archive).stat().st_size,'minimum_os':plist['LSMinimumSystemVersion'],
                'ad_hoc_bundle_seal_verified':True,'sealed_resource_files_verified':len(secured),
                'native':objects,'apple_developer_id_and_notarization':False,'macos_launched':False}
