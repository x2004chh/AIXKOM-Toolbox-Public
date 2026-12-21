"""A three-second Windows notification that leaves the working window active."""
import ctypes
import logging
import sys
import threading
import os
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter, ImageFont
from ctypes import wintypes as w


DISPLAY_MS = 3000


_display_lock = threading.Lock()


def _render_notice(title, message, theme='light', scale=1):
    dark = theme == 'dark'
    # Draw at double resolution so the same artwork remains crisp at fractional DPI.
    size = max(2, round(scale * 3))
    ink, muted = ('#f4f4f5', '#b4b6be') if dark else ('#25272b', '#555961')
    surface, border = ('#191b1f', '#3a3c43') if dark else ('#ffffff', '#e2e3e8')
    font_dir = Path(os.environ.get('WINDIR', 'C:/Windows')) / 'Fonts'
    def font(filename, height):
        return ImageFont.truetype(str(font_dir / filename), height * size)
    def box(coords):
        return tuple(round(v * size) for v in coords)
    width, height = 380, 132
    layer = Image.new('RGBA', (width*size, height*size))
    shadow = Image.new('RGBA', layer.size)
    ImageDraw.Draw(shadow).rounded_rectangle(box((9,10,371,124)), radius=14*size, fill=(0,0,0,63))
    layer = Image.alpha_composite(layer, shadow.filter(ImageFilter.GaussianBlur(4*size)))
    draw = ImageDraw.Draw(layer)
    draw.rounded_rectangle(box((8,6,372,120)),radius=14*size,fill=surface,outline=border,width=size)
    draw.rounded_rectangle(box((24,22,48,46)),radius=6*size,fill='#25272b',outline='#43454b',width=size)
    draw.text(box((36,34)), 'A', font=font('segoeuib.ttf',16),fill='white',anchor='mm')
    draw.ellipse(box((42,25,45.5,28.5)),fill='#ea527d')
    draw.text(box((57,34)), 'AIXKOM 电商工具箱', font=font('msyhbd.ttc',12),fill=muted,anchor='lm')
    head, body = font('msyhbd.ttc',17), font('msyh.ttc',13)
    def lines(text, style, maximum):
        result, line = [], ''
        for ch in ' '.join(str(text).split()):
            if draw.textlength(line+ch,font=style) > 329*size and line:
                result.append(line)
                line = ''
            line += ch
        if line:
            result.append(line)
        if len(result)>maximum:
            result=result[:maximum]
            tail=result[-1]
            while tail and draw.textlength(tail+'…',font=style)>329*size:
                tail=tail[:-1]
            result[-1]=tail+'…'
        return result
    for line in lines(title, head, 1):
        draw.text(box((24,56)),line,font=head,fill=ink,anchor='lt')
    for i,line in enumerate(lines(message,body,2)):
        draw.text(box((24,82+i*18)),line,font=body,fill=muted,anchor='lt')
    return layer.resize((round(width*scale),round(height*scale)), Image.Resampling.LANCZOS)


