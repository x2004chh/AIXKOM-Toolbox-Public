import ctypes
import queue
import sys
import threading
import time
import unittest
import uuid
from ctypes import wintypes
from pathlib import Path

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))


@unittest.skipUnless(sys.platform=='win32','Windows task notice')
class NoticeTests(unittest.TestCase):
    def test_three_second_nonactivating_window_on_an_unshown_desktop(self):
        from windows_task_notice import _show
        user=ctypes.WinDLL('user32',use_last_error=True)
        handle=wintypes.HANDLE
        user.CreateDesktopW.argtypes=(wintypes.LPCWSTR,wintypes.LPCWSTR,ctypes.c_void_p,wintypes.DWORD,wintypes.DWORD,ctypes.c_void_p)
        user.CreateDesktopW.restype=handle
        desktop=user.CreateDesktopW('AixkomTest-'+uuid.uuid4().hex,None,None,0,0x01ff,None)
        self.assertTrue(desktop)
        user.SetThreadDesktop.argtypes=(handle,)
        user.CloseDesktop.argtypes=(handle,)
        user.IsWindowVisible.argtypes=(handle,)
        user.GetWindowLongW.argtypes=(handle,ctypes.c_int)
        windows=set()
        callback=ctypes.WINFUNCTYPE(wintypes.BOOL,handle,wintypes.LPARAM)
        user.EnumDesktopWindows.argtypes=(handle,callback,wintypes.LPARAM)
        failures=queue.Queue()
        def display():
            try:
                if not user.SetThreadDesktop(desktop):
                    raise ctypes.WinError(ctypes.get_last_error())
                _show('选号读取完成','2 款已核对。')
            except BaseException as exc:
                failures.put(exc)
        @callback
        def visible(hwnd,_):
            if user.IsWindowVisible(hwnd):
                windows.add(hwnd)
            return True
        thread=threading.Thread(target=display,daemon=True)
        try:
            thread.start()
            until=time.monotonic()+4
            while thread.is_alive() and not windows and time.monotonic()<until:
                user.EnumDesktopWindows(desktop,visible,0)
                time.sleep(.02)
            began=time.monotonic()
            if not failures.empty():
                raise failures.get()
            self.assertEqual(len(windows),1)
            style=user.GetWindowLongW(next(iter(windows)),-20)
            self.assertEqual(style & 0x08000088,0x08000088)
            thread.join(5)
            if not failures.empty():
                raise failures.get()
            self.assertFalse(thread.is_alive())
            self.assertAlmostEqual(time.monotonic()-began,3,delta=.45)
            windows.clear()
            user.EnumDesktopWindows(desktop,visible,0)
            self.assertFalse(windows)
        finally:
            user.CloseDesktop(desktop)
