"""Activate the existing Windows toolbox for this user and data directory."""
import ctypes
import hashlib
import mmap
import os
import struct
import threading
from ctypes import wintypes as wt
from pathlib import Path


if os.name == 'nt':
    import _winapi

    kernel = ctypes.WinDLL('kernel32', use_last_error=True)
    user = ctypes.WinDLL('user32', use_last_error=True)
    security = ctypes.WinDLL('advapi32', use_last_error=True)

    def signature(function, result, *args):
        function.restype = result
        function.argtypes = args
        return function

    create_event = signature(kernel.CreateEventW, wt.HANDLE, wt.LPVOID, wt.BOOL, wt.BOOL, wt.LPCWSTR)
    create_mutex = signature(kernel.CreateMutexW, wt.HANDLE, wt.LPVOID, wt.BOOL, wt.LPCWSTR)
    signal = signature(kernel.SetEvent, wt.BOOL, wt.HANDLE)
    release = signature(kernel.ReleaseMutex, wt.BOOL, wt.HANDLE)
    allow_focus = signature(user.AllowSetForegroundWindow, wt.BOOL, wt.DWORD)
    iconic = signature(user.IsIconic, wt.BOOL, wt.HWND)
    restore = signature(user.ShowWindowAsync, wt.BOOL, wt.HWND, ctypes.c_int)
    foreground = signature(user.SetForegroundWindow, wt.BOOL, wt.HWND)
    window_pid = signature(user.GetWindowThreadProcessId, wt.DWORD, wt.HWND, ctypes.POINTER(wt.DWORD))
    process_token = signature(security.OpenProcessToken, wt.BOOL, wt.HANDLE, wt.DWORD, ctypes.POINTER(wt.HANDLE))
    token_info = signature(security.GetTokenInformation, wt.BOOL, wt.HANDLE, ctypes.c_int, wt.LPVOID, wt.DWORD,
                           ctypes.POINTER(wt.DWORD))
    sid_length = signature(security.GetLengthSid, wt.DWORD, wt.LPVOID)


def _checked(result):
    if not result:
        raise ctypes.WinError(ctypes.get_last_error())
    return result


def _key(root):
    token = wt.HANDLE()
    _checked(process_token(_winapi.GetCurrentProcess(), 8, ctypes.byref(token)))  # TOKEN_QUERY
    try:
        size = wt.DWORD()
        token_info(token, 1, None, 0, ctypes.byref(size))  # TokenUser
        info = ctypes.create_string_buffer(_checked(size.value))
        _checked(token_info(token, 1, info, len(info), ctypes.byref(size)))
        sid = ctypes.c_void_p.from_buffer(info).value
        user_id = ctypes.string_at(sid, _checked(sid_length(sid)))
    finally:
        _winapi.CloseHandle(token.value)
    path = os.path.normcase(str(Path(root).resolve())).encode('utf-8')
    return 'Local\\AIXKOM.Toolbox.' + hashlib.sha256(user_id+b'\0'+path).hexdigest()


class DesktopInstance:
    def __init__(self, root):
        self.key = _key(root)
        self.events = []
        self.mutex = None
        self.owner_state = None
        self.primary = False
        self.closed = False
        self.listener = None
        self.guard = threading.Lock()

    def __enter__(self):
        try:
            # Both signals exist before anyone can win the mutex. A request made
            # during application startup stays signalled until the UI can consume it.
            for name in (None, self.key + '.qianchuan', self.key + '.activate'):
                self.events.append(_checked(create_event(None, name is None, False, name)))
            self.owner_state = mmap.mmap(-1, 8, tagname=self.key + '.owner')
            self.mutex = _checked(create_mutex(None, False, self.key + '.instance'))
            return self
        except BaseException:
            self.close()
            raise

    def acquire_or_activate(self, qianchuan):
        result = _winapi.WaitForSingleObject(self.mutex, 0)
        while result == _winapi.WAIT_TIMEOUT and struct.unpack_from('<I', self.owner_state, 4)[0]:
            # An accepted close releases the mutex. A vetoed close (for example,
            # minimizing a running batch) clears the flag and accepts activation.
            result = _winapi.WaitForSingleObject(self.mutex, 120)
        if result in (_winapi.WAIT_OBJECT_0, _winapi.WAIT_ABANDONED_0):
            self.primary = True
            struct.pack_into('<II', self.owner_state, 0, os.getpid(), 0)
            return True
        if result != _winapi.WAIT_TIMEOUT:
            raise OSError('Windows 未能确认当前工具箱实例。')
        pid, = struct.unpack_from('<I', self.owner_state)
        if pid:
            allow_focus(pid)
        _checked(signal(self.events[1 if qianchuan else 2]))
        return False

    def set_closing(self, value):
        struct.pack_into('<I', self.owner_state, 4, int(value))

    def listen(self, activate):
        with self.guard:
            if self.closed or self.listener is not None:
                return
            self.listener = threading.Thread(target=self._listen, args=(activate,), daemon=True,
                                             name='Toolbox desktop activation')
            self.listener.start()

    def _listen(self, activate):
        try:
            while not self.closed:
                index = _winapi.WaitForMultipleObjects(self.events, False, _winapi.INFINITE)
                if self.closed or index == 0:
                    return
                while not self.closed:
                    try:
                        activate(index == 1)
                        break
                    except Exception:
                        # A WebView reload can briefly remove its native/JS receiver.
                        if _winapi.WaitForSingleObject(self.events[0], 500) == 0:
                            return
        finally:
            with self.guard:
                self._close_events()

    def _close_events(self):
        for handle in self.events:
            _winapi.CloseHandle(handle)
        self.events.clear()

    def close(self):
        with self.guard:
            if self.closed:
                return
            self.closed = True
            if self.listener and self.listener.is_alive() and self.events:
                signal(self.events[0])
            elif not self.listener:
                self._close_events()
        if self.primary:
            struct.pack_into('<I', self.owner_state, 0, 0)
            release(self.mutex)
        if self.mutex:
            _winapi.CloseHandle(self.mutex)
        if self.owner_state:
            self.owner_state.close()

    def __exit__(self, *unused):
        self.close()


def activate_window(window, qianchuan):
    hwnd = window.native.Handle.ToInt64()
    pid = wt.DWORD()
    if not window_pid(hwnd, ctypes.byref(pid)) or pid.value != os.getpid():
        return
    if iconic(hwnd):
        restore(hwnd, 9)  # SW_RESTORE also remembers a previously maximized window.
    window.show()
    foreground(hwnd)
    if qianchuan:
        window.evaluate_js("window.aixkomOpenQianchuan=true; window.dispatchEvent(new Event('aixkom-open-qianchuan'))")
