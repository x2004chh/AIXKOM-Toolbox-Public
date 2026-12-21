"""SQLite persistence for product-scoped Qianchuan account observations."""
import ctypes
import hashlib
import json
import os
from contextlib import suppress


EVIDENCE_TTL = 24 * 60 * 60
RETRY_DELAY = 15 * 60


def _windows_principal():
    kernel = ctypes.windll.kernel32
    security = ctypes.windll.advapi32
    handle = ctypes.c_void_p()
    size = ctypes.c_uint32()
    sid_text = ctypes.c_wchar_p()
    error = '无法从当前进程读取 Windows 用户身份，请重新登录 Windows 后再试。'
    # The current-process pseudo-handle is pointer-sized, including on Win64.
    if not security.OpenProcessToken(ctypes.c_void_p(-1), 0x0008, ctypes.byref(handle)):
        raise ValueError(error)
    try:
        # TokenUser first reports the required byte count.
        security.GetTokenInformation(handle, 1, None, 0, ctypes.byref(size))
        if not size.value:
            raise ValueError(error)
        data = ctypes.create_string_buffer(size.value)
        if not security.GetTokenInformation(handle, 1, data, size, ctypes.byref(size)):
            raise ValueError(error)
        # TOKEN_USER begins with SID_AND_ATTRIBUTES.Sid.
        sid = ctypes.c_void_p.from_buffer(data)
        if not security.ConvertSidToStringSidW(sid, ctypes.byref(sid_text)):
            raise ValueError(error)
        try:
            principal = sid_text.value
            if not principal:
                raise ValueError(error)
            return principal
        finally:
            kernel.LocalFree(sid_text)
    finally:
        kernel.CloseHandle(handle)


def local_user_key():
    """Identify the OS principal even when multiple users open one portable database."""
    if os.name == 'nt':
        principal = _windows_principal()
    else:
        principal = str(os.getuid())
    return hashlib.sha256(principal.encode()).hexdigest()


def scope_key(handles):
    return json.dumps(sorted(handles), ensure_ascii=False, separators=(',', ':'))


class RosterCache:
    def __init__(self, database):
        self.database = database

    @staticmethod
    def _tables(db):
        db.execute("""CREATE TABLE IF NOT EXISTS qc_roster_observations (
            owner TEXT NOT NULL, product TEXT NOT NULL, observed REAL NOT NULL,
            scope TEXT NOT NULL, data TEXT NOT NULL, PRIMARY KEY(owner,product))""")
        db.execute("""CREATE TABLE IF NOT EXISTS qc_roster_attempts (
            owner TEXT NOT NULL, product TEXT NOT NULL, scope TEXT NOT NULL,
            observed REAL NOT NULL, retry_at REAL NOT NULL, data TEXT NOT NULL,
            PRIMARY KEY(owner,product,scope))""")
        db.execute("""CREATE TABLE IF NOT EXISTS qc_roster_api_hold (
            owner TEXT PRIMARY KEY, kind TEXT NOT NULL, reason TEXT NOT NULL,
            retry_at REAL NOT NULL)""")

    def observations(self, owner, products, handles):
        owner = local_user_key() + ":" + owner
        observations, attempts = {}, {}
        ids = list(products)
        with self.database() as db:
            self._tables(db)
            for start in range(0, len(ids), 400):
                part = ids[start:start+400]
                marks = ','.join('?' for _ in part)
                for pid, observed, scope, data in db.execute(
                    f'SELECT product,observed,scope,data FROM qc_roster_observations WHERE owner=? AND product IN ({marks})',
                    (owner,*part)):
                    # A damaged entry still prevents reviving older legacy evidence.
                    observations[pid] = (observed,[],{})
                    with suppress(ValueError,TypeError):
                        group,row=json.loads(scope),json.loads(data)
                        if isinstance(group,list) and all(isinstance(h,str) for h in group) and isinstance(row,dict):
                            observations[pid] = (observed,group,row)
                for pid, observed, retry_at, data in db.execute(
                    f'SELECT product,observed,retry_at,data FROM qc_roster_attempts WHERE owner=? AND scope=? AND product IN ({marks})',
                    (owner,scope_key(handles),*part)):
                    with suppress(ValueError,TypeError):
                        row=json.loads(data)
                        if isinstance(row,dict):
                            attempts[pid] = (observed,retry_at,row)
        return observations, attempts

    def remember(self, owner, pid, handles, observed, row, resolved, *, stopped=False):
        owner = local_user_key() + ":" + owner
        scope = scope_key(handles)
        data = json.dumps(row,ensure_ascii=False,allow_nan=False,separators=(',',':'))
        with self.database() as db:
            self._tables(db)
            if not stopped:
                if not db.in_transaction:
                    db.execute('BEGIN IMMEDIATE')
                scope_seen=scope
                if row.get('roster_complete') and handles:
                    previous=db.execute('SELECT observed,scope,data FROM qc_roster_observations WHERE owner=? AND product=?',
                                        (owner,pid)).fetchone()
                    if previous and 0<=observed-previous[0]<EVIDENCE_TTL:
                        with suppress(ValueError,TypeError,AttributeError):
                            if json.loads(previous[2]).get('roster_complete') is True:
                                earlier=json.loads(previous[1])
                                if isinstance(earlier,list) and all(isinstance(h,str) for h in earlier):
                                    scope_seen=scope_key(set(handles)|set(earlier)) if earlier else scope_key([])
                db.execute("""INSERT INTO qc_roster_observations VALUES(?,?,?,?,?)
                    ON CONFLICT(owner,product) DO UPDATE SET observed=excluded.observed,
                    scope=excluded.scope,data=excluded.data WHERE excluded.observed>=observed""",
                    (owner,pid,observed,scope_seen,data))
            if resolved:
                db.execute('DELETE FROM qc_roster_attempts WHERE owner=? AND product=? AND scope=? AND observed<=?',
                           (owner,pid,scope,observed))
            else:
                db.execute("""INSERT INTO qc_roster_attempts VALUES(?,?,?,?,?,?)
                    ON CONFLICT(owner,product,scope) DO UPDATE SET observed=excluded.observed,
                    retry_at=excluded.retry_at,data=excluded.data WHERE excluded.observed>=observed""",
                    (owner,pid,scope,observed,row.get('retry_after_at') or observed+RETRY_DELAY,data))

    def api_hold(self, owner):
        scoped_owner = local_user_key() + ":" + owner
        with self.database() as db:
            self._tables(db)
            row = db.execute("""SELECT kind,reason,retry_at FROM qc_roster_api_hold
                WHERE owner IN (?,?) ORDER BY retry_at DESC, owner=? DESC LIMIT 1""",
                (owner, scoped_owner, scoped_owner)).fetchone()
        return tuple(row) if row else None

    def hold_api(self, owner, hold):
        scoped_owner = local_user_key() + ":" + owner
        with self.database() as db:
            self._tables(db)
            db.execute("""INSERT INTO qc_roster_api_hold VALUES(?,?,?,
                MAX(?, COALESCE((SELECT retry_at FROM qc_roster_api_hold WHERE owner=?), ?)))
                ON CONFLICT(owner) DO UPDATE SET kind=excluded.kind,reason=excluded.reason,
                retry_at=MAX(retry_at,excluded.retry_at)""",(scoped_owner, *hold, owner, hold[2]))

    def clear_api(self, owner):
        scoped_owner = local_user_key() + ":" + owner
        with self.database() as db:
            self._tables(db)
            db.execute('DELETE FROM qc_roster_api_hold WHERE owner IN (?,?)', (owner, scoped_owner))
