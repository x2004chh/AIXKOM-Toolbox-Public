"""Restrict legacy UI Automation to one verified, toolbox-owned window."""
import ctypes
import os
from contextlib import contextmanager
from contextvars import ContextVar
from ctypes import wintypes

_target = ContextVar('qianchuan_owned_surface', default=None)


def owned_handle():
    target = _target.get()
    if target is None:
        return None
    hwnd = int(target['hwnd'])
    pid = wintypes.DWORD()
    ctypes.windll.user32.GetWindowThreadProcessId(wintypes.HWND(hwnd), ctypes.byref(pid))
    if not hwnd or pid.value != os.getpid() or int(target['pid']) != pid.value:
        raise RuntimeError('千川专用后台窗口已关闭，请在工具箱重新连接专用会话。')
    return hwnd


def owned_page():
    target=_target.get()
    if target is None:
        return None
    owned_handle()
    return target.get('page')


@contextmanager
def use_owned_surface(target):
    token = _target.set(target)
    try:
        owned_handle()
        yield target
    finally:
        _target.reset(token)

