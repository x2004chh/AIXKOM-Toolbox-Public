"""Match a manually published Chengfang draft to its new plan before any pause."""
import json
import re
import time
import uuid
from contextlib import contextmanager, nullcontext
from datetime import datetime, timedelta, timezone
from urllib.parse import parse_qs, urlsplit

from doudian_workbench import _UI, _workbench_handles, post_focused_key
from qianchuan_errors import diagnostic, public_reason
from qianchuan_webview2 import SessionError
from qianchuan_step_progress import report_step


_TRANSIENT_SESSION_CODES=frozenset(('page_loading','browser_timeout','navigation_timeout','navigation_failed',
                                   'author_picker_unverified','product_search_unverified','draft_read_unverified'))


def draft_name(product_id):
    if not isinstance(product_id,str) or not re.fullmatch(r'[1-9][0-9]{5,19}',product_id):
        raise ValueError('须提供完整的商品 ID。')
    return f'商品乘方-{product_id}-{uuid.uuid4().hex[:16]}'


def _success_id(words, request):
    """Accept only labelled values from the same creation-success message."""
    if not {'计划创建成功','发布成功','计划发布成功'}.intersection(words):
        return None
    def values(label):
        return [m[1] for value in words if (m:=re.fullmatch(label+r'\s*[:：]\s*(.+)',value.strip()))]
    if values('计划名称')!=[request['plan_name']] or values(r'商品\s*ID')!=[request['product_id']]:
        return None
    ids=values(r'(?:新)?计划\s*ID')
    return ids[0] if len(ids)==1 and re.fullmatch(r'[1-9][0-9]{5,19}',ids[0]) else None


def _success_ids(window, request, hwnd):
    found=set()
    for doc in window._nodes(window.api.ElementFromHandle(hwnd),'Document'):
        url=urlsplit(window._value(doc) or '')
        if (url.scheme!='https' or url.netloc!='qianchuan.jinritemai.com' or
                parse_qs(url.query).get('aavid')!=[request['expected_account_id']]):
            continue
        role=window.api.CreatePropertyCondition(window.u.UIA_AriaRolePropertyId,'dialog')
        dialogs=doc.FindAll(window.u.TreeScope_Descendants,role)
        for index in range(dialogs.Length):
            node=dialogs.GetElement(index)
            if not node.CurrentIsOffscreen:
                plan=_success_id(window._names(node,'Text'),request)
                if plan:
                    found.add(plan)
    return found


def success_baseline(window,request):
    from doudian_workbench import _workbench_handles
    try:
        handles=[hwnd for hwnd in _workbench_handles() if any(window.api.CompareElements(window.doc,d)
                 for d in window._nodes(window.api.ElementFromHandle(hwnd),'Document'))]
        if len(handles)==1:
            return handles[0],_success_ids(window,request,handles[0])
    except (OSError,ValueError,RuntimeError):
        pass
    return None


def published_id(window, request, baseline):
    """Only accept a new success receipt in the same workbench window as the draft."""
    if baseline is None:
        return None
    hwnd,before=baseline
    end=time.monotonic()+2
    while time.monotonic()<end:
        try:
            found=_success_ids(window,request,hwnd)-before
            if len(found)==1:
                return found.pop()
        except (OSError,ValueError,RuntimeError):
            return None
        time.sleep(.15)
    return None


def _creation_time(words):
    times=[m[1] for s in words if (m:=re.fullmatch(r'(?:计划)?创建时间\s*[:：]\s*(\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2})',s))]
    if len(times)!=1:
        return None
    try:
        return datetime.strptime(times[0],'%Y-%m-%d %H:%M:%S').replace(tzinfo=timezone(timedelta(hours=8))).timestamp()
    except ValueError:
        return None


def _new_named_row(rec,plan,words):
    products={m[1] for s in words if (m:=re.fullmatch(r'商品\s*ID\s*[:：]\s*([1-9][0-9]{5,19})',s))}
    if products and products!={rec['product']}:
        return False
    if rec.get('plan'):
        return rec['plan']==plan
    before=rec.get('preflight_zero')
    if isinstance(before,dict) and plan in (before.get('prior_plan_ids') or []):
        return False
    if not rec.get('named'):
        return True
    # A reusable name needs independent evidence of product, roster and creation time.
    rosters=[m[1] for s in words if (m:=re.fullmatch(r'所选抖音号\s*ID\s*[:：]\s*(.+)',s))]
    authors=rec.get('authors') or []
    if isinstance(authors,str):
        authors=json.loads(authors)
    if len(rosters)!=1 or not authors or set(re.split(r'[、，,\s]+',rosters[0].strip()))!=set(authors):
        return False
    created=_creation_time(words)
    return bool(products=={rec['product']} and rec.get('created') and created is not None and
                rec['created']<created<=min(time.time()+1,rec['created']+300))


