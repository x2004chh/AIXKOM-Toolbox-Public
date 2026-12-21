"""Run the production window and grade UI driver in a new local Windows profile."""
import argparse
import ctypes
from ctypes import wintypes as wt
import hashlib
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import time

from PIL import Image


PROJECT = Path(__file__).resolve().parents[1]


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def owned_window(pid):
    user = ctypes.WinDLL('user32', use_last_error=True)
    user.GetWindowThreadProcessId.argtypes = [wt.HWND, ctypes.POINTER(wt.DWORD)]
    user.IsWindowVisible.argtypes = [wt.HWND]
    user.GetClientRect.argtypes = [wt.HWND, ctypes.POINTER(wt.RECT)]
    user.ClientToScreen.argtypes = [wt.HWND, ctypes.POINTER(wt.POINT)]
    user.GetAncestor.argtypes = [wt.HWND, wt.UINT]
    user.GetAncestor.restype = wt.HWND
    user.WindowFromPoint.argtypes = [wt.POINT]
    user.WindowFromPoint.restype = wt.HWND
    callback = ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    windows = []
    # The Windows venv redirector can be the launched pid; the window then
    # belongs to its child Python process. Never sample a different app instance.
    class ProcessEntry(ctypes.Structure):
        _fields_ = [('dwSize', wt.DWORD), ('cntUsage', wt.DWORD), ('process', wt.DWORD),
                    ('defaultHeap', ctypes.c_size_t), ('module', wt.DWORD), ('threads', wt.DWORD),
                    ('parent', wt.DWORD), ('priority', wt.LONG), ('flags', wt.DWORD),
                    ('exe', wt.WCHAR * 260)]
    kernel = ctypes.WinDLL('kernel32', use_last_error=True)
    kernel.CreateToolhelp32Snapshot.restype = wt.HANDLE
    kernel.Process32FirstW.argtypes = [wt.HANDLE, ctypes.POINTER(ProcessEntry)]
    kernel.Process32NextW.argtypes = [wt.HANDLE, ctypes.POINTER(ProcessEntry)]
    kernel.CloseHandle.argtypes = [wt.HANDLE]
    snapshot = kernel.CreateToolhelp32Snapshot(2, 0)
    parents = {}
    try:
        entry = ProcessEntry()
        entry.dwSize = ctypes.sizeof(entry)
        exists = kernel.Process32FirstW(snapshot, ctypes.byref(entry))
        while exists:
            parents[entry.process] = entry.parent
            exists = kernel.Process32NextW(snapshot, ctypes.byref(entry))
    finally:
        kernel.CloseHandle(snapshot)
    eligible = {pid}
    while True:
        children = {child for child, parent in parents.items() if parent in eligible}
        if children <= eligible:
            break
        eligible.update(children)

    @callback
    def visit(hwnd, unused):
        owner = wt.DWORD()
        user.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        caption = ctypes.create_unicode_buffer(250)
        user.GetWindowTextW(hwnd, caption, len(caption))
        if owner.value in eligible and caption.value == 'AIXKOM 电商工具箱' and user.IsWindowVisible(hwnd):
            rect = wt.RECT()
            user.GetClientRect(hwnd, ctypes.byref(rect))
            windows.append((rect.right * rect.bottom, hwnd, rect))
        return True

    user.EnumWindows(visit, 0)
    return user, max(windows, key=lambda entry: entry[0]) if windows else None


