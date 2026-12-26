"""Thin ABI bridge. The packaged library is pinned by the host's tree hash."""
import ctypes as c
import sys
from pathlib import Path

root = Path(sys._MEIPASS) if getattr(sys, 'frozen', False) else Path(__file__).resolve().parents[5]/'native'
native = c.CDLL(str(root/'aixkom_record_policy.dll'))


class Track(c.Structure):
    _fields_ = [("width", c.c_uint32), ("height", c.c_uint32), ("fps", c.c_double),
                ("kbps", c.c_uint32), ("audio", c.c_uint32)]


def track(t):
    return Track(t.width, t.height, t.fps or 0, t.kbps or 0, bool(t.has_audio)) if t else Track()


def bind(name, result, *args):
    fn = getattr(native, "aix_"+name)
    fn.argtypes = args
    fn.restype = result
    return fn


score = bind("score", c.c_uint64, Track)
faster = bind("faster", c.c_bool, Track, Track)
upgrade = bind("upgrade", c.c_bool, Track, Track)
interval = bind("interval", c.c_uint32, Track, c.c_bool, c.c_uint32)

stalled = bind('stalled', c.c_bool, c.c_double, c.c_bool, c.c_uint32, c.c_uint32)
backoff = bind('backoff', c.c_int64, c.c_uint32, c.c_uint32, c.c_uint32, c.c_uint32)
boundary = bind('boundary', c.c_uint32, c.c_uint64, c.c_uint64, c.c_double, c.c_double, c.c_bool)