def _preflight_matches(rec,now,candidate=None,current_ids=None):
    """Compare a complete product snapshot with the same product just after submission."""
    proof=rec.get('preflight_zero')
    if not isinstance(proof,dict):
        return False
    authors=rec.get('authors') or []
    if isinstance(authors,str):
        authors=json.loads(authors)
    checked,sent=proof.get('checked_at'),rec.get('created')
    total=proof.get('total')
    if type(total) is not int or total<0:
        return False
    prior=proof.get('prior_plan_ids',[])
    if not isinstance(prior,list) or len(prior)!=total:
        return False
    if total and (not all(isinstance(i,str) and re.fullmatch(r'[1-9][0-9]{5,19}',i) for i in prior)
                  or len(set(prior))!=total or not candidate or candidate in prior or current_ids is None
                  or set(current_ids)!=set(prior)|{candidate}):
        return False
    return (proof.get('account_id')==rec.get('account') and proof.get('product_id')==rec.get('product') and
            bool(authors) and proof.get('account_ids')==sorted(authors) and len(set(authors))==len(authors) and
            proof.get('source')=='web_product_filter' and proof.get('complete') is True and
            type(checked) in (int,float) and
            type(sent) in (int,float) and 0<=sent-checked<=60 and 0<=now-sent<=300)


def _zero_evidence(payload, verified):
    selected = [str(i) for i in (payload.get('author_ids') or payload.get('account_ids') or [])]
    rows = verified.get('video_results') or []
    if not selected or len(set(selected)) != len(selected) or not isinstance(rows,list):
        return None
    if not all(isinstance(r,dict) and type(r.get('count')) is int and r['count'] == 0 for r in rows):
        return None
    if any(r.get('added',0)!=0 or r.get('selected_ids') or r.get('video_ids') for r in rows):
        return None
    actual = [str(r.get('account_id','')) for r in rows]
    authors = sorted(str(a) for a in verified.get('author_ids') or [])
    if sorted(actual) != authors or authors != sorted(selected):
        return None
    if (verified.get('staged') is not True or verified.get('all_videos_verified') is not True
            or str(verified.get('product_id')) != str(payload.get('product_id'))
            or not payload.get('plan_name') or verified.get('plan_name') != payload['plan_name']
            or not re.fullmatch(r'[1-9][0-9]{4,19}',str(verified.get('account_id','')))):
        return None
    return authors