def sample_pixel(args):
    ctypes.windll.user32.SetProcessDPIAware()
    user, found = owned_window(args.pid)
    if not found:
        raise RuntimeError('The tested application has no visible window')
    _, hwnd, rect = found
    user.SetWindowPos.argtypes = [wt.HWND, wt.HWND, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int, wt.UINT]
    # Only elevate this isolated QA window and only within its own lifetime.
    user.SetWindowPos(hwnd, wt.HWND(-1), 0, 0, 0, 0, 0x0013)
    time.sleep(.10)
    pt = wt.POINT(round(rect.right * args.x), round(rect.bottom * args.y))
    user.ClientToScreen(hwnd, ctypes.byref(pt))
    deadline = time.monotonic() + 3
    while user.GetAncestor(user.WindowFromPoint(pt), 2) != hwnd:
        if time.monotonic() >= deadline:
            observed = user.GetAncestor(user.WindowFromPoint(pt), 2)
            raise RuntimeError(f'Screen sample point {pt.x},{pt.y} not in QA window {hwnd}, '
                               f'owner at point {observed}, client {rect.right}x{rect.bottom}')
        user.SetWindowPos(hwnd, wt.HWND(-1), 0, 0, 0, 0, 0x0013)
        time.sleep(.10)
    gdi = ctypes.windll.gdi32
    gdi.GetPixel.argtypes = [wt.HDC, ctypes.c_int, ctypes.c_int]
    gdi.GetPixel.restype = wt.DWORD
    user.GetDC.restype = wt.HDC
    user.ReleaseDC.argtypes = [wt.HWND, wt.HDC]
    dc = user.GetDC(None)

    def pixel():
        p = gdi.GetPixel(dc, pt.x, pt.y)
        if p == 0xffffffff:
            raise RuntimeError('Failed to read screen pixel')
        return [p & 255, p >> 8 & 255, p >> 16 & 255]

    try:
        base = pixel()
        print(json.dumps({'ready': True, 'baseline': base}), flush=True)
        if sys.stdin.readline().strip() != 'go':
            raise RuntimeError('No sample trigger')
        if args.duration:
            previous = base
            events = []
            polling = []
            deadline = time.perf_counter() + args.duration
            while time.perf_counter() < deadline:
                actual = pixel()
                timestamp = time.time_ns() / 1_000_000
                polling.append(timestamp)
                if actual != previous:
                    events.append([timestamp, actual])
                    previous = actual
                time.sleep(.001)
            if user.GetAncestor(user.WindowFromPoint(pt), 2) != hwnd:
                raise RuntimeError('Test window was obscured')
            print(json.dumps({'events':events,'sampleCount':len(polling),
                              'maxPollGapMs':round(max(b-a for a,b in zip(polling,polling[1:])),2)}),flush=True)
            return
        start = time.perf_counter_ns()
        while (time.perf_counter_ns() - start) / 1e9 < 8:
            actual = pixel()
            if max(abs(a-b) for a,b in zip(base,actual)) >= 12:
                end = time.perf_counter_ns()
                if user.GetAncestor(user.WindowFromPoint(pt), 2) != hwnd:
                    raise RuntimeError('Test window was obscured')
                print(json.dumps({'first_ms': round((end-start)/1e6, 2), 'after': actual}), flush=True)
                return
            time.sleep(.001)
        raise TimeoutError('The sampled pixel never changed')
    finally:
        user.ReleaseDC(None, dc)


