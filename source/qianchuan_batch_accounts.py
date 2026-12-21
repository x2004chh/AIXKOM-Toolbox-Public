"""Read product-specific Douyin account eligibility in a cancellable desktop job."""
from __future__ import annotations

import copy
import math
import threading
import time
import uuid
from collections import Counter
from contextlib import ExitStack

from qianchuan_account_lookup import ID
from qianchuan_errors import diagnostic
from qianchuan_roster_cache import EVIDENCE_TTL, RETRY_DELAY, RosterCache
from qianchuan_workbench_form import _HANDLE
from qianchuan_webview2 import SessionError
from workbench_quiet import WindowInterrupted


RETRYABLE = {'partial','failed','cancelled'}
PRODUCT_OUTCOMES = {'product_unavailable','product_no_match'}


def _full_id(value):
    if not isinstance(value,str) or not ID.fullmatch(value):
        raise ValueError('商品和广告账户 ID 须为完整数字文本。')
    return value


def _products(payload):
    raw=payload.get('products')
    if raw is None:
        raw=payload.get('product_ids')
    if not isinstance(raw,list) or not raw:
        raise ValueError('请先选择要读取可选抖音号的商品。')
    result={}
    for item in raw:
        if isinstance(item,dict):
            pid=_full_id(item.get('id'))
            name=str(item.get('name') or '')
        else:
            pid,name=_full_id(item),''
        if pid not in result or not result[pid]:
            result[pid]=name
    return result


def _row(pid,name,status='pending',message='',*,expected_owner=None):
    row={'product_id':pid,'name':name,'status':status,'account_id':'','accounts_complete':False,
         'roster_complete':False,'accounts':[],'message':message,'source':''}
    if status in RETRYABLE:
        if getattr(message,'code',None) in PRODUCT_OUTCOMES:
            if (isinstance(message,SessionError) and expected_owner and message.kind=='qianchuan' and getattr(message,'product_id',None)==pid and
                    getattr(message,'account_id',None)==expected_owner):
                row.update(account_id=expected_owner,status='skipped',source='web',product_outcome=message.code)
            else:
                message=SessionError('商品不可选提示未能同时核对本款完整 ID 和本次投放户。',code='product_search_unverified',kind='qianchuan')
        row['diagnostic']=diagnostic(message,'accounts',row)
        row['message']=row['diagnostic']['reason']
    return row


def confirmed_product_outcome(row,owner,pid):
    if (isinstance(row,dict) and owner and row.get('account_id')==owner and row.get('product_id')==pid and
            row.get('status')=='skipped' and row.get('source')=='web' and row.get('product_outcome') in PRODUCT_OUTCOMES and
            isinstance(row.get('diagnostic'),dict) and row['diagnostic'].get('code')==row['product_outcome'] and
            isinstance(row['diagnostic'].get('reason'),str) and row['diagnostic']['reason']):
        return row['product_outcome']
    return ''


def _valid_time(value):
    return type(value) in (int,float) and math.isfinite(value)


def confirmed_saved_selection(row,owner,pid,handles,*,now=None):
    if not isinstance(row,dict) or not handles or row.get('source')!='legacy_batch' or row.get('evidence_scope')!='selection':
        return False
    stamp=row.get('evidence_at',row.get('checked_at'))
    expiry=row.get('expires_at')
    now=time.time() if now is None else now
    if not (_valid_time(stamp) and _valid_time(expiry) and 0<stamp<=now<min(expiry,stamp+EVIDENCE_TTL)):
        return False
    try:
        group=_handles(row.get('evidence_handles',row.get('selected_account_ids')))
    except ValueError:
        return False
    accounts=row.get('accounts')
    origin=row.get('legacy_origin')
    if origin not in ('official_selection','saved_selection'):
        return False
    evidence=True if origin=='official_selection' else None
    if not isinstance(accounts,list) or len(accounts)!=len(group) or any(
            not isinstance(a,dict) or a.get('id') not in group or 'eligible' not in a or
            a['eligible'] is not evidence or a.get('issue') for a in accounts):
        return False
    return (row.get('product_id')==pid and row.get('account_id')==owner and sorted(group)==sorted(handles)
            and {a['id'] for a in accounts}==set(group)
            and row.get('selection_ready') is True)