class WorkbenchReceipts:
    def __init__(self, database, clock=time.time):
        self.database = database
        self.clock = clock

    def record(self, payload, verified, connection=None):
        if payload.get('pause_when_empty') is not True:
            return False
        authors = _zero_evidence(payload,verified)
        if not authors:
            return False
        with (nullcontext(connection) if connection is not None else self.database()) as db:
            key=payload.get('receipt_key') or verified['plan_name']
            if key!=verified['plan_name']:
                if not connection:
                    existing=db.execute("""SELECT r.name FROM qc_workbench_receipts r
                        JOIN qc_workbench_plan_names n ON n.tracking=r.name
                        LEFT JOIN qc_workbench_batch_items i ON i.name=r.name
                        WHERE r.account=? AND r.product=? AND n.display=? AND r.authors=? AND r.stage='waiting'
                        AND r.plan IS NULL AND i.batch IS NULL""",
                        (verified['account_id'],verified['product_id'],verified['plan_name'],json.dumps(authors,ensure_ascii=False))).fetchone()
                    if existing:
                        db.execute('UPDATE qc_workbench_receipts SET created=? WHERE name=?',(self.clock(),existing['name']))
                        return True
                db.execute('INSERT OR IGNORE INTO qc_workbench_plan_names(tracking,display) VALUES(?,?)',(key,verified['plan_name']))
            args=(str(verified['account_id']),str(verified['product_id']),key,
                  json.dumps(authors,ensure_ascii=False))
            db.execute('''INSERT OR IGNORE INTO qc_workbench_receipts
                (account,product,name,authors,created,stage,message)
                VALUES (?,?,?,?,?,'waiting','已记录无视频草稿，等待官方发布后的新计划 ID')''',
                (*args,self.clock()))
            return db.execute('''SELECT 1 FROM qc_workbench_receipts
                            WHERE account=? AND product=? AND name=? AND authors=?''',args).fetchone() is not None

    def status(self):
        with self.database() as db:
            rows=db.execute('''SELECT account AS account_id,product AS product_id,COALESCE(n.display,r.name) AS plan_name,authors,
                        COALESCE(plan,'') AS plan_id,stage AS status,message
                        FROM qc_workbench_receipts r LEFT JOIN qc_workbench_plan_names n ON n.tracking=r.name
                        ORDER BY r.created DESC''').fetchall()
        entries = [dict(row) for row in rows]
        for entry in entries:
            entry['author_ids'] = json.loads(entry.pop('authors'))
            if entry['status']=='pause_requested':
                entry['diagnostic']=diagnostic(entry['message'],'pause',entry,write_state='unknown')
            elif entry['status']=='review':
                entry['diagnostic']=diagnostic(entry['message'],'pause',entry)
        return {'rows':entries}

    def has_pending(self, account=None):
        with self.database() as db:
            return db.execute("""SELECT 1 FROM qc_workbench_receipts WHERE stage!='paused'
                AND (? IS NULL OR account=?) LIMIT 1""",(account,account)).fetchone() is not None

    def _update(self, name, plan, stage, message):
        with self.database() as db:
            db.execute('''UPDATE qc_workbench_receipts SET plan=?,stage=?,message=?
                          WHERE name=? AND (plan IS NULL OR plan=?) AND stage!='paused'
                          AND (stage!='pause_requested' OR ? IN ('pause_requested','paused'))''',
                       (plan,stage,message,name,plan,stage))

    def pause_just_created(self,view,name,plan,*,pause_window=None,propagate_session_error=False,report=None):
        # The merchant-confirmed batch checked the final form immediately before
        # Invoke. This path is reached only on its first, synchronous receipt.
        with self.database() as db:
            row=db.execute("""SELECT COALESCE(n.display,r.name) AS display FROM qc_workbench_receipts r
                          LEFT JOIN qc_workbench_plan_names n ON n.tracking=r.name WHERE account=? AND r.name=?
                          AND plan=? AND stage='needs_confirmation'""",(view.account,name,plan)).fetchone()
        if row:
            self.reconcile(view,{'account_id':view.account,'plan_name':row['display'],'plan_id':plan},
                           pause_window=pause_window,propagate_session_error=propagate_session_error,report=report)

    def reconcile(self, view, confirmed=None, only_name=None, *, read_only=None, recover_pause=None,
                  pause_window=None,propagate_session_error=False,report=None):
        # Batch recovery has its own authorization and requires a fresh formal read.
        # General receipt history remains observational unless the merchant confirms.
        if read_only is None:
            read_only=confirmed is None
        with self.database() as db:
            pending=db.execute("""SELECT r.*,n.display,n.official_id,n.submitted,i.batch,i.plan AS batch_plan,f.proof FROM qc_workbench_receipts r
                               LEFT JOIN qc_workbench_plan_names n ON n.tracking=r.name
                               LEFT JOIN qc_workbench_batch_items i ON i.name=r.name
                               LEFT JOIN qc_workbench_preflight f ON f.tracking=r.name
                               WHERE r.account=? AND r.stage!='paused' ORDER BY r.created""",
                               (view.account,)).fetchall()
        if only_name is not None:
            pending = [rec for rec in pending if rec['name']==only_name]
        if confirmed is not None:
            pending = [rec for rec in pending
                       if rec['stage']=='needs_confirmation' and rec['account']==confirmed.get('account_id')
                       and (rec['display'] or rec['name'])==confirmed.get('plan_name') and rec['plan']==confirmed.get('plan_id')]
            if not pending:
                raise ValueError('该回执与当前账户、计划 ID 或待确认状态不一致。请重新核对。')
        for rec in pending:
            name = rec['name']
            bound_ids={rec[k] for k in ('plan','official_id','batch_plan') if rec[k]}
            plan=next(iter(bound_ids)) if len(bound_ids)==1 else None
            rec=dict(rec,name=rec['display'] or name,named=bool(rec['display']),plan=plan,
                     created=rec['submitted'] if rec['batch'] else rec['created'],
                     preflight_zero=json.loads(rec['proof']) if rec['proof'] else None)
            try:
                if len(bound_ids)>1:
                    raise ValueError('本地回执与批次绑定的计划 ID 不一致，请核对正式计划。')
                report_step(report,'checking_pause' if plan else 'checking_receipt',label='核对无视频新计划的官方状态')
                observed = view.locate(rec) if hasattr(view,'locate') else view.find(rec)
                if not observed:
                    continue
                if not re.fullmatch(r'[1-9][0-9]{5,19}', str(observed['id'])) or (plan and plan!=observed['id']):
                    raise ValueError('新计划 ID 与已记录回执不一致，请手动核对')
                plan = observed['id']
                with self.database() as db:
                    used=db.execute('SELECT 1 FROM qc_workbench_receipts WHERE account=? AND plan=? AND name!=?',
                                    (rec['account'],plan,name)).fetchone()
                if used:
                    raise ValueError('此计划 ID 已属于另一条本机回执，请核对本次新计划。')
                if observed['state']=='paused':
                    self._update(name,plan,'paused','已回读官方状态：已暂停')
                    continue
                # From this point a crash or uncertain response must never repeat a toggle.
                if rec['stage']=='pause_requested':
                    self._update(name,plan,'pause_requested','已请求暂停，等待官方状态或确认弹窗。请在千川核对')
                    continue
                if observed['state']!='active':
                    self._update(name,plan,'review','已取得本批计划 ID，当前状态未确认为可暂停')
                    continue
                verified_signature=None
                verify_empty=getattr(view,'verify_empty',None)
                if (read_only and recover_pause is not None and rec['batch'] and rec['plan']==plan
                        and observed.get('submission_verified') is True and callable(verify_empty) and recover_pause()):
                    self._update(name,plan,'needs_confirmation',
                                 '等待核实正式计划当前素材，可重新核对本批回执。')
                    rec['stage']='needs_confirmation'
                    fresh=verify_empty(rec,plan)
                    if fresh and fresh['id']==plan and fresh.get('submission_verified') is True:
                        if fresh['state']=='paused':
                            self._update(name,plan,'paused','已回读官方状态：已暂停')
                            continue
                        if fresh['state']=='active':
                            observed=fresh
                            verified_signature=fresh.get('signature')
                    if not verified_signature or not recover_pause():
                        self._update(name,plan,'needs_confirmation',
                                     '未能核实本批新计划当前仍无视频。请核对正式计划的商品、所选号及素材后，再核对回执或手动确认。')
                        continue
                elif read_only or (confirmed is None and ((rec['named'] and not rec['official_id']) or not view.unchanged_empty(rec,observed))):
                    self._update(name,plan,'needs_confirmation',
                                 '请在官方计划核对所选抖音号及素材仍与无视频草稿一致，然后确认暂停。')
                    continue
                if pause_window is not None and not pause_window():
                    self._update(name,plan,'needs_confirmation',
                                 '自动暂停窗口已结束。请重新核对本批回执及正式计划素材。')
                    continue
                if not view.can_pause(rec,observed):
                    self._update(name,plan,'review','已定位新计划，未能识别唯一暂停控件，可在官方页暂停后重新核对。')
                    continue
                with self.database() as db:
                    claimed = db.execute('''UPDATE qc_workbench_receipts SET plan=?,stage='pause_requested',message=?
                                            WHERE name=? AND stage=? AND (plan IS NULL OR plan=?)''',
                                         (plan,'已请求暂停，等待官方状态。',name,rec['stage'],plan)).rowcount
                if not claimed:
                    continue
                report_step(report,'pausing_plan',label='暂停已确认无视频的新计划')
                if verified_signature is None:
                    view.pause(rec,plan,confirmed is not None)
                else:
                    view.pause(rec,plan,False,verified_signature=verified_signature)
                report_step(report,'checking_pause',label='回读官方暂停结果')
                fresh = view.find(rec)
                if fresh and fresh['id']==plan and fresh['state']=='paused':
                    self._update(name,plan,'paused','已回读官方状态：已暂停')
            except (RuntimeError,ValueError,OSError) as exc:
                # Keep any previously reserved transition for idempotence.
                message=public_reason(exc)
                if recover_pause is not None and rec['stage']=='needs_confirmation':
                    message+=' 请稍后重新核对本批回执及正式计划素材。'
                with self.database() as db:
                    db.execute("UPDATE qc_workbench_receipts SET message=? WHERE name=? AND stage!='paused'",
                               (message,name))
                # The batch must stop on lost identity/login even when it happens
                # inside a second lookup or after reserving the pause transition.
                # Keep that reservation intact; it is never safe to toggle again.
                if (propagate_session_error and isinstance(exc,SessionError)
                        and exc.code not in _TRANSIENT_SESSION_CODES):
                    raise
        return self.status()