def run(args):
    ctypes.windll.user32.SetProcessDPIAware()
    qa = Path(tempfile.mkdtemp(prefix='grade-qa-', dir=PROJECT / 'build')).resolve()
    desktop = qa / 'profile' / 'AIXKOM电商工具箱'
    desktop.mkdir(parents=True)
    system = qa / 'system'
    system.mkdir()
    # Use the UI's output directory for both workflows without a native file dialog.
    (desktop / 'session.json').write_text(json.dumps({'output':str(qa / 'AIXKOM输出'),'items':[],'session':{}}),encoding='utf8')
    folders, originals = [], []
    sizes = ((480,640),(660,880)) if args.check_inline_watermark else ((1776,2368),(3072,4096))
    for width,height in sizes:
        folder = qa / f'货号{width}'
        source = folder / '细节' / '商品.jpg'
        source.parent.mkdir(parents=True)
        fixture = PROJECT / 'build' / 'lightcraft-eval' / 'fixtures' / folder.name / '细节' / source.name
        if args.check_inline_watermark:
            source = source.with_suffix('.png')
            level = 75 if width == sizes[0][0] else 90
            Image.new('RGB', (width,height), (level,level,level)).save(source)
        elif fixture.is_file():
            shutil.copyfile(fixture, source)
        else:
            Image.new('RGB',(width,height),(72,97,119)).save(source,quality=92)
        if args.continuous and width == 3072:
            destination = source.with_suffix('.png')
            with Image.open(source) as image:
                image.paste((94,76,57),(width//2-100,height//2-100,width//2+100,height//2+100))
                image.save(destination,compress_level=1)
            source.unlink()
            source = destination
        if args.continuous:
            for index in range(1,12):
                os.link(source, source.with_name(f'角度{index:02d}'+source.suffix))
        originals.append({'path': str(source),'sha256':digest(source),'width':width,'height':height})
        folders.append(str(folder))
    if args.check_inline_watermark:
        from native_grade_inline_watermark import seed_watermarks
        marks = seed_watermarks(qa, desktop)
    with socket.socket() as sock:
        sock.bind(('127.0.0.1',0))
        port = sock.getsockname()[1]
    # Applies only to the isolated test process and its own WebView2 profile.
    env = dict(os.environ, LOCALAPPDATA=str(qa/'profile'), WEBVIEW2_USER_DATA_FOLDER=str(qa/'webview'),
               WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=f'--remote-debugging-port={port} --remote-debugging-address=127.0.0.1',
               TEMP=str(system), TMP=str(system))
    command = [str(args.exe.resolve())] if args.exe else [sys.executable, str(PROJECT/'source'/'desktop.py')]
    report_path = qa / 'report.json'
    print(qa,flush=True)
    with (qa/'desktop.log').open('w',encoding='utf8') as logs:
        proc = subprocess.Popen(command, cwd=PROJECT, env=env, stdout=logs, stderr=logs)
        try:
            if args.match_official_size:
                deadline = time.monotonic() + 30
                while time.monotonic() < deadline:
                    user, found = owned_window(proc.pid)
                    if found:
                        user.ShowWindow.argtypes = [wt.HWND, ctypes.c_int]
                        user.ShowWindow(found[1], 3)  # Maximize only the isolated QA window.
                        break
                    time.sleep(.1)
                else:
                    raise RuntimeError('Could not maximize the QA window')
            connection = dict(qa=str(qa), pid=proc.pid, port=port, folders=folders, originals=originals,
                              desktop=command[0],python=sys.executable,packed=bool(args.exe),
                              matchOfficialSize=args.match_official_size,rendererCpuRate=args.renderer_cpu_rate,
                              serialPointer=args.serial_pointer)
            if args.check_inline_watermark:
                connection['watermarks'] = marks
            if args.exe:
                connection['exe_sha256'] = digest(args.exe.resolve())
                web = args.exe.resolve().parent / '_internal' / 'ui_dist'
                connection['ui_sha256'] = {item.relative_to(web).as_posix(): digest(item)
                                            for item in [web/'index.html', *sorted((web/'assets').glob('*.js'))]}
            config = qa / 'connection.json'
            config.write_text(json.dumps(connection,ensure_ascii=False),encoding='utf8')
            driver = 'native_grade_continuous.cjs' if args.continuous else 'native_grade.cjs'
            if args.check_color_controls:
                driver = 'native_grade_controls.cjs'
            if args.check_inline_watermark:
                driver = 'native_grade_inline_watermark.cjs'
            subprocess.run(['node',str(PROJECT/'tests'/driver),str(config)],cwd=PROJECT,check=True,timeout=300)
            report = json.loads(report_path.read_text(encoding='utf8'))
            assert report.get('ui_ok') if args.check_inline_watermark else report['ok']
            if args.check_color_controls:
                print(report_path,flush=True)
                return
            for o in originals:
                assert digest(Path(o['path']))==o['sha256']
            if args.check_inline_watermark:
                from native_grade_inline_watermark import verify_pixels
                verify_pixels(qa, connection, report)
                report['original_hashes_verified'] = True
                report['ok'] = True
                report_path.write_text(json.dumps(report,ensure_ascii=False,indent=2),encoding='utf8')
                print(report_path,flush=True)
                return
            if args.continuous:
                for measured in report['drags']:
                    with Image.open(measured['master']) as image:
                        color=image.convert('RGB').getpixel((image.width//2,image.height//2))
                    assert max(abs(a-b) for a,b in zip(color,measured['settled'])) <= 4, (color,measured['settled'])
                    measured['masterCenter'] = color
                report['original_hashes_and_displayed_final_colors_verified'] = True
                report_path.write_text(json.dumps(report,ensure_ascii=False,indent=2),encoding='utf8')
                print(report_path,flush=True)
                return
            for result in report['watermark']+report['compressor']:
                path=Path(result['path']).resolve()
                assert path.is_relative_to(qa/'AIXKOM输出'), path
                with Image.open(path) as image:
                    center=image.convert('RGB').getpixel((image.width//2,image.height//2))
                    assert center[0]>88 and center[1]>118 and center[2]>140, (path,center)
            report['decoded_export_pixels_and_original_hashes_ok']=True
            report_path.write_text(json.dumps(report,ensure_ascii=False,indent=2),encoding='utf8')
            print(report_path,flush=True)
        finally:
            if proc.poll() is None:
                user,found=owned_window(proc.pid)
                if found:
                    user.PostMessageW.argtypes=[wt.HWND,wt.UINT,wt.WPARAM,wt.LPARAM]
                    user.PostMessageW(found[1],0x10,0,0)
                try:proc.wait(12)
                except subprocess.TimeoutExpired:proc.terminate();proc.wait(10)


if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    actions=parser.add_subparsers(dest='action',required=True)
    launch=actions.add_parser('run')
    launch.add_argument('--exe',type=Path,help='Use a packaged EXE instead of source/desktop.py')
    launch.add_argument('--match-official-size',action='store_true',help='Match the official comparison image at 810 by 1080 physical screen pixels')
    launch.add_argument('--continuous',action='store_true',help='Measure dragging and switching photos in a batch of 24')
    launch.add_argument('--check-color-controls',action='store_true',help='Drag HSL and tone ranges, sample preview colors and verify the downstream PNG')
    launch.add_argument('--check-inline-watermark',action='store_true',help='Verify watermark settings, graded preview, single and multi-brand exports inside the grade page')
    launch.add_argument('--renderer-cpu-rate',choices=[1,4],type=int,default=1,
                        help='Throttle only the WebView renderer during the continuous benchmark')
    launch.add_argument('--serial-pointer',action='store_true',
                        help='Run two longer physical slider gestures, awaiting each CDP move')
    sampler=actions.add_parser('sample')
    sampler.add_argument('pid',type=int)
    sampler.add_argument('x',type=float)
    sampler.add_argument('y',type=float)
    sampler.add_argument('--duration',type=float,default=0,help='Trace all pixel changes over this many seconds')
    args=parser.parse_args()
    (run if args.action=='run' else sample_pixel)(args)