def _result(raw,pid,name,expected):
    if not isinstance(raw,dict) or raw.get('product_id')!=pid:
        raise ValueError('后台返回的商品 ID 与本款不一致。')
    owner=_full_id(raw.get('account_id'))
    if expected and owner!=expected:
        raise ValueError('后台返回的广告账户与本批不一致。')
    records=raw.get('accounts')
    if not isinstance(records,list):
        raise ValueError('未取得该商品的抖音号候选列表。')
    roster_complete=raw.get('roster_complete',raw.get('accounts_complete')) is True
    source='api' if raw.get('source')=='api' else 'web'
    issues=[]
    seen={}
    for record in records:
        aid=record.get('id') if isinstance(record,dict) else None
        if not isinstance(aid,str) or not _HANDLE.fullmatch(aid) or '…' in aid or '...' in aid:
            issues.append('有候选号缺少完整抖音号。')
            roster_complete=False
            continue
        eligible=record.get('eligible')
        reason=str(record.get('reason') or '').strip()
        if type(eligible) is not bool:
            eligible=None
            reason=reason or '官方未确认该号的本款可投资格。'
            issues.append(aid+' · '+reason)
        elif eligible is False:
            reason=reason or '官方显示该号在本款不可选。'
        item={'id':aid,'name':str(record.get('name') or aid),'eligible':eligible,
              'mall':record.get('mall') is True,'selected':record.get('selected') is True,
              'reason':reason,'issue':record.get('issue') or ''}
        if record.get('authorization_status') in ('active','managed','on_delivery','requires_authorization','denied','unverified','unselectable'):
            item['authorization_status']=record['authorization_status']
        if source=='api':
            item.update({k:record.get(k) for k in ('api_id','authorized','occupied','limited')})
            if type(record.get('mall')) is not bool:
                item['mall']=None
        key=aid.casefold()
        if key in seen:
            reason='同一公开抖音号出现多条候选记录，账号身份不唯一。'
            seen[key].update(eligible=None,mall=None,selected=False,issue='duplicate',reason=reason)
            issues.append(aid+' · '+reason)
        else:
            seen[key]=item
    complete=roster_complete and raw.get('accounts_complete') is True and not issues
    message=' '.join(dict.fromkeys([str(raw.get('message') or '').strip(),*issues])).strip()
    if not message:
        message='已核对本款完整候选列表。' if complete else '本款候选列表尚未完整核实。'
    return {'product_id':pid,'name':name,'status':'complete' if complete else 'partial','account_id':owner,
            'accounts_complete':complete,'roster_complete':roster_complete,'accounts':list(seen.values()),'message':message,'source':source,
            'requires_mall':raw.get('requires_mall') is True}


def _with_api_evidence(web,api,note):
    """Keep web diagnostics and explicit API restrictions when falling back."""
    sources={'api':note,'web':web['message']}
    if confirmed_product_outcome(web,web.get('account_id'),web['product_id']):
        web['source_notes']=sources
        return web
    if api and api['accounts'] and not web['roster_complete'] and (api['roster_complete'] or web['status']=='failed'):
        # Only a complete enumeration may supply evidence of a handle's uniqueness.
        # A second partial source may still surface an explicit conflict.
        primary={**api,'accounts':[dict(a) for a in api['accounts']]}
        secondary=web
    else:
        primary=web
        secondary=api
    if primary is not web:
        if web.get('diagnostic'):
            primary['diagnostic']=web['diagnostic']
        web=primary
    if secondary and secondary['accounts']:
        by_id={a['id'].casefold():a for a in secondary['accounts']}
        conflicts=[]
        for candidate in web['accounts']:
            known=by_id.pop(candidate['id'].casefold(),None)
            if not known:
                continue
            old,new=known['eligible'],candidate['eligible']
            if known.get('issue') in ('duplicate','conflict') or (type(old) is bool and type(new) is bool and old!=new):
                candidate.update(eligible=None,issue='conflict',reason=known.get('reason') if known.get('issue') else '千川网页与 API 的本款可投资格不一致。')
                conflicts.append(candidate['id']+' 的可投资格')
            if type(known['mall']) is bool and type(candidate['mall']) is bool and candidate['mall']!=known['mall']:
                candidate.update(mall=None,mall_reason='网页与 API 的可投商城状态不一致。')
                if old is not False and new is not False:
                    conflicts.append(candidate['id']+' 的商城资格')
        if web['roster_complete']:
            for other in by_id.values():
                if other['eligible'] is True or other.get('issue') in ('duplicate','conflict'):
                    web['accounts'].append({**other,'eligible':None,'issue':'conflict','reason':'一个来源显示该号在候选中，另一个完整名单中没有该号。'})
                    conflicts.append(other['id']+' 的候选身份')
        if conflicts:
            web.update(status='partial',accounts_complete=False)
            sources['web']+=' API 与网页记录不一致，请核对'+'、'.join(conflicts)+'。'
        web['requires_mall']=True
    web['source']='web+api' if api and api['accounts'] else 'web'
    web['source_notes']=sources
    web['message']=sources['web']+' '+note
    if web.get('diagnostic'):
        web['diagnostic']={**web['diagnostic'],'reason':web['message']}
    return web


