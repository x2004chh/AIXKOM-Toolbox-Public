"""Prepare and confirm an additive change to a specific existing Chengfang plan."""
import json
import math
import time
import uuid

from qianchuan_account_lookup import ID, REPAIR_EVIDENCE_SECONDS, accounts
from qianchuan_account_registry import load_accounts, accounts_for_handles
from qianchuan_errors import diagnostic


FIELDS = ('advertiser_id','product_id','plan_id','source_account_id','target_account_id')
PENDING = ('sending','unknown')
INCOMPLETE = '最新查询未读全该商品的跨计划关系。请在工具箱用同一广告账户重新查询这个商品 ID。'


def _request(data,*,universe=None):
    if not isinstance(data,dict):
        raise ValueError('请从查漏结果选择要补号的已有计划。')
    request={key:data.get(key) for key in FIELDS}
    if any(not isinstance(request[key],str) or not ID.fullmatch(request[key]) for key in FIELDS[:3]):
        raise ValueError('广告账户、商品和已有计划须提供完整 ID。')
    known={a['id'].casefold():a['id'] for a in accounts(universe)}
    pair=[request[key] for key in FIELDS[3:]]
    if (any(not isinstance(handle,str) or handle.casefold() not in known for handle in pair)
            or pair[0].casefold()==pair[1].casefold()):
        raise ValueError('请分别选择当前已有的抖音号和需要补入的抖音号。')
    request.update({key:known[request[key].casefold()] for key in FIELDS[3:]})
    return request


def _snapshot(data,*,universe=None):
    from qianchuan_plan_relations import read_plan_relations
    return read_plan_relations(accounts(universe),product_ids=[data['product_id']])


def _check(snapshot,requested,start,*,universe=None):
    from qianchuan_account_lookup import revalidate_repair
    return revalidate_repair(snapshot,requested['product_id'],[requested['target_account_id']],requested,
                             not_before=start,universe=universe)


class _NoSeparateList(RuntimeError):
    pass


class _CoveragePending(ValueError):
    pass


def _independent_snapshot(request,editor_handle):
    """Read a separate background list without leaving the original editor."""
    from qianchuan_background import NoSeparateWindow, separate_background_list
    from qianchuan_plan_relations import _RelationView, _scoped_lookup
    try:
        with separate_background_list(request['advertiser_id'],editor_handle) as source:
            view=_RelationView()
            if view.handle!=source.hwnd or view.account!=request['advertiser_id']:
                raise ValueError('后台计划页已切换，请重新读取。')
            return _scoped_lookup(view,[request['product_id']])
    except NoSeparateWindow as exc:
        raise _NoSeparateList(str(exc)) from exc


def _editor(request):
    from qianchuan_existing_edit import open_existing_editor
    return open_existing_editor(request)


def _inspect(request,proof):
    from qianchuan_existing_edit import inspect_saved
    return inspect_saved(request,proof)