def _show(title, message, theme='light'):
    user = ctypes.WinDLL('user32', use_last_error=True)
    gdi = ctypes.WinDLL('gdi32', use_last_error=True)

    def api(dll, name, result, *arguments):
        fn = getattr(dll, name)
        fn.restype, fn.argtypes = result, arguments
        return fn

    class Monitor(ctypes.Structure):
        _fields_ = [('size', w.DWORD), ('bounds', w.RECT), ('work', w.RECT), ('flags', w.DWORD)]

    foreground = api(user,'GetForegroundWindow',w.HWND)()
    monitor = api(user,'MonitorFromWindow',w.HANDLE,w.HWND,w.DWORD)(foreground,1)
    area = Monitor()
    area.size = ctypes.sizeof(area)
    if not api(user,'GetMonitorInfoW',w.BOOL,w.HANDLE,ctypes.POINTER(Monitor))(monitor,ctypes.byref(area)):
        raise ctypes.WinError(ctypes.get_last_error())
    dpi = api(user,'GetDpiForWindow',w.UINT,w.HWND)(foreground) if hasattr(user,'GetDpiForWindow') else 96

    def px(value):
        return round(value * (dpi or 96) / 96)

    create = api(user,'CreateWindowExW',w.HWND,w.DWORD,w.LPCWSTR,w.LPCWSTR,w.DWORD,
                 ctypes.c_int,ctypes.c_int,ctypes.c_int,ctypes.c_int,w.HWND,w.HANDLE,w.HANDLE,ctypes.c_void_p)
    scale = min((dpi or 96)/96, (area.work.right-area.work.left)/380)
    image = _render_notice(title, message, theme, scale)
    width, height = image.size
    x, y = area.work.right-width-px(6), area.work.bottom-height-px(5)
    # Layered, click-through, no activation and no Alt-Tab entry.
    hwnd = create(0x08000000|0x80|0x8|0x80000|0x20,'STATIC',title,0x80000000,
                  x,y,width,height,None,None,None,None)
    if not hwnd:
        raise ctypes.WinError(ctypes.get_last_error())
    class Header(ctypes.Structure):
        _fields_ = [('size',w.DWORD),('width',w.LONG),('height',w.LONG),('planes',w.WORD),
                    ('bpp',w.WORD),('compression',w.DWORD),('bytes',w.DWORD),
                    ('xppm',w.LONG),('yppm',w.LONG),('used',w.DWORD),('important',w.DWORD)]
    class Blend(ctypes.Structure):
        _fields_ = [('operation',w.BYTE),('flags',w.BYTE),('alpha',w.BYTE),('format',w.BYTE)]
    dc = bitmap = old = None
    try:
        dc = api(gdi,'CreateCompatibleDC',w.HDC,w.HDC)(None)
        header = Header(ctypes.sizeof(Header), width, -height, 1, 32)
        bits = ctypes.c_void_p()
        bitmap = api(gdi,'CreateDIBSection',w.HANDLE,w.HDC,ctypes.POINTER(Header),w.UINT,
                     ctypes.POINTER(ctypes.c_void_p),w.HANDLE,w.DWORD)(
                         dc,ctypes.byref(header),0,ctypes.byref(bits),None,0)
        if not dc or not bitmap or not bits:
            raise ctypes.WinError(ctypes.get_last_error())
        old = api(gdi,'SelectObject',w.HANDLE,w.HDC,w.HANDLE)(dc,bitmap)
        pixels = image.convert('RGBa').tobytes('raw','BGRa')
        ctypes.memmove(bits, pixels, len(pixels))
        update = api(user,'UpdateLayeredWindow',w.BOOL,w.HWND,w.HDC,ctypes.POINTER(w.POINT),
                     ctypes.POINTER(w.SIZE),w.HDC,ctypes.POINTER(w.POINT),w.DWORD,
                     ctypes.POINTER(Blend),w.DWORD)
        if not update(hwnd,None,ctypes.byref(w.POINT(x,y)),ctypes.byref(w.SIZE(width,height)),dc,
                      ctypes.byref(w.POINT()),0,ctypes.byref(Blend(0,0,255,1)),2):
            raise ctypes.WinError(ctypes.get_last_error())
        show = api(user,'SetWindowPos',w.BOOL,w.HWND,w.HWND,ctypes.c_int,ctypes.c_int,
                   ctypes.c_int,ctypes.c_int,w.UINT)
        if not show(hwnd,-1,x,y,width,height,0x0010|0x0040):  # SWP_NOACTIVATE | SWP_SHOWWINDOW
            raise ctypes.WinError(ctypes.get_last_error())
        if not api(user,'SetTimer',ctypes.c_size_t,w.HWND,ctypes.c_size_t,w.UINT,ctypes.c_void_p)(hwnd,1,DISPLAY_MS,None):
            raise ctypes.WinError(ctypes.get_last_error())
        msg = w.MSG()
        get = api(user,'GetMessageW',ctypes.c_int,ctypes.POINTER(w.MSG),w.HWND,w.UINT,w.UINT)
        dispatch = api(user,'DispatchMessageW',ctypes.c_ssize_t,ctypes.POINTER(w.MSG))
        while get(ctypes.byref(msg),None,0,0)>0:
            if msg.hWnd==hwnd and msg.message==0x0113 and msg.wParam==1:  # WM_TIMER
                break
            dispatch(ctypes.byref(msg))
    finally:
        api(user,'DestroyWindow',w.BOOL,w.HWND)(hwnd)
        if old:
            api(gdi,'SelectObject',w.HANDLE,w.HDC,w.HANDLE)(dc,old)
        if bitmap:
            api(gdi,'DeleteObject',w.BOOL,w.HANDLE)(bitmap)
        if dc:
            api(gdi,'DeleteDC',w.BOOL,w.HDC)(dc)


def notify_task(title, message, theme='light'):
    if sys.platform!='win32':
        return

    def display():
        try:
            with _display_lock:
                _show(str(title),str(message),theme)
        except (OSError, ValueError):
            logging.getLogger(__name__).exception('Could not display the task completion notice')

    threading.Thread(target=display,name='qianchuan-notification',daemon=True).start()
