"""Local Douyin handle choices, scoped to advertisers; never an authorization grant."""
import json
import re

from qianchuan_account_lookup import ACCOUNTS


_KEY = 'douyin_accounts'
_HANDLE = re.compile(r'[A-Za-z0-9_.-]{1,80}', re.ASCII)
_OWNER = re.compile(r'[1-9][0-9]{0,19}', re.ASCII)


def _scope(owner):
    if owner == '':
        return 'lookup:unassigned'
    if not isinstance(owner, str) or not _OWNER.fullmatch(owner):
        raise ValueError('请确认抖音号列表所属的投放户。')
    return 'lookup:' + owner


def _entries(values):
    if not isinstance(values, list) or len(values) > 100:
        raise ValueError('抖音号列表最多保存 100 个号，每批可勾选 1 至 30 个。')
    defaults = {a['id'].casefold(): a for a in ACCOUNTS}
    entries, seen = [], set()
    for item in values:
        if not isinstance(item, dict) or not isinstance(item.get('id'), str):
            raise ValueError('请填写完整的公开抖音号，不是昵称或账号链接。')
        handle = item['id'].strip().removeprefix('@')
        if not _HANDLE.fullmatch(handle) or '...' in handle:
            raise ValueError('抖音号仅支持字母、数字、下划线、短横线和点，请填写完整号码。')
        if handle.casefold() in seen:
            raise ValueError('抖音号重复：' + handle)
        name = item.get('name') or handle
        if not isinstance(name, str) or len(name.strip()) > 100 or any(ord(c) < 32 for c in name):
            raise ValueError('名称须为不超过 100 字的单行文字。')
        verified = defaults.get(handle.casefold())
        entries.append(dict(id=handle, name=name.strip() or handle,
                            official_name=verified['official_name'] if verified else '',
                            verified_name=bool(verified)))
        seen.add(handle.casefold())
    return entries


def load_accounts(database, owner='', *, connection=None):
    scope = _scope(owner)
    def read(db):
        row = db.execute('SELECT value FROM qc_preferences WHERE account=? AND name=?', (scope, _KEY)).fetchone()
        if row is None and owner:
            row = db.execute('SELECT value FROM qc_preferences WHERE account=? AND name=?',
                             ('lookup:unassigned', _KEY)).fetchone()
        try:
            return _entries(json.loads(row[0]) if row else list(ACCOUNTS))
        except (TypeError, ValueError):
            raise ValueError('本机抖音号列表未能读取，请在「管理抖音号」中重新保存。') from None
    if connection is not None:
        return read(connection)
    with database() as db:
        return read(db)


def save_accounts(database, owner, values):
    scope = _scope(owner)
    entries = _entries(values)
    with database() as db:
        db.execute('BEGIN IMMEDIATE')
        try:
            previous=load_accounts(database,owner,connection=db)
        except ValueError:
            previous=[]
        prior = db.execute("SELECT value FROM qc_preferences WHERE account=? AND name='authors'", (scope,)).fetchone()
        try:
            selected=json.loads(prior[0]) if prior else [a['id'] for a in previous]
            if not isinstance(selected,list) or any(not isinstance(h,str) for h in selected):
                selected=[]
        except ValueError:
            selected=[]
        allowed={a['id'].casefold():a['id'] for a in entries}
        selected=list(dict.fromkeys(allowed[h.casefold()] for h in selected if h.casefold() in allowed))[:30]
        old={a['id'].casefold() for a in previous}
        selected.extend(a['id'] for a in entries if a['id'].casefold() not in old and a['id'] not in selected)
        selected=selected[:30]
        db.execute('INSERT OR REPLACE INTO qc_preferences(account,name,value) VALUES(?,?,?)',
                   (scope, _KEY, json.dumps(entries, ensure_ascii=False)))
        db.execute("INSERT OR REPLACE INTO qc_preferences(account,name,value) VALUES(?,'authors',?)",
                   (scope,json.dumps(selected)))
    return entries


def accounts_for_handles(database, owner, handles):
    """Old batch/receipt handles remain readable after removal from the choice list."""
    entries = load_accounts(database, owner)
    known = {a['id'].casefold() for a in entries}
    for row in _entries([{'id':h} for h in handles]):
        if row['id'].casefold() not in known:
            entries.append(row)
            known.add(row['id'].casefold())
    return entries
