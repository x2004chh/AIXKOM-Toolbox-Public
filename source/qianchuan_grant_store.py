"""Current-Windows-user storage for the toolbox's own Ocean Engine API grant."""
import ctypes
import json
import sqlite3
from contextlib import closing
from ctypes import wintypes
from pathlib import Path


class GrantConflict(RuntimeError):
    pass


class UnreadableGrant(OSError):
    def __init__(self, revision):
        super().__init__('当前 Windows 用户暂时无法读取已保存的授权。')
        self.revision = revision


class _Blob(ctypes.Structure):
    _fields_ = [('size', wintypes.DWORD), ('data', ctypes.c_void_p)]


def _protect(data, *, decrypt=False):
    api = ctypes.WinDLL('crypt32', use_last_error=True)
    function = api.CryptUnprotectData if decrypt else api.CryptProtectData
    function.argtypes = (ctypes.POINTER(_Blob), ctypes.c_void_p, ctypes.c_void_p,
                         ctypes.c_void_p, ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(_Blob))
    function.restype = wintypes.BOOL
    buffer = ctypes.create_string_buffer(data)
    source = _Blob(len(data), ctypes.cast(buffer, ctypes.c_void_p))
    out = _Blob()
    # No machine-wide scope. CryptUnprotectData uses the signed-in user's keys.
    if not function(ctypes.byref(source), None, None, None, None, 1, ctypes.byref(out)):
        raise OSError('Windows 无法使用当前用户的密钥读取或保存本机授权。')
    try:
        return ctypes.string_at(out.data, out.size)
    finally:
        free = ctypes.WinDLL('kernel32').LocalFree
        free.argtypes, free.restype = [ctypes.c_void_p], ctypes.c_void_p
        free(out.data)


class GrantStore:
    def __init__(self, root):
        self.path = Path(root) / '千川本机授权.db'

    @staticmethod
    def _read(db):
        row = db.execute('SELECT revision, encrypted FROM grant_state WHERE id=1').fetchone()
        if row is None:
            return 0, None
        if row[1] is None:
            return row[0], None
        try:
            record = json.loads(_protect(row[1], decrypt=True))
            if not isinstance(record, dict) or record.get('mode') not in ('oauth','manual') or not record.get('token'):
                raise ValueError
        except (OSError, ValueError):
            raise UnreadableGrant(row[0]) from None
        return row[0], record

    def load(self):
        if not self.path.is_file():
            return 0, None
        with closing(sqlite3.connect(self.path, timeout=20)) as db:
            if not db.execute("SELECT 1 FROM sqlite_master WHERE name='grant_state'").fetchone():
                return 0, None
            return self._read(db)

    def update(self, expected, transform):
        """Serialize token rotation across running copies, including the provider call."""
        self.path.parent.mkdir(parents=True, exist_ok=True)
        with closing(sqlite3.connect(self.path, timeout=20)) as db, db:
            db.execute('CREATE TABLE IF NOT EXISTS grant_state (id INTEGER PRIMARY KEY, revision INTEGER, encrypted BLOB)')
            db.execute('BEGIN IMMEDIATE')
            row = db.execute('SELECT revision FROM grant_state WHERE id=1').fetchone()
            revision = row[0] if row else 0
            if revision != expected:
                raise GrantConflict('本机授权已在另一窗口更新。')
            prior = self._read(db)[1] if callable(transform) else None
            grant = transform(prior) if callable(transform) else transform
            blob = _protect(json.dumps(grant, ensure_ascii=False).encode()) if grant is not None else None
            db.execute('INSERT OR REPLACE INTO grant_state VALUES(1,?,?)', (revision+1, blob))
            return revision+1, grant