class OfficialPlanView(_UI):
    @staticmethod
    def owner(url):
        parts=urlsplit(url or '')
        if (parts.scheme,parts.hostname,parts.path.rstrip('/'))!=('https','qianchuan.jinritemai.com','/overall-prom'):
            return ''
        query=parse_qs(parts.query)
        if {k.lower() for k in query}.intersection({'adid','ad_id','planid','plan_id','promotion_id'}):
            return ''
        ids=query.get('aavid',[])
        return ids[0] if len(ids)==1 and re.fullmatch(r'[1-9][0-9]+',ids[0]) else ''

    def _context(self, doc, mode='计划视图'):
        address=self._value(doc)
        if not address:
            legacy=self._pattern(doc,'LegacyIAccessible')
            address=legacy.CurrentValue if legacy else ''
        account=self.owner(address)
        if not account:
            return ''
        if hasattr(self.u,'UIA_AriaRolePropertyId'):
            modal=self.api.CreatePropertyCondition(self.u.UIA_AriaRolePropertyId,'dialog')
            dialogs=doc.FindAll(self.u.TreeScope_Descendants,modal)
            if any(not dialogs.GetElement(i).CurrentIsOffscreen for i in range(dialogs.Length)):
                return ''
        active=set()
        for tab in self._nodes(doc,'TabItem'):
            selected=self._pattern(tab,'SelectionItem')
            if selected and selected.CurrentIsSelected:
                active.add(re.sub(r'^Tab\s+\d+\s+of\s+\d+\s+','',tab.CurrentName or '',flags=re.I).strip())
        return account if {'商品',mode}<=active else ''

    def _document(self):
        pages,product_views=[],[]
        for hwnd in _workbench_handles():
            for doc in self._nodes(self.api.ElementFromHandle(hwnd),'Document'):
                account=self._context(doc)
                if account:
                    pages.append((doc,account))
                elif account:=self._context(doc,'商品视图'):
                    product_views.append((doc,account))
        if not pages and len(product_views)==1:
            doc,account=product_views[0]
            tabs=[t for t in self._nodes(doc,'TabItem') if
                  re.fullmatch(r'(?:Tab\s+\d+\s+of\s+\d+\s+)?计划视图',t.CurrentName or '',re.I)]
            if len(tabs)==1 and tabs[0].CurrentIsEnabled:
                pattern=self._pattern(tabs[0],'LegacyIAccessible')
                if pattern and pattern.CurrentDefaultAction=='点击':
                    pattern.DoDefaultAction()
                    end=time.monotonic()+3
                    while time.monotonic()<end:
                        if self._context(doc)==account:
                            pages.append((doc,account))
                            break
                        time.sleep(.12)
        if len(pages)!=1:
            raise ValueError('请打开该广告账户的「乘方 → 商品 → 计划视图」，显示本批新计划后核对回执。')
        doc,self.account=pages[0]
        return doc

    def find(self, rec):
        if self._context(self.doc)!=rec['account']:
            raise ValueError('当前计划页的广告账户或视图已改变')
        hits=[]
        for cell in self._nodes(self.doc,'DataItem'):
            label=cell.CurrentName or ''
            if rec['name'] not in label:
                continue
            words=self._names(cell,'Text')
            if rec['name'] not in words:
                continue
            ids=re.findall(r'(?<![\w])(?:计划\s*)?ID\s*[:：]\s*([1-9][0-9]{5,19})(?![0-9.．…])',label,re.I)
            if len(set(ids))!=1:
                continue
            row=self.api.ControlViewWalker.GetParentElement(cell)
            if not row or row.CurrentControlType!=self.u.UIA_CustomControlTypeId:
                continue
            row_text={s.strip() for s in self._names(row,'Text')}
            if not _new_named_row(rec,ids[0],row_text):
                continue
            paused=bool(row_text & {'已暂停','计划暂停','计划已暂停','已关闭','计划已关闭'})
            active='投放中' in row_text
            if not paused and not active and row_text & {'待投放','审核中','计划审核中'}:
                active=self._control(row) is not None
            state='unknown' if active==paused else 'active' if active else 'paused'
            hits.append({'id':ids[0], 'state':state,'row':row})
        if len(hits)>1:
            raise ValueError('本批计划名称匹配多行，无法唯一定位。')
        return hits[0] if hits else None

    def _search_field(self):
        fields=self._nodes(self.doc,'Edit','输入计划名称/ID后回车搜索')
        if len(fields)==1 and fields[0].CurrentIsEnabled:
            return fields[0]
        return None

    def _search(self,field,query):
        from workbench_quiet import current, search_without_focus
        if current():
            return search_without_focus(self,field,query)
        # Post the search's Return only to the verified workbench edit's focus
        # window. Global key injection could enter a different application's form.
        value=self._pattern(field,'Value')
        if not value or value.CurrentIsReadOnly:
            return False
        field.SetFocus()
        if not self.api.CompareElements(self.api.GetFocusedElement(),field):
            return False
        value.SetValue(query)
        if value.CurrentValue!=query or not self.api.CompareElements(self.api.GetFocusedElement(),field):
            return False
        return post_focused_key(self,field,_workbench_handles(),13,0x1C)

    def locate(self,rec):
        seen=self.find(rec)
        if seen:
            return seen
        field=self._search_field()
        if field is None:
            return None
        if not hasattr(self,'search_before'):
            self.search_before=self._value(field) or ''
        self.last_query=rec['name']
        if not self._search(field,self.last_query):
            return None
        end=time.monotonic()+4
        while time.monotonic()<end:
            seen=self.find(rec)
            if seen:
                return seen
            time.sleep(.2)
        return None

    def restore_search(self):
        if not hasattr(self,'search_before') or self._context(self.doc)!=self.account:
            return
        field=self._search_field()
        if field is not None and self._value(field)==self.last_query and self.search_before!=self.last_query:
            self._search(field,self.search_before)

    def _control(self,row):
        buttons=self._nodes(row,'Button','暂停计划')
        choices=[(b,'Invoke') for b in buttons if b.CurrentIsEnabled and self._pattern(b,'Invoke')]
        if not choices:
            # A row selection checkbox is never a delivery switch.
            for kind in ('Button','CheckBox','Custom'):
                for node in self._nodes(row,kind):
                    if node.CurrentAriaRole != 'switch' or not node.CurrentIsEnabled:
                        continue
                    toggle=self._pattern(node,'Toggle')
                    if toggle and toggle.CurrentToggleState==1:
                        choices.append((node,'Toggle'))
        return choices[0] if len(choices)==1 else None

    def unchanged_empty(self,rec,observed):
        # Explicit labelled fields on the same plan row are needed. Other views
        # collapse accounts and material counts, which require user confirmation.
        fields = {s.strip() for s in self._names(observed['row'],'Text') if s}
        if not any(re.fullmatch(r'已选主页视频[：:]\s*0\s*(?:条|个)',s) for s in fields):
            return False
        values = [m[1] for s in fields if (m := re.fullmatch(r'所选抖音号\s*ID[：:]\s*([\w.,、， -]+)',s))]
        if len(values)!=1:
            return False
        ids = sorted(x for x in re.split(r'[、，,\s]+',values[0].strip()) if x)
        return ids == json.loads(rec['authors'])

    def can_pause(self,rec,observed):
        return self._control(observed['row']) is not None

    def pause(self,rec,plan,confirmed):
        fresh=self.find(rec)
        if not fresh or fresh['id']!=plan or fresh['state']!='active':
            raise ValueError('官方计划状态已变，请先核对')
        if not confirmed and not self.unchanged_empty(rec,fresh):
            raise ValueError('官方计划素材或抖音号已变化，请在千川核对。')
        control=self._control(fresh['row'])
        if not control:
            raise ValueError('官方暂停操作无法唯一确认')
        node,kind=control
        pattern=self._pattern(node,kind)
        if kind=='Toggle':
            if pattern.CurrentToggleState!=1:
                raise ValueError('计划开关已经变化')
            pattern.Toggle()
        else:
            pattern.Invoke()


@contextmanager
def open_plan_view():
    import comtypes
    comtypes.CoInitialize()
    try:
        view=OfficialPlanView()
        try:
            yield view
        finally:
            try:
                view.restore_search()
            except (OSError, RuntimeError, ValueError):
                pass
    finally:
        comtypes.CoUninitialize()