def _summarize(rows):
    handles={}
    per_product={}
    for row in rows:
        candidates={a['id']:a for a in row['accounts']}
        per_product[row['product_id']]=candidates
        for aid,a in candidates.items():
            handles.setdefault(aid,{'id':aid,'name':a['name'],'eligible_product_ids':[],
                                    'ineligible_product_ids':[],'unknown_product_ids':[],'mall_product_ids':[]})
    for aid,account in handles.items():
        for row in rows:
            pid=row['product_id']
            a=per_product[pid].get(aid)
            if not row['roster_complete']:
                state=None
            elif a is not None:
                state=a['eligible']
            else:
                state=False
            group='eligible_product_ids' if state is True else 'ineligible_product_ids' if state is False else 'unknown_product_ids'
            account[group].append(pid)
            if a and a['mall'] and state is True:
                account['mall_product_ids'].append(pid)
    return list(handles.values())


def _selection(row,handles):
    """Resolve the requested group from this product's independently enumerated roster."""
    if row.get('evidence_scope')=='selection':
        same=bool(handles) and sorted(handles)==sorted(row['evidence_handles'])
        return same,same,'' if same else '上次批次仅记录了当时所选抖音号组合。'
    if not row['roster_complete']:
        return False,False,row['message'] or '本款候选名单、商品或投放户尚未读全。'
    if not handles:
        return False,row['accounts_complete'],'尚未勾选抖音号。'
    by_handle={a['id']:a for a in row['accounts']}
    reasons=[]
    unresolved=False
    available=[]
    for handle in handles:
        candidate=by_handle.get(handle)
        if not candidate:
            reasons.append(handle+' · 本款完整候选名单中没有该号。')
        elif candidate['eligible'] is not True:
            unresolved |= candidate['eligible'] is None
            reasons.append(handle+' · '+(candidate.get('reason') or '该号的可投资格尚未核实。'))
        else:
            available.append(candidate)
    if not reasons and row.get('requires_mall') and not any(a['mall'] is True for a in available):
        for a in available:
            reasons.append(a['id']+' · '+(a.get('mall_reason') or ('未核实可投商城。' if a['mall'] is None else '平台显示不可投商城。')))
        unresolved=any(a['mall'] is None for a in available)
    return not reasons,not unresolved,' '.join(reasons)


def _handles(raw):
    if not isinstance(raw,list) or len(raw)>30 or any(not isinstance(h,str) or not _HANDLE.fullmatch(h) or '...' in h for h in raw):
        raise ValueError('请选择最多 30 个完整的公开抖音号。')
    if len({h.casefold() for h in raw})!=len(raw):
        raise ValueError('所选抖音号包含重复身份。')
    return list(raw)


def _scope_result(row,handles):
    ready,resolved,reason=_selection(row,handles)
    row.update(selection_ready=ready,selection_reason=reason)
    if row.get('product_outcome'):
        return row
    if handles and resolved:
        row['status']='complete'
        row.pop('diagnostic',None)
    elif handles and (row['roster_complete'] or row.get('evidence_scope')=='selection'):
        row['status']='partial'
    return row


