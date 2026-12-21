"""Local batch archives and cooperative pause markers; no merchant requests."""
import ctypes
import json
import os
import re
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone


PREFIX='workbench_archive:'
NOT_ARCHIVED="""NOT EXISTS(SELECT 1 FROM qc_preferences z
    WHERE z.account='workbench_archive:'||b.account AND z.name=b.batch
      AND json_extract(z.value,'$.archived')=1)"""
PAUSED='已暂停并存档；商品、抖音号、设置和已提交回执均已保留。'
PAUSING='正在暂停并存档：当前已发出的提交和回执核对结束后停止。'


def _owner(owner):
    if not isinstance(owner,str) or not re.fullmatch(r'[1-9][0-9]{5,19}',owner):
        raise ValueError('请提供存档批次所属的完整投放户 ID。')
    return owner


def validate(db,batch,owner):
    _owner(owner)
    if not isinstance(batch,str) or not batch:
        raise ValueError('请选择确切的本机批次。')
    row=db.execute('SELECT * FROM qc_workbench_batches WHERE batch=?',(batch,)).fetchone()
    if row is None or row['account']!=owner:
        raise ValueError('本批次与指定投放户不同，未更改任何批次。')
    return row


def read(db,batch,owner):
    row=db.execute('SELECT value FROM qc_preferences WHERE account=? AND name=?',(PREFIX+owner,batch)).fetchone()
    if row is None:return {}
    try:
        value=json.loads(row[0])
        if not isinstance(value,dict):raise ValueError()
        return value
    except (TypeError,ValueError):
        raise ValueError('本批存档记录无法读取，请保留现有文件并核对。') from None


def write(db,batch,owner,value):
    validate(db,batch,owner)
    db.execute('INSERT OR REPLACE INTO qc_preferences(account,name,value) VALUES(?,?,?)',
               (PREFIX+owner,batch,json.dumps(value,ensure_ascii=False)))


def title(value):
    if not isinstance(value,str) or not value.strip() or len(value.strip())>100 or any(ord(c)<32 for c in value):
        raise ValueError('存档名称请填写 1 至 100 字的单行文字。')
    return value.strip()


def _process(pid):
    """PID plus creation time avoids confusing a reused PID with the old batch worker."""
    if type(pid) is not int or pid<=0:return False,None
    if os.name!='nt':
        try:
            os.kill(pid,0)
            return True,None
        except ProcessLookupError:return False,None
        except PermissionError:return True,None
    from ctypes import wintypes as wt
    kernel=ctypes.WinDLL('kernel32',use_last_error=True)
    kernel.OpenProcess.argtypes=(wt.DWORD,wt.BOOL,wt.DWORD)
    kernel.OpenProcess.restype=wt.HANDLE
    kernel.WaitForSingleObject.argtypes=(wt.HANDLE,wt.DWORD)
    kernel.WaitForSingleObject.restype=wt.DWORD
    kernel.GetProcessTimes.argtypes=(wt.HANDLE,*([ctypes.POINTER(wt.FILETIME)]*4))
    kernel.GetProcessTimes.restype=wt.BOOL
    kernel.CloseHandle.argtypes=(wt.HANDLE,)
    kernel.CloseHandle.restype=wt.BOOL
    handle=kernel.OpenProcess(0x1000|0x100000,False,pid)
    if not handle:
        return ctypes.get_last_error()!=87,None
    try:
        if kernel.WaitForSingleObject(handle,0)==0:return False,None
        stamps=[wt.FILETIME() for _ in range(4)]
        if kernel.GetProcessTimes(handle,*(ctypes.byref(v) for v in stamps)):
            first=stamps[0]
            return True,(first.dwHighDateTime<<32)|first.dwLowDateTime
        return True,None
    finally:
        kernel.CloseHandle(handle)


def running(value):
    if not value.get('run_token'):return False
    alive,stamp=_process(value.get('run_pid'))
    return alive and (stamp is None or value.get('run_stamp') is None or stamp==value['run_stamp'])


def stopped(db,batch,owner):
    value=read(db,batch,owner)
    return value.get('archived') is True or value.get('pause_requested') is True


def public(value,meta,total,activity):
    other=not activity and running(value)
    if other:
        activity=dict(phase='running_elsewhere',product_id='',item_id='',position=0,total=total,
                      started_at=value.get('run_started'),updated_at=value.get('updated_at'))
    archived=value.get('archived') is True
    pausing=archived and bool(activity) and (value.get('pause_requested') is True or bool(value.get('run_token')))
    created=meta['created']
    date=datetime.fromtimestamp(created,timezone(timedelta(hours=8))).strftime('%Y-%m-%d %H:%M')
    return dict(title=value.get('title') or f'{date} · {total} 条计划',created_at=created,
                updated_at=value.get('updated_at',created),archived=archived,pause_requested=pausing,
                paused=archived and not activity,archived_at=value.get('archived_at'),
                archive_message=PAUSING if pausing else PAUSED if archived else '',activity=activity,
                stop_reason='merchant_pause' if archived else '')


def change(database,batch,owner,action,clock,*,label=None,activity=None):
    with database() as db:
        db.execute('BEGIN IMMEDIATE')
        validate(db,batch,owner)
        value=read(db,batch,owner)
        active=bool(activity) or running(value)
        if action=='archive':
            value.update(archived=True,pause_requested=active,archived_at=clock(),stop_reason='merchant_pause')
            if label is not None:value['title']=title(label)
        elif action=='restore':
            if active:
                raise ValueError('本批仍在结束当前提交或回执，请等暂停完成后再恢复。')
            value.update(archived=False,pause_requested=False,restored_at=clock(),stop_reason='')
            for key in ('run_token','run_pid','run_stamp','run_started'):value.pop(key,None)
        elif action=='rename':
            value['title']=title(label)
        else:
            raise ValueError('无法识别存档操作。')
        value['updated_at']=clock()
        write(db,batch,owner,value)


@contextmanager
def run(database,batch,owner,token,clock):
    """Persist the writer identity so another process cannot restore an active archive."""
    with database() as db:
        db.execute('BEGIN IMMEDIATE')
        validate(db,batch,owner)
        value=read(db,batch,owner)
        if value.get('archived') or value.get('pause_requested'):
            raise ValueError('本批已存档，请先恢复，再确认本次要发布的范围。')
        if running(value):
            raise ValueError('本批仍在处理中，请等待当前进度完成。')
        value.update(run_token=token,run_pid=os.getpid(),run_stamp=_process(os.getpid())[1],
                     run_started=clock(),updated_at=clock())
        write(db,batch,owner,value)
    try:
        yield
    finally:
        with database() as db:
            db.execute('BEGIN IMMEDIATE')
            value=read(db,batch,owner)
            if value.get('run_token')==token:
                for key in ('run_token','run_pid','run_stamp','run_started'):value.pop(key,None)
                value.update(pause_requested=False,updated_at=clock())
                write(db,batch,owner,value)