class ExistingPlanRepairs:
    def __init__(self,database,reader=_snapshot,editor=_editor,inspect=_inspect,check=_check,independent_reader=None):
        self.database=database
        self.reader=(lambda req:_snapshot(req,universe=self._accounts(req))) if reader is _snapshot else reader
        self.editor=editor
        self.inspect=inspect
        self.check=(lambda snap,req,start:_check(snap,req,start,universe=self._accounts(req))) if check is _check else check
        self.independent_reader=independent_reader or (_independent_snapshot if reader is _snapshot
                                                       else lambda req,handle:reader(req))

    def _accounts(self,request):
        # A saved receipt keeps its original identity even when the user removes a
        # handle from the choice list. This never registers a new selectable handle.
        return accounts_for_handles(self.database,request['advertiser_id'],
                                    [request['source_account_id'],request['target_account_id']])

    @staticmethod
    def _table(db):
        db.execute('''CREATE TABLE IF NOT EXISTS qc_existing_relation_checks(
            advertiser TEXT NOT NULL, product TEXT NOT NULL, target TEXT NOT NULL,
            captured REAL NOT NULL, options TEXT NOT NULL, reason TEXT NOT NULL,
            PRIMARY KEY(advertiser,product,target))''')

    @staticmethod
    def _group(req):
        return req['advertiser_id'],req['product_id'],req['target_account_id']

    def remember(self,lookup,captured_at):
        owner=lookup.get('advertiser_id')
        if (not isinstance(owner,str) or not ID.fullmatch(owner) or type(captured_at) not in (int,float)
                or not math.isfinite(captured_at) or captured_at<=0 or captured_at>time.time()):
            return
        with self.database() as db:
            db.execute('BEGIN IMMEDIATE')
            self._table(db)
            for item in lookup['items']:
                selected={a['id']:a for a in item.get('accounts',[])}
                members=dict(selected)
                for a in item.get('coverage_accounts',[]):
                    if a.get('status')=='covered' and a.get('plan_ids'):
                        members[a['id']]=a
                for target,member in members.items():
                    plans=sorted({o['plan_id'] for o in item.get('repair_options',[])
                                  if o.get('advertiser_id')==owner and o.get('target_account_id')==target
                                  and target in selected and member.get('status')=='missing'})
                    reason='最新计划关系未确认该补号候选，请重新查询。'
                    if member.get('status')=='covered':
                        covered='、'.join(member.get('plan_ids',[]))
                        reason=f'该商品与目标抖音号已被计划 {covered} 覆盖，已取消原补号预览。'
                    elif member.get('status')=='review':
                        reason=INCOMPLETE
                    group=owner,item['id'],target
                    changed=db.execute('''INSERT INTO qc_existing_relation_checks VALUES(?,?,?,?,?,?)
                        ON CONFLICT(advertiser,product,target) DO UPDATE SET
                        captured=excluded.captured,options=excluded.options,reason=excluded.reason
                        WHERE excluded.captured>qc_existing_relation_checks.captured OR
                            (excluded.captured=qc_existing_relation_checks.captured AND excluded.options='[]')''',
                        (*group,captured_at,json.dumps(plans),reason)).rowcount
                    if changed and member.get('status')=='covered':
                        db.execute("""UPDATE qc_existing_edits SET stage='review',message=? WHERE advertiser=?
                            AND product=? AND target=? AND stage='prepared'""",(reason,*group))

    def _current_evidence(self,db,req,now):
        self._table(db)
        evidence=db.execute('SELECT * FROM qc_existing_relation_checks WHERE advertiser=? AND product=? AND target=?',
                            self._group(req)).fetchone()
        if not evidence or not 0<=now-evidence['captured']<=REPAIR_EVIDENCE_SECONDS:
            raise _CoveragePending('跨计划覆盖证据已过期。请在工具箱用同一广告账户重新查询商品 ID，再核对补号。')
        if req['plan_id'] not in json.loads(evidence['options']):
            if evidence['reason']==INCOMPLETE:
                raise _CoveragePending(INCOMPLETE)
            raise ValueError(evidence['reason'])
        return evidence['captured']

    def _authorize(self,request,editor,proof=None):
        from qianchuan_account_lookup import compare
        start=time.time()
        if proof is not None or editor.has_open_editor(request):
            signature=(proof or {}).get('editor') or []
            try:
                snap=self.independent_reader(request,signature[0] if signature else None)
            except _NoSeparateList:
                with self.database() as db:
                    return self._current_evidence(db,request,time.time())
        else:
            snap=self.reader(request)
        # Record a newer negative/uncertain query before the candidate check,
        # so neither a repeated click nor a restarted process can reuse the old positive.
        if snap.get('source')=='workbench_current_plans' and snap.get('advertiser_id')==request['advertiser_id']:
            roster=self._accounts(request)
            lookup=compare({request['product_id']:request['product_id']},roster,snap,universe=roster)
            self.remember(lookup,snap.get('captured_at'))
            if any(a['id']==request['target_account_id'] and a['status']=='review'
                   for a in lookup['items'][0]['accounts']):
                raise _CoveragePending(INCOMPLETE)
        self.check(snap,request,start)
        with self.database() as db:
            return self._current_evidence(db,request,time.time())

    def _get(self,ticket):
        with self.database() as db:
            row=db.execute('SELECT * FROM qc_existing_edits WHERE ticket=?',(ticket,)).fetchone()
        if row is None:
            raise ValueError('未找到该次补号记录，请重新查找已有计划。')
        return row

    @staticmethod
    def _public(row):
        req=json.loads(row['request'])
        proof=json.loads(row['proof'])
        item={**req,'ticket_id':row['ticket'],'status':'unknown' if row['stage']=='sending' else row['stage'],
                'video_count':proof.get('video_count'),'added_video_ids':proof.get('added_video_ids',[]),
                'message':row['message']}
        if item['status'] in ('unknown','review'):
            item['diagnostic']=diagnostic(row['message'],'repair',req,
                write_state='unknown' if item['status']=='unknown' else 'none')
        return item

    def status(self,ticket=None):
        if ticket:
            return self._public(self._get(ticket))
        with self.database() as db:
            row=db.execute("""SELECT * FROM qc_existing_edits
                ORDER BY CASE WHEN stage IN ('sending','unknown') THEN 0 WHEN stage='prepared' THEN 1 ELSE 2 END,
                rowid DESC LIMIT 1""").fetchone()
        return self._public(row) if row else None

    def _write(self,ticket,stage,message):
        with self.database() as db:
            db.execute('BEGIN IMMEDIATE')
            row=db.execute('SELECT advertiser,product,target,request,stage FROM qc_existing_edits WHERE ticket=?',
                           (ticket,)).fetchone()
            old=row['stage']
            if old not in ('updated','unchanged') and (stage!='review' or old not in PENDING):
                db.execute('UPDATE qc_existing_edits SET stage=?,message=? WHERE ticket=?',(stage,message,ticket))
                if stage in ('updated','unchanged'):
                    # A read back of the saved plan is newer local positive evidence,
                    # including when it arrives by reconciliation after a restart.
                    self._table(db)
                    group=(row['advertiser'],row['product'],row['target'])
                    plan=json.loads(row['request'])['plan_id']
                    reason='该商品与目标抖音号已在计划 '+plan+' 的正式回执中核实覆盖。'
                    db.execute('''INSERT INTO qc_existing_relation_checks VALUES(?,?,?,?,'[]',?)
                        ON CONFLICT(advertiser,product,target) DO UPDATE SET captured=excluded.captured,
                        options='[]',reason=excluded.reason WHERE excluded.captured>=qc_existing_relation_checks.captured''',
                        (*group,time.time(),reason))
                    db.execute("""UPDATE qc_existing_edits SET stage='review',message=? WHERE advertiser=?
                        AND product=? AND target=? AND stage='prepared'""",(reason,*group))
        return self.status(ticket)

    def prepare(self,data):
        if not isinstance(data,dict):
            raise ValueError('请从查漏结果选择要补号的已有计划。')
        roster=accounts_for_handles(self.database,data.get('advertiser_id'),
                                    [data.get('source_account_id'),data.get('target_account_id')])
        req=_request(data,universe=roster)
        group=(req['advertiser_id'],req['product_id'],req['target_account_id'])
        with self.database() as db:
            uncertain=db.execute("""SELECT * FROM qc_existing_edits WHERE advertiser=? AND product=? AND target=?
                    COLLATE NOCASE AND stage IN ('sending','unknown') ORDER BY rowid DESC LIMIT 1""",group).fetchone()
            previous=db.execute("""SELECT * FROM qc_existing_edits WHERE advertiser=? AND product=? AND target=?
                    AND stage='prepared' ORDER BY rowid DESC LIMIT 1""",group).fetchone()
        if uncertain:
            return self._public(uncertain)
        req=_request(data,universe=load_accounts(self.database,req['advertiser_id']))
        with self.editor(req) as adapter:
            prior=json.loads(previous['proof']) if previous and json.loads(previous['request'])==req else None
            if prior and adapter.is_same_preview(req,prior):
                self._authorize(req,adapter,prior)
                return self.status(previous['ticket'])
            checked_at=self._authorize(req,adapter)
            proof=adapter.prepare(req)
        proof['coverage_checked_at']=checked_at
        verified=all(proof.get(k)==v for k,v in req.items())
        count=proof.get('video_count')
        added=proof.get('added_video_ids')
        valid_media=(type(count) is int and count>=0 and isinstance(added,list) and len(added)<=count and
                     all(isinstance(i,str) and ID.fullmatch(i) for i in added) and len(set(added))==len(added))
        if verified and valid_media and proof.get('ready') is True:
            stage='prepared'
            message=proof.get('message') or '已准备原计划补号，请核对新增账号与作品后确认保存。'
        elif verified and valid_media and proof.get('no_changes') is True and proof.get('already_present') is True:
            # The account could have been added manually on an unsaved form.
            check=self.inspect(req,proof)
            certain=check.get('confirmed') is True
            stage='unchanged' if certain else 'review'
            message=check.get('message') or '请在已保存的正式计划核对该抖音号与素材。'
        else:
            stage='review'
            message=proof.get('message') or '未能完整核对已有计划、补入账号或本商品的主页视频。'
        ticket=uuid.uuid4().hex
        with self.database() as db:
            db.execute('BEGIN IMMEDIATE')
            if stage=='prepared':
                try:
                    self._current_evidence(db,req,time.time())
                except _CoveragePending:
                    # Retain the ready editor; confirm can refresh from a separate window.
                    message+=' 保存前需再核对本商品的跨计划覆盖。'
                except ValueError as exc:
                    stage,message='review',str(exc)
            if stage in ('prepared','unchanged'):
                db.execute("""UPDATE qc_existing_edits SET stage='review',message='已重新准备，请使用最新预览。'
                           WHERE advertiser=? AND product=? AND target=? AND stage='prepared'""",group)
            db.execute('INSERT INTO qc_existing_edits VALUES (?,?,?,?,?,?,?,?)',
                       (ticket,*group,json.dumps(req),json.dumps(proof,ensure_ascii=False),stage,message))
        return self.status(ticket)

    def confirm(self,ticket):
        row=self._get(ticket)
        if row['stage']!='prepared':
            return self._public(row)
        request=json.loads(row['request'])
        proof=json.loads(row['proof'])
        armed=False
        def before_invoke():
            nonlocal armed
            with self.database() as db:
                db.execute('BEGIN IMMEDIATE')
                self._current_evidence(db,request,time.time())
                claimed=db.execute("""UPDATE qc_existing_edits SET stage='sending',message='已请求保存，请核对原计划回执。'
                        WHERE ticket=? AND stage='prepared'""",(ticket,)).rowcount
            if claimed!=1:
                raise ValueError('这次保存请求已经处理，请核对原计划。')
            armed=True
        try:
            with self.editor(request) as adapter:
                self._authorize(request,adapter,proof)
                result=adapter.confirm(request,proof,before_invoke)
        except _CoveragePending as exc:
            with self.database() as db:
                db.execute("UPDATE qc_existing_edits SET message=? WHERE ticket=? AND stage='prepared'",
                           (str(exc),ticket))
            current=self.status(ticket)
            if not armed and current['status']=='prepared':
                current['save_not_attempted']=True
            return current
        except Exception as exc:
            current=self._get(ticket)
            if not armed and current['stage']!='prepared':
                return self._public(current)
            return self._write(ticket,'unknown' if armed else 'review',str(exc) or '无法确认原计划是否保存。')
        if armed and result.get('confirmed') is True and result.get('status') in ('saved','already_present'):
            return self._write(ticket,'updated',result.get('message') or '已在正式计划中核实账号与作品。')
        return self._write(ticket,'unknown' if armed else 'review',result.get('message') or '请重新核对该计划。')

    def reconcile(self,ticket):
        row=self._get(ticket)
        proof=json.loads(row['proof'])
        if row['stage'] not in (*PENDING,'prepared','review') or not proof.get('after'):
            return self._public(row)
        try:
            result=self.inspect(json.loads(row['request']),proof)
            if result.get('confirmed') is True and result.get('status') in ('saved','already_present'):
                return self._write(ticket,'unchanged' if proof.get('no_changes') else 'updated',
                                   result.get('message') or '已在原计划核实保存结果。')
            message=result.get('message') or '尚未核实全部账号及作品，请在正式计划核对。'
        except (ValueError,RuntimeError,OSError) as exc:
            message=str(exc)
        return self._write(ticket,'unknown' if row['stage'] in PENDING else row['stage'],message)