def _request(payload):
    owner=payload.get('advertiser_id') or ''
    if owner:
        _full_id(owner)
    return _products(payload),_handles(payload.get('account_ids',[])),owner


def _mode(value):
    if value not in ('auto','api','web'):
        raise ValueError('请选择千川 API 或网页登录方式。')
    return value


def _legacy_row(proof,owner,pid,name,handles,now):
    if not confirmed_saved_selection(proof,owner,pid,handles,now=now):
        return None
    stamp=proof.get('evidence_at',proof.get('checked_at'))
    message='上次批次已选本组抖音号。' if proof['legacy_origin']=='saved_selection' else '上次批次已逐款核对本组抖音号。'
    row=_row(pid,name)
    row.update(account_id=owner,status='complete',source='legacy_batch',cache_source='legacy',
               evidence_scope='selection',legacy_origin=proof['legacy_origin'],evidence_handles=list(handles),
               evidence_at=stamp,expires_at=min(stamp+EVIDENCE_TTL,proof['expires_at']),
               selection_ready=True,selection_reason='',message=message,requires_mall=False,
               accounts=[{'id':h,'name':h,'eligible':True if proof['legacy_origin']=='official_selection' else None,
                          'selected':False,'mall':None,'reason':'','issue':''} for h in handles])
    return row


def _can_retry(row,handles):
    if row.get('evidence_scope')=='selection':
        return not _selection(row,handles)[1]
    if handles and row['roster_complete']:
        return not _selection(row,handles)[1]
    return row['status'] in RETRYABLE or (row['status']=='complete' and not row['accounts_complete'])


def _outdated_managed_result(row,handles):
    # Earlier versions recorded the authorization text before inspecting its checkbox.
    return row.get('source') in ('web','web+api') and any(
        (not handles or a.get('id') in handles) and a.get('eligible') is None and not a.get('issue') and
        a.get('authorization_status')=='on_delivery' and
        a.get('reason')=='官方显示「投放即生效 / 已开启托管授权」，当前尚未显示已生效授权。'
        for a in row.get('accounts',[]) if isinstance(a,dict))


def _read(pid,expected):
    from qianchuan_background import read_background_accounts
    return read_background_accounts(pid,expected_account_id=expected or None)


class BatchAccountJobs:
    """One current job per desktop process. Each retry only replaces the requested unfinished rows."""
    def __init__(self,access,notify,reader=None,*,api_reader=None,database=None,legacy_roster=None,clock=time.time):
        self.access=access
        self.notify=notify
        self.reader=reader or _read
        self.api_reader=api_reader
        self.clock=clock
        self.cache=RosterCache(database) if database else None
        self.legacy_roster=legacy_roster
        self.api_holds={}
        self.lock=threading.RLock()
        self.read_lock=threading.RLock()
        self.job=None

    def _snapshot(self,job=None):
        job=self.job if job is None else job
        if job is None:
            return {'job_id':'','state':'idle','processed':0,'total':0,'advertiser_id':'','cancel_requested':False,
                    'rows':[],'accounts':[],'account_ids':[],'retry_product_ids':[],'attempt':0,
                    'cached_count':0,'legacy_count':0,'attempt_count':0,'read_count':0,'remaining_count':0,'undispatched_count':0}
        rows=copy.deepcopy(list(job['rows'].values()))
        for row in rows:
            if row['status'] in RETRYABLE and not row.get('diagnostic'):
                row['diagnostic']=diagnostic(row['message'],'accounts',row)
                row['message']=row['diagnostic']['reason']
        return {'job_id':job['id'],'state':job['state'],'processed':sum(r['status'] in {'complete','partial','failed','skipped'} for r in rows),
                'total':len(rows),'advertiser_id':job['owner'],'account_ids':list(job['handles']),
                'read_mode':job.get('mode','auto'),'cancel_requested':job['cancel'].is_set(),
                'cached_count':sum(r.get('cache_source') in ('local','legacy') for r in rows),
                'legacy_count':sum(r.get('cache_source')=='legacy' for r in rows),
                'attempt_count':sum(r.get('cache_source')=='attempt' for r in rows),
                'read_count':sum(r.get('read_attempted') is True for r in rows),
                'undispatched_count':sum(r.get('undispatched') is True for r in rows),
                'remaining_count':sum(r['status'] in ('pending','reading') for r in rows),
                'rows':rows,'accounts':_summarize(rows),'retry_product_ids':[r['product_id'] for r in rows if _can_retry(r,job['handles'])],
                'recheck_product_ids':[r['product_id'] for r in rows if r.get('product_outcome')],
                'counts':dict(Counter(r['status'] for r in rows)), 'attempt':job['attempt']}

    def action(self,action,payload=None):
        if payload is None:
            payload={}
        if not isinstance(payload,dict):
            raise ValueError('批量读取参数无效。')
        with self.lock:
            if action=='start':
                return self._start(payload)
            if action=='cached':
                products,handles,owner=_request(payload)
                job=self._new_job(products,handles,owner,'cached',_mode(payload.get('read_mode','auto')))
                job['rows'].update(self._cached(owner,products,handles))
                return self._snapshot(job)
            if action not in ('status','cancel','retry'):
                raise ValueError('未知的整批候选号操作。')
            jid=payload.get('job_id')
            if (action!='status' or jid) and (not self.job or not jid or jid!=self.job['id']):
                raise ValueError('未找到本机当前的整批读取任务。')
            if action=='cancel' and self.job['state']=='running':
                self.job['cancel'].set()
            if action=='retry':
                return self._retry(payload)
            return self._snapshot()

    @staticmethod
    def _new_job(products,handles,owner,state,mode):
        return {'id':uuid.uuid4().hex if state=='running' else '', 'requested':products,'handles':handles,
                'rows':{p:_row(p,n) for p,n in products.items()},'mode':mode,'owner':owner,
                'initial_owner':owner,'state':state,'cancel':threading.Event(),'attempt':1}

    def _start(self,payload):
        products,handles,owner=_request(payload)
        mode=_mode(payload.get('read_mode','auto'))
        force=payload.get('force_refresh') is True
        if self.job and self.job['state']=='running':
            if (set(products)<=set(self.job['requested']) and set(self.job['handles'])==set(handles) and
                    mode==self.job['mode'] and (not owner or owner in (self.job['owner'],self.job['initial_owner']))):
                return self._snapshot()
            raise ValueError('另一批商品正在读取。请先等待完成或取消现有任务。')
        self.job=self._new_job(products,handles,owner,'running',mode)
        if not force:
            self.job['rows'].update(self._cached(owner,products,handles))
        self._launch([p for p,row in self.job['rows'].items() if row['status']=='pending'],force)
        return self._snapshot()

    def _retry(self,payload):
        job=self.job
        if job['state']=='running':
            raise ValueError('请等待本轮读取结束，再重试未完成商品。')
        handles=_handles(payload.get('account_ids',job['handles']))
        retryable=[p for p,row in job['rows'].items() if _can_retry(row,handles)]
        selected=payload.get('product_ids')
        if selected is None:
            selected=retryable
        elif not isinstance(selected,list):
            raise ValueError('请选择需要重试的商品 ID。')
        else:
            retryable.extend(p for p,row in job['rows'].items() if row.get('product_outcome'))
            if payload.get('force_refresh') is True:
                retryable=list(job['rows'])
        selected=list(dict.fromkeys(_full_id(p) for p in selected))
        if not selected or not set(selected)<=set(retryable):
            raise ValueError('仅可重试本批待核对、失败或取消的商品。')
        job.update(state='running',cancel=threading.Event(),attempt=job['attempt']+1,handles=handles,
                   mode=_mode(payload.get('read_mode',job['mode'])))
        for row in job['rows'].values():
            _scope_result(row,handles)
            row['read_attempted']=False
        for pid in selected:
            job['rows'][pid]=_row(pid,job['requested'][pid])
        self._launch(selected,True)
        return self._snapshot()

    def _launch(self,ids,force):
        job=self.job
        try:
            threading.Thread(target=self._run,args=(job,ids,force),daemon=True,name='千川批量读取可选抖音号').start()
        except RuntimeError:
            job['state']='complete'
            for pid in ids:
                job['rows'][pid]=_row(pid,job['requested'][pid],'failed','批量读取线程未能启动。')
            raise

    def _cached(self,owner,products,handles,*,legacy=True):
        if not owner or not products:
            return {}
        observations,attempts=self.cache.observations(owner,products,handles) if self.cache else ({},{})
        now=self.clock()
        hits={}
        for pid,name in products.items():
            stamp,previous,row=observations.get(pid,(0,[],{}))
            attempted,retry_at,failed=attempts.get(pid,(0,0,{}))
            if failed and failed.get('product_id')==pid and not _outdated_managed_result(failed,handles):
                hits[pid]={**failed,'name':name,'account_id':owner,'cache_source':'attempt','evidence_at':attempted,
                           'last_attempt_at':attempted,'retry_after_at':retry_at,'read_attempted':False,'selection_ready':False}
                if attempted>=stamp:
                    continue
            if not row or not 0<=now-stamp<EVIDENCE_TTL or row.get('product_id')!=pid or row.get('account_id')!=owner:
                continue
            terminal=confirmed_product_outcome(row,owner,pid)
            if not terminal:
                if previous and (not handles or not set(handles)<=set(previous)):
                    continue
                if not row.get('roster_complete') or not _selection(row,handles)[1]:
                    continue
            hits[pid]=_scope_result({**row,'name':name,'cache_source':'local','evidence_at':stamp,
                                     'expires_at':stamp+EVIDENCE_TTL,'read_attempted':False},handles)
        missing=[pid for pid in products if pid not in hits]
        if legacy and missing and handles and self.legacy_roster:
            saved=self.legacy_roster(owner,missing,handles)
            for pid in missing:
                row=_legacy_row(saved.get(pid),owner,pid,products[pid],handles,now)
                if row and row['evidence_at']>max(observations.get(pid,(0,))[0],attempts.get(pid,(0,))[0]):
                    hits[pid]=row
        return hits

    def _remember(self,row,owner,handles,stamp,*,stopped=False):
        row['read_attempted']=not stopped
        if not owner:
            return
        if row['status'] in RETRYABLE and not row.get('diagnostic'):
            row['diagnostic']=diagnostic(row['message'],'accounts',row)
        pid=row['product_id']
        resolved=bool(confirmed_product_outcome(row,owner,pid) or
                      (row['account_id']==owner and row.get('roster_complete') and _selection(row,handles)[1]))
        if not row.get('account_id'):
            row['account_id']=owner
        row['evidence_at']=stamp
        if resolved:
            row['expires_at']=stamp+EVIDENCE_TTL
        else:
            row.update(selection_ready=False,last_attempt_at=stamp,retry_after_at=row.get('retry_after_at') or stamp+RETRY_DELAY)
        if self.cache:
            self.cache.remember(owner,pid,handles,stamp,row,resolved,stopped=stopped)

    def _hold(self,owner,route,raw):
        read=raw.get if isinstance(raw,dict) else lambda key:getattr(raw,key,None)
        kind=next((k for k in ('rate_limited','permission_denied','service_unavailable') if read(k) is True),'')
        if not kind:
            return None
        labels={'rate_limited':'千川 API 已限流，本轮停止查询同一接口。',
                'permission_denied':'千川 API 未授予该户本接口权限，本轮停止查询。',
                'service_unavailable':'千川 API 服务暂不可用，本轮停止查询同一接口。'}
        detail=read('message') if isinstance(raw,dict) else str(raw)
        reason=labels[kind]+(' '+diagnostic(detail,'accounts')['reason'] if detail else '')
        delay=read('retry_after')
        if not _valid_time(delay) or delay<0:
            delay=0 if kind=='permission_denied' else 30
        hold=(kind,reason,self.clock()+delay)
        route['holds'][owner]=hold
        self.api_holds[owner]=hold
        if self.cache:
            self.cache.hold_api(owner,hold)
        return hold

    def _api_gate(self,owner,route):
        if owner in route['holds']:
            return route['holds'][owner]
        hold=self.cache.api_hold(owner) if self.cache else self.api_holds.get(owner)
        if hold and route['force'] and self.clock()>=hold[2] and owner not in route['probing']:
            route['probing'][owner]=hold
            return None
        if hold:
            route['holds'][owner]=hold
        return hold

    @staticmethod
    def _held_row(pid,name,owner,hold,dispatched):
        kind,reason,retry_at=hold
        if not dispatched:
            reason='本款尚未向该接口发出请求。'+reason
        row=_row(pid,name,'failed',reason)
        row.update(account_id=owner,source='api',api_issue=kind,retry_after_at=retry_at,undispatched=not dispatched)
        return row

    @staticmethod
    def _route(mode,force):
        return {'mode':mode,'force':force,'holds':{},'probing':{}}

    def _read_one(self,pid,name,owner,read_web,handles,route):
        api=None
        note=''
        if self.api_reader and owner and route['mode']!='web':
            hold=self._api_gate(owner,route)
            if hold:
                return self._held_row(pid,name,owner,hold,False)
            try:
                raw=self.api_reader(pid,owner)
                if raw is not None:
                    if raw.get('product_id')!=pid or raw.get('account_id')!=owner:
                        raise ValueError('API 未返回当前广告账户和本款商品的记录。')
                    hold=self._hold(owner,route,raw)
                    if hold:
                        return self._held_row(pid,name,owner,hold,True)
                    api=_result(raw,pid,name,owner)
                    if owner in route['probing']:
                        route['probing'].pop(owner)
                        self.api_holds.pop(owner,None)
                        if self.cache:
                            self.cache.clear_api(owner)
                    if _selection(api,handles)[1] or route['mode']=='api':
                        return api
                    note=diagnostic(api['message'],'accounts',api)['reason']
            except (OSError,RuntimeError,ValueError) as exc:
                hold=self._hold(owner,route,exc)
                if hold:
                    return self._held_row(pid,name,owner,hold,True)
                note='千川 API · '+diagnostic(exc,'accounts',{'product_id':pid})['reason']
            if owner in route['probing']:
                hold=route['probing'][owner]
                route['holds'][owner]=hold
                return self._held_row(pid,name,owner,hold,bool(note))
        if route['mode']=='api':
            row=_row(pid,name,'failed',note or '当前投放户没有可用的千川 API 授权。')
            row.update(source='api',undispatched=not bool(note))
            return row
        if 'web_error' in route:
            web=_row(pid,name,'failed',route['web_error'],expected_owner=owner)
            web.update(source='web',undispatched=not bool(note))
            return _with_api_evidence(web,api,note) if note else web
        try:
            web=_result(read_web(pid,owner),pid,name,owner)
        except WindowInterrupted:
            raise
        except Exception as exc:
            web=_row(pid,name,'failed',exc,expected_owner=owner)
            web['source']='web'
            if isinstance(exc,SessionError) and exc.code in ('picker_service_error','login_required','permission_required','account_mismatch'):
                route['web_error']=exc
        return _with_api_evidence(web,api,note) if note else web

    def _process(self,pid,name,owner,read_web,handles,route):
        with self.read_lock:
            if owner and not route['force'] and self.cache:
                hit=self._cached(owner,{pid:name},handles,legacy=False).get(pid)
                if hit:
                    return hit
            stamp=self.clock()
            try:
                row=self._read_one(pid,name,owner,read_web,handles,route)
            except WindowInterrupted:
                raise
            except Exception as exc:
                row=_row(pid,name,'failed',exc,expected_owner=owner)
            row=_scope_result(row,handles)
            self._remember(row,owner or row.get('account_id'),handles,stamp,stopped=row.get('undispatched') is True)
            return row

    def read_for_batch(self,owner,product_ids,account_ids,*,force_refresh=False,read_mode='auto'):
        """Read for a saved batch while its caller owns the workbench access lock."""
        owner=_full_id(owner)
        products=_products({'product_ids':product_ids})
        targets=_handles(account_ids)
        if not targets:
            raise ValueError('请勾选本批要使用的抖音号。')
        route=self._route(_mode(read_mode),force_refresh is True)
        rows={} if route['force'] else self._cached(owner,products,targets)
        for pid in products:
            if pid in rows:
                continue
            try:
                rows[pid]=self._process(pid,'',owner,self.reader,targets,route)
            except WindowInterrupted as exc:
                for pending in products:
                    if pending not in rows:
                        rows[pending]=_scope_result(_row(pending,'','cancelled',exc),targets)
                        self._remember(rows[pending],owner,targets,self.clock(),stopped=True)
                break
        return {pid:rows[pid] for pid in products}

    def _run(self,job,ids,force):
        cancel=job['cancel']
        failure=''
        interrupted=''
        route=self._route(job['mode'],force)
        try:
            with ExitStack() as stack:
                opened=False
                access_error=None
                def read_web(pid,owner):
                    nonlocal opened,access_error
                    if not opened:
                        opened=True
                        try:
                            stack.enter_context(self.access())
                        except Exception as exc:
                            access_error=exc
                    if access_error:
                        raise access_error
                    return self.reader(pid,owner)
                for pid in ids:
                    with self.lock:
                        if cancel.is_set():
                            break
                        if job['rows'][pid]['status']!='pending':
                            continue
                        job['rows'][pid]['status']='reading'
                        owner=job['owner']
                    name=job['requested'][pid]
                    try:
                        row=self._process(pid,name,owner or None,read_web,job['handles'],route)
                    except WindowInterrupted as exc:
                        interrupted=str(exc) or '后台工作台已被接管或关闭。'
                        row=_row(pid,name,'cancelled',exc)
                        row['source']='web'
                        self._remember(row,owner,job['handles'],self.clock(),stopped=True)
                    except Exception as exc:
                        row=_row(pid,name,'failed',exc)
                    with self.lock:
                        if row['account_id'] and not job['owner']:
                            job['owner']=row['account_id']
                            if not force:
                                pending={p:job['requested'][p] for p in ids if job['rows'][p]['status']=='pending'}
                                job['rows'].update(self._cached(job['owner'],pending,job['handles']))
                        job['rows'][pid]=row
                    if interrupted:
                        break
        except WindowInterrupted as exc:
            interrupted=str(exc) or '后台工作台已被接管或关闭。'
        except Exception as exc:
            failure=str(exc) or '后台工作台暂不可用。'
        with self.lock:
            for pid in ids:
                if job['rows'][pid]['status'] in ('pending','reading'):
                    status='cancelled' if cancel.is_set() or interrupted else 'failed'
                    why=(interrupted+' 本款尚未读取。') if interrupted else (
                        '本轮已取消，尚未完成读取。' if status=='cancelled' else failure or '本款尚未完成。')
                    job['rows'][pid]=_row(pid,job['requested'][pid],status,why)
                    self._remember(job['rows'][pid],job['owner'],job['handles'],self.clock(),stopped=True)
            cancelled=any(job['rows'][p]['status']=='cancelled' for p in ids)
            job['state']='cancelled' if cancelled else 'complete'
            counts={kind:sum(r['status']==kind for r in job['rows'].values())
                    for kind in ('complete','partial','failed','cancelled','skipped')}
            pending=sum(counts[key] for key in ('partial','failed','cancelled'))
            rows=job['rows'].values()
            verified=sum(r['status']=='complete' and r.get('read_attempted') is True for r in rows)
            restored=sum(r.get('cache_source') in ('local','legacy') and not r.get('product_outcome') for r in rows)
            message=f'本次读取并核对 {verified} 款。' if verified else ''
            if restored:
                message+=f' 已沿用本机记录 {restored} 款。'
            if counts['skipped']:
                message+=f' 千川选品结果已确认，本次跳过 {counts["skipped"]} 款。'
            if pending:
                message+=f' 还有 {pending} 款待核对，可在整批结果中查看原因并重读。'
            message=message.strip() or '本批商品已处理完毕。'
        if self.notify:
            try:
                self.notify('整批可选抖音号读取已取消' if cancelled else '整批可选抖音号读取完成',message)
            except Exception:
                # The result is available in status even if Windows notifications are disabled.
                pass
