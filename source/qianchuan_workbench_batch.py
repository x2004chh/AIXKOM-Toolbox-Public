"""Queue merchant-confirmed Chengfang submissions through the signed-in workbench."""
import json
import re
import threading
import time
import uuid
import qianchuan_batch_archive as batch_archive
from collections import Counter, defaultdict
from copy import deepcopy
from contextlib import contextmanager, nullcontext
from qianchuan_plan_names import preview_names
from qianchuan_plan_groups import validate_independent,plan_groups,group_plan_name
from qianchuan_creation_claims import (api_conflicts, confirm_workbench_creation, release_workbench_creation,
                                       reserve_workbench_creation, workbench_conflicts, unresolved_products)
from decimal import Decimal
from qianchuan_errors import ProductDraftIssue,diagnostic,public_reason
from qianchuan_batch_guidance import row_guidance
import qianchuan_batch_journal as batch_journal
from qianchuan_account_registry import load_accounts
from qianchuan_batch_accounts import PRODUCT_OUTCOMES,confirmed_product_outcome,confirmed_saved_selection
from qianchuan_web_plans import IncompleteProductResult, UnverifiedPlanScope
from qianchuan_webview2 import SessionError
from qianchuan_step_progress import MAX_STEP_HISTORY, STEP_PHASES, clean_detail, report_step

from qianchuan_workbench_form import DraftWindow, _setting, _wanted
from qianchuan_workbench_receipt import WorkbenchReceipts, draft_name, open_plan_view, published_id, success_baseline


# Older batches used these messages for an item that had never reached submission.
_COVERAGE_PENDING = '发布前尚未核实该商品与所选抖音号的计划关系。'
_ROSTER_PENDING = '该款没有已核实可用的所选号，已跳过。'
_RECEIPT_PENDING = {'sending','submitted','unknown','published_pause_pending'}
_DELIVERY_CONFLICT = '千川要求确认投放互斥'
_CANCELLED_CONFLICT = _DELIVERY_CONFLICT+'。本款已退出官方确认窗口，尚未发布。'
_CONFLICT_REASON = '已取消千川的互斥确认，本款尚未发布。继续发布可能删除冲突的全域计划，并终止不可恢复的小店随心推订单。'
_ITEM_READ_CODES = frozenset(('author_picker_unverified','product_search_unverified','draft_read_unverified','material_read_unverified'))
_SHARED_READ_CODES = frozenset(('page_loading','browser_timeout','navigation_timeout','navigation_failed'))
_RECEIPT_DELAYS = (2,5)
_HELD_RECEIPT = '同商品已有待核实的提交回执，已保留本款；其他商品继续处理。'


def _retryable_read(error):
    return (isinstance(error,(IncompleteProductResult,UnverifiedPlanScope,TimeoutError,ConnectionError))
            or isinstance(error,SessionError) and error.code in _ITEM_READ_CODES | _SHARED_READ_CODES)


def _id(value):
    if not isinstance(value, str) or not re.fullmatch(r'[1-9][0-9]{5,19}',value):
        raise ValueError('请从本店清单和登录账户读取完整的账号、商品 ID。')
    return value


def _product_accounts(config, product):
    # Pre-1.8 batches stored one roster for the entire batch.
    if 'product_accounts' in config:
        return config['product_accounts'][product]
    return config['account_ids']


def _mapping(data,key,products,selected):
    if key not in data:
        return None
    mapping=data[key]
    if not isinstance(mapping,dict) or set(mapping)!=set(products):
        raise ValueError('逐款选号需要包括本次全部商品，请刷新整批读取结果。')
    for ids in mapping.values():
        if ids!=[] and not set(_wanted(ids))<=set(selected):
            raise ValueError('逐款抖音号须来自本批勾选的账号。')
    return mapping


def _requested_items(rows,product_ids,item_ids):
    if item_ids is not None:
        if (not isinstance(item_ids,list) or not item_ids or not all(isinstance(i,str) for i in item_ids)
                or len(set(item_ids))!=len(item_ids) or not set(item_ids)<={r['item_id'] for r in rows}):
            raise ValueError('所选计划行已变化，请刷新批次后重新选择。')
        if product_ids is not None:
            products={r['item_id']:r['product_id'] for r in rows}
            if [products[i] for i in item_ids]!=product_ids:
                raise ValueError('计划行与商品不一致，请刷新批次后确认。')
        return list(item_ids)
    if not isinstance(product_ids,list) or not product_ids or any(not isinstance(x,str) for x in product_ids):
        raise ValueError('请选择本次要处理的计划。')
    by_product=defaultdict(list)
    for row in rows:
        by_product[row['product_id']].append(row['item_id'])
    if len(set(product_ids))!=len(product_ids) or any(len(by_product[p])!=1 for p in product_ids):
        raise ValueError('商品已拆为多条计划或本批已变化，请按计划行重新选择。')
    return [by_product[p][0] for p in product_ids]


def _remaining_rows(rows,include_conflicts):
    candidates=[r for r in rows if not (r['has_submission_evidence'] or r['merchant_excluded'] or r.get('recheck_kind')
                                      or r.get('blocked_by_receipt'))]
    stages=[('ready','needs_draft'),('product_failed',)]
    if include_conflicts:
        stages.append(('delivery_conflict',))
    return [r for group in stages for r in candidates if r['status'] in group]


class BatchPublishProgress:
    """Share in-flight preparation phases between a desktop worker and local status calls."""
    def __init__(self,clock=time.time):
        self.clock=clock
        self.lock=threading.Lock()
        self.current={}

    def get(self,batch):
        with self.lock:
            entry=self.current.get(batch)
            return deepcopy(entry[1]) if entry else None

    def report_plans(self,batch,completed,total):
        if not isinstance(batch,str) or not batch or type(completed) is not int or type(total) is not int or not 0<=completed<=total or total<1:
            return
        with self.lock:
            entry=self.current.get(batch)
            if entry and entry[1]['phase']=='checking_plans':
                entry[1].update(plans_read=completed,plans_total=total,updated_at=self.clock())

    @contextmanager
    def begin(self,batch,total,phase='checking_plans'):
        token=object()
        now=self.clock()
        with self.lock:
            if batch in self.current:
                raise ValueError('本批次仍在处理中，请查看当前进度。')
            self.current[batch]=(token,{'phase':phase,'product_id':'','item_id':'','position':0,'total':total,
                                        'started_at':now,'updated_at':now})
        def update(phase,product_id='',position=0,item_id='',*,retry_round=None,error=None,receipt_retry=None,detail=None):
            with self.lock:
                entry=self.current.get(batch)
                if entry and entry[0] is token:
                    if (entry[1]['item_id']!=item_id or entry[1]['product_id']!=product_id or phase=='preparing_draft'):
                        entry[1].pop('steps',None)
                    values=clean_detail(detail)
                    entry[1]['detail']=values
                    if (item_id or product_id) and phase in STEP_PHASES:
                        steps=entry[1].setdefault('steps',[])
                        if not steps or steps[-1]['phase']!=phase or steps[-1]['detail']!=values:
                            steps.append(dict(phase=phase,detail=dict(values),at=self.clock()))
                            del steps[:-MAX_STEP_HISTORY]
                    if phase!='checking_plans':
                        entry[1].pop('plans_read',None)
                        entry[1].pop('plans_total',None)
                    entry[1].update(phase=phase,product_id=product_id,item_id=item_id,position=position,updated_at=self.clock())
                    if retry_round is not None:
                        entry[1]['retry_round']=retry_round
                    if receipt_retry is None:
                        entry[1].pop('receipt_retry',None)
                    else:
                        entry[1]['receipt_retry']=receipt_retry
                    if error:
                        entry[1]['latest_issue']={'item_id':item_id,'product_id':product_id,'message':error}
        try:
            yield update
        finally:
            with self.lock:
                if self.current.get(batch,(None,))[0] is token:
                    del self.current[batch]


@contextmanager
def prepare_for_publish(request):
    from qianchuan_owned_surface import owned_page
    page=owned_page()
    if page is not None:
        from qianchuan_web_draft import prepare_for_publish as prepare_owned
        with prepare_owned(page,request) as prepared:
            yield prepared
        return
    from qianchuan_background import background_action
    with background_action('draft',request['expected_account_id'],request['product_id'],allow_open=True):
        window = DraftWindow(request['expected_account_id'],report=request.get('_report_phase'))
        product = request['product_id']
        proof = window.run(request,product,'apply')
        if proof.get('stage') != 'filled':
            raise ValueError(proof.get('message') or '请核对当前商品草稿。')
        baseline=success_baseline(window,request) if request.get('receipt_key') else None
        button = window.observe_publish_ready(product,request,proof)
        def submit():
            report_step(request.get('_report_phase'),'submitting',label='提交本条计划')
            window._invoke(button)
            report_step(request.get('_report_phase'),'checking_receipt',label='等待千川返回本条计划回执')
            if request.get('receipt_key'):
                return published_id(window, request, baseline)
        yield proof, submit


@contextmanager
def _background_plans(account):
    from qianchuan_background import background_workbench
    with background_workbench('plans',account),open_plan_view() as view:
        yield view


class WorkbenchBatch:
    def __init__(self, database, prepare=prepare_for_publish, plans=None, clock=time.time, current_plans=None, final_plans=None, eligible_accounts=None, progress=None):
        self.database = database
        self.progress = progress if progress is not None else BatchPublishProgress(clock)
        self.prepare = prepare
        self.plans = plans
        self.current_plans = current_plans
        self.final_plans = final_plans
        self.eligible_accounts = eligible_accounts
        self.clock = clock
        self.receipts = WorkbenchReceipts(database,clock)

    def preview(self,data):
        account = _id(data.get('advertiser_id'))
        products = data.get('product_ids')
        if not isinstance(products,list) or not products:
            raise ValueError('请选择要建计划的商品。')
        products = list(dict.fromkeys(_id(p) for p in products))
        config = {'budget':_setting(data.get('budget'),'日预算'), 'roi':_setting(data.get('roi'),'综合营销 ROI'),
                  'account_ids':_wanted(data.get('account_ids')), 'expected_account_id':account,
                  'roster_storage':'per_product_cache',
                  'auto_accounts':data.get('auto_accounts') is True,
                  'include_videos':data.get('include_videos') is True,
                  'pause_when_empty':data.get('pause_when_empty') is True}
        if data.get('verify_new_products') is True:
            config['verify_new_products']=True
        selected=config['account_ids']
        if len({h.casefold() for h in selected})!=len(selected):
            raise ValueError('所选抖音号 ID 重复，请核对。')
        independent=validate_independent(selected,data.get('independent_account_ids',[]))
        if independent:
            config.update(independent_account_ids=independent,verify_new_products=True)
        for key,label in [('commission','含达人佣金出价'),('smart_coupon','智能优惠券'),('aigc_creative','AIGC 动态创意')]:
            if key in data and data[key] is not None:
                if not isinstance(data[key],bool):
                    raise ValueError(label+'设置无效。')
                config[key] = data[key]
        names={}
        if 'naming' in data:
            naming=preview_names(data['naming'])
            names={r['product_id']:r for r in naming['rows']}
            if set(names)!=set(products):
                raise ValueError('命名清单与当前批次商品不一致，请重新预览。')
            config['naming_date']=naming['naming_date']
        target_map=_mapping(data,'product_target_accounts',products,selected)
        mapping=_mapping(data,'product_accounts',products,selected)
        if mapping is not None:
            if not independent and target_map is None and data.get('require_all_accounts') is True and any(
                    ids and set(ids)!=set(selected) for ids in mapping.values()):
                raise ValueError('本批每款须包含全部所选号，部分账号不可用的商品应跳过。')
            config['product_accounts']=mapping
        batch = uuid.uuid4().hex
        with self.database() as db:
            db.execute('INSERT INTO qc_workbench_batches VALUES (?,?,?,?,0)',
                       (batch,account,json.dumps(config,ensure_ascii=False),self.clock()))
            for pos,pid in enumerate(products):
                eligible=_product_accounts(config,pid)
                targets=(target_map[pid] if target_map is not None else selected if independent else eligible or selected)
                groups=plan_groups([h for h in selected if h in targets],independent) or [('shared',[])]
                item=names.get(pid,{})
                for kind,group in groups:
                    self._insert_item(db,batch,pos,account,pid,draft_name(pid),group,
                                      group if set(group)<=set(eligible) else [],kind,config,
                                      base=item.get('plan_name'),name_issue=item.get('reason') if item and item['status']!='ready' else '',
                                      store_scope=bool(independent or target_map is not None))
        return self.status(batch)

    def regroup(self,batch,owner,independent_account_ids,*,expected_item_ids,preview_only=False):
        owner=_id(owner)
        if not batch or type(preview_only) is not bool:
            raise ValueError('请选择要调整抖音号分组的本地批次。')
        with self.database() as db:
            db.execute('BEGIN IMMEDIATE')
            state=self.status(batch,owner=owner,_connection=db)
            if state['archived']:
                raise ValueError('本批已存档，请先恢复再调整。')
            if state['activity']:
                raise ValueError('批次正在处理，请等待本轮结束再调整分组。')
            if expected_item_ids!=[r['item_id'] for r in state['rows']]:
                raise ValueError('批次计划行已变化，请刷新后重新预览分组。')
            selected=state['account_ids']
            independent=validate_independent(selected,independent_account_ids)
            if state['independent_account_ids']==independent:
                return state
            if not state['regroupable_count']:
                raise ValueError('本批没有可以调整分组的未提交计划。')
            config=json.loads(db.execute('SELECT config FROM qc_workbench_batches WHERE batch=?',(batch,)).fetchone()[0])
            config.update(independent_account_ids=independent,verify_new_products=True,roster_storage='per_product_cache')
            originals={r['name']:r for r in db.execute("""SELECT i.name,i.position,
                   CASE WHEN g.tracking IS NULL THEN n.display ELSE g.base_name END AS base
                   FROM qc_workbench_batch_items i LEFT JOIN qc_workbench_item_groups g ON g.tracking=i.name
                   LEFT JOIN qc_workbench_plan_names n ON n.tracking=i.name WHERE i.batch=?""",(batch,))}
            by_product=defaultdict(list)
            for row in state['rows']:
                by_product[row['product_id']].append(row)
            db.execute('SAVEPOINT regroup_plan_rows')
            for product,rows in by_product.items():
                self._regroup_product(db,batch,owner,product,rows,originals,config)
            db.execute('UPDATE qc_workbench_batches SET config=? WHERE batch=?',(json.dumps(config,ensure_ascii=False),batch))
            result=self.status(batch,owner=owner,_connection=db)
            if preview_only:
                db.execute('ROLLBACK TO regroup_plan_rows')
            db.execute('RELEASE regroup_plan_rows')
        return result

    def _regroup_product(self,db,batch,owner,product,rows,originals,config):
        selected=config['account_ids']
        fixed=[]
        pending=[]
        for row in rows:
            (pending if row['regroupable'] else fixed).append(row)
        if not pending:
            return
        occupied={h for row in fixed for h in row['target_account_ids'] or selected}
        targets={h for row in pending for h in row['target_account_ids']}-occupied
        eligible={h for row in pending for h in row['account_ids']}
        independent=config['independent_account_ids']
        desired=plan_groups([h for h in selected if h in targets],independent)
        unchanged={(row['group_kind'],tuple(row['target_account_ids'])):row for row in pending
                   if row['separate_group']==bool(independent)}
        retain={unchanged[kind,tuple(group)]['item_id'] for kind,group in desired if (kind,tuple(group)) in unchanged}
        changed=[row for row in pending if row['item_id'] not in retain]
        if not changed:
            return
        first=originals[changed[0]['item_id']]
        base=first['base']
        issue=next((r['message'] for r in changed if not r['plan_name']),'请补充商品货号。') if base=='' else ''
        previous=sorted(r['item_id'] for r in changed)
        for row in changed:
            tracking=row['item_id']
            db.execute('DELETE FROM qc_workbench_batch_items WHERE batch=? AND name=?',(batch,tracking))
            db.execute('DELETE FROM qc_workbench_plan_names WHERE tracking=?',(tracking,))
            db.execute('DELETE FROM qc_workbench_preflight WHERE tracking=?',(tracking,))
            db.execute('DELETE FROM qc_workbench_item_groups WHERE tracking=?',(tracking,))
            db.execute('DELETE FROM qc_workbench_item_progress WHERE tracking=?',(tracking,))
        for kind,group in desired:
            if (kind,tuple(group)) in unchanged:
                continue
            # The read-only proposal and its saved version receive the same item ID. An old
            # confirmation cannot select a replacement with different accounts or history.
            seed=json.dumps([batch,product,kind,group,previous],ensure_ascii=False)
            tracking=f'商品乘方-{product}-'+uuid.uuid5(uuid.NAMESPACE_URL,seed).hex[:16]
            self._insert_item(db,batch,first['position'],owner,product,tracking,group,
                              group if set(group)<=eligible else [],kind,config,base=base,name_issue=issue,store_scope=True)

    def _insert_item(self,db,batch,pos,account,pid,tracking,targets,handles,kind,config,*,base,name_issue='',store_scope):
        independent=config.get('independent_account_ids',[])
        named=base is not None or bool(independent)
        if named:
            try:
                display=group_plan_name(base if base is not None else '商品乘方-'+pid,targets,kind)
            except ValueError as exc:
                display,name_issue='',str(exc)
            db.execute('INSERT INTO qc_workbench_plan_names(tracking,display) VALUES(?,?)',(tracking,display))
        if store_scope:
            ordinal=config['account_ids'].index(targets[0])+1 if kind=='independent' else 0
            db.execute('INSERT INTO qc_workbench_item_groups VALUES(?,?,?,?,?,?,?)',
                       (tracking,json.dumps(targets),json.dumps(handles),kind,bool(independent),ordinal,base))
        if not targets:
            reason='本次所选抖音号均无需为该商品新建计划。'
        elif not handles:
            reason=_ROSTER_PENDING
        elif name_issue:
            reason=name_issue
        elif self._duplicate(db,account,pid,handles):
            reason='本商品的所选号已有提交记录，请先核对原计划及回执。'
        elif db.execute('SELECT 1 FROM qc_excluded_products WHERE id=?',(pid,)).fetchone():
            reason='本商品已加入排除清单。'
        else:
            reason=''
        db.execute('INSERT INTO qc_workbench_batch_items VALUES (?,?,?,?,?,?,?,?)',
                   (batch,pos,account,pid,tracking,'skipped' if reason else 'ready','',reason or '等待商家确认发布。'))

    @staticmethod
    def _duplicate(db,account,product,selected,exclude_item=None,*,verified_prior_ids=None):
        web=workbench_conflicts(db,account,product,selected,exclude_item=exclude_item)
        api=api_conflicts(db,account,product,selected,verified_prior_ids=verified_prior_ids)
        return sorted(set(web+api))

    def status(self,batch=None,owner=None,*,_connection=None,_include_recent=True,_held_products=None):
        account=_id(owner) if owner else ''
        unresolved_item="""(i.stage IN ('sending','submitted','unknown','published_pause_pending') OR
            (i.stage IN ('ready','needs_draft','skipped','product_failed','delivery_conflict','product_unavailable','product_no_match')
             AND (i.plan!='' OR EXISTS(SELECT 1 FROM qc_workbench_plan_names n WHERE n.tracking=i.name
                AND (n.submitted IS NOT NULL OR COALESCE(n.official_id,'')!=''))
                OR EXISTS(SELECT 1 FROM qc_workbench_receipts r WHERE r.name=i.name))))"""
        open_item=f"""(i.stage NOT IN ('published','paused','skipped','product_unavailable','product_no_match')
            OR (i.stage='skipped' AND i.message LIKE ?) OR {unresolved_item})"""
        with (self.database() if _connection is None else nullcontext(_connection)) as db:
            if not db.in_transaction:
                db.execute('BEGIN')
            if batch:
                meta = db.execute('SELECT * FROM qc_workbench_batches WHERE batch=?',(batch,)).fetchone()
                if meta is None:
                    raise ValueError('本机没有这次发布预览。')
                if account and account!=meta['account']:
                    raise ValueError('本批次与当前投放户不同，请切回对应的投放户。')
            elif account:
                meta = db.execute(f"""SELECT b.* FROM qc_workbench_batches b WHERE b.account=? AND {batch_archive.NOT_ARCHIVED}
                    ORDER BY (b.started=1 AND EXISTS (SELECT 1 FROM qc_workbench_batch_items i
                    WHERE i.batch=b.batch AND {open_item})) DESC,b.created DESC,b.rowid DESC LIMIT 1""",
                    (account,_ROSTER_PENDING+'%')).fetchone()
            else:
                meta = db.execute(f'SELECT b.* FROM qc_workbench_batches b WHERE {batch_archive.NOT_ARCHIVED} ORDER BY b.created DESC,b.rowid DESC LIMIT 1').fetchone()
            if meta is None:
                return {'batch_id':'','rows':[],'can_publish':False,'can_resume':False,'can_reconcile':False,'can_recheck':False,'recheck_count':0,
                        'can_publish_remaining':False,'remaining_count':0,'remaining_with_conflicts_count':0,
                        'activity':None,'receipt_pending_count':0,'submission_evidence_count':0,'regroupable_count':0,
                        'account_ids':[],'independent_account_ids':[],'title':'','created_at':None,'updated_at':None,
                        'archived':False,'pause_requested':False,'paused':False,'archive_message':'','stop_reason':''}
            rows = [dict(row) for row in db.execute("""SELECT i.name AS item_id,i.product AS product_id,COALESCE(n.display,i.name) AS plan_name,
                      g.targets,g.handles,g.kind AS group_kind,g.separate_group,
                      i.stage AS status,i.plan AS plan_id,i.message,n.submitted,n.official_id,p.retried,p.halted,
                      EXISTS(SELECT 1 FROM qc_excluded_products x WHERE x.id=i.product) AS merchant_excluded,
                      EXISTS(SELECT 1 FROM qc_workbench_receipts r WHERE r.name=i.name) AS has_receipt
                      FROM qc_workbench_batch_items i LEFT JOIN qc_workbench_plan_names n ON n.tracking=i.name
                      LEFT JOIN qc_workbench_item_groups g ON g.tracking=i.name
                      LEFT JOIN qc_workbench_item_progress p ON p.tracking=i.name AND p.batch=i.batch
                      WHERE i.batch=? ORDER BY i.position,COALESCE(g.ordinal,0),i.rowid""",(meta['batch'],))]
            archive_data=batch_archive.read(db,meta['batch'],meta['account'])
            held_products=unresolved_products(db,meta['account']) if _held_products is None else _held_products
            recent = [dict(r) for r in db.execute(f"""SELECT b.batch AS batch_id,b.account AS account_id,b.started,
                COUNT(*) AS total,SUM(CASE WHEN {unresolved_item} THEN 1 ELSE 0 END) AS unresolved
                FROM qc_workbench_batches b JOIN qc_workbench_batch_items i ON b.batch=i.batch WHERE b.started=1 AND b.account=?
                AND {batch_archive.NOT_ARCHIVED}
                GROUP BY b.batch HAVING SUM(CASE WHEN {open_item} OR i.stage IN ('product_unavailable','product_no_match') THEN 1 ELSE 0 END)>0
                ORDER BY b.created DESC,b.rowid DESC""",(meta['account'],_ROSTER_PENDING+'%'))] if _include_recent else []
        config = json.loads(meta['config'])
        last_run=batch_journal.attach(archive_data,rows)
        last_stop=''
        for row in rows:
            row['merchant_excluded']=bool(row['merchant_excluded'])
            handles,targets=row.pop('handles'),row.pop('targets')
            row['account_ids']=json.loads(handles) if handles is not None else _product_accounts(config,row['product_id'])
            row['target_account_ids']=json.loads(targets) if targets is not None else row['account_ids'] or config['account_ids']
            row['group_kind']=row['group_kind'] or 'shared'
            row['separate_group']=bool(row['separate_group'])
            status=row['status']
            submitted=row.pop('submitted')
            official=row.pop('official_id')
            recorded=row.pop('has_receipt')
            row['previously_attempted']=bool(row.pop('retried'))
            if row.pop('halted'):
                last_stop=row['item_id']
            has_submission=bool(row['plan_id'] or submitted is not None or official or recorded)
            row['has_submission_evidence']=has_submission or status in _RECEIPT_PENDING or status in ('published','paused')
            row['blocked_by_receipt']=(row['product_id'] in held_products and not row['has_submission_evidence']
                                       and status in ('ready','needs_draft','product_failed','delivery_conflict'))
            if (status in ('ready','needs_draft','skipped','product_failed','delivery_conflict') or status in PRODUCT_OUTCOMES) and has_submission:
                # A stale pre-submission label can never be used as proof that a write did not occur.
                row.update(status='unknown',message='本机留有提交或回执记录，请先核实这款的官方计划。')
                status=row['status']
            elif status=='delivery_conflict' or (status=='needs_draft' and row['message']==_CANCELLED_CONFLICT):
                status='delivery_conflict'
                row['status']=status
                if not row['message'].startswith(_CONFLICT_REASON):
                    row['message']=_CONFLICT_REASON
            elif status in PRODUCT_OUTCOMES:
                row.update(status='skipped',product_outcome=status)
                status='skipped'
            row['regroupable']=(not archive_data.get('archived') and status in ('ready','needs_draft','product_failed','skipped') and
                                not row['has_submission_evidence'] and not row['blocked_by_receipt'] and not row.get('product_outcome') and
                                not (status=='skipped' and row['message'].startswith(('已按选择跳过','所选抖音号都已在',
                                                                    '本次所选抖音号均无需','本商品已加入排除清单'))))
            if status=='needs_draft' and row['message'].startswith(_COVERAGE_PENDING):
                row['recheck_kind']='coverage'
            elif status=='skipped' and not row['account_ids'] and row['message'].startswith(_ROSTER_PENDING):
                row['recheck_kind']='accounts'
            if row.get('recheck_kind'):
                stage='accounts' if row['recheck_kind']=='accounts' else 'lookup'
                row['diagnostic']=diagnostic(row['message'],stage,row)
            elif status in _RECEIPT_PENDING:
                stage='pause' if status=='published_pause_pending' else 'receipt'
                row['diagnostic']=diagnostic(row['message'],stage,row,
                    write_state='confirmed' if status=='published_pause_pending' else 'unknown')
            elif status=='needs_draft':
                row['diagnostic']=diagnostic(row['message'],'draft',row)
            elif status=='delivery_conflict':
                row['diagnostic']=dict(diagnostic(row['message'],'publish',row),code='delivery_conflict',
                    next_action='review_conflict',retryable=False,recovery='普通队列会继续处理其他商品。需要处理本款时，可单独查看互斥影响并选择。')
            elif status=='product_failed':
                stage='lookup' if row['message'].startswith(_COVERAGE_PENDING) else 'draft'
                row['diagnostic']=dict(diagnostic(row['message'],stage,row),next_action='retry_failed',
                    recovery='本款已跳过。可在批次中选择「仅重试失败商品」。')
            elif status=='skipped' and not row.get('product_outcome'):
                row['diagnostic']=dict(diagnostic(row['message'],'draft',row),
                    code='skipped',retryable=False,next_action='check_settings',
                    recovery='如需处理这款，请先核对提示中的货号、可用抖音号或已有计划，再生成新的预览。')
            if 'diagnostic' in row:
                row['message']=row['diagnostic']['reason']
            if status in ('product_failed','delivery_conflict','published','published_pause_pending','paused') or (status=='skipped' and not row.get('recheck_kind')):
                row['previously_attempted']=True
        queued = sum(r['status'] in ('ready','needs_draft') and not r.get('recheck_kind')
                     and not r['blocked_by_receipt'] and not r['merchant_excluded'] for r in rows)
        failed = sum(r['status']=='product_failed' for r in rows)
        conflicts=sum(r['status']=='delivery_conflict' for r in rows)
        available_failed=sum(r['status']=='product_failed' and not r['blocked_by_receipt'] and not r['merchant_excluded'] for r in rows)
        available_conflicts=sum(r['status']=='delivery_conflict' and not r['blocked_by_receipt'] and not r['merchant_excluded'] for r in rows)
        receipt_count=sum(r['status'] in _RECEIPT_PENDING for r in rows)
        archive_fields=batch_archive.public(archive_data,meta,len(rows),self.progress.get(meta['batch']))
        activity=archive_fields['activity']
        archived=archive_fields['archived']
        explanation_state={**archive_fields,'last_run':last_run,'last_stop_item_id':last_stop,
                           'user_paused':archived}
        for row in rows:
            row['guidance']=row_guidance(row,state=explanation_state)
        remaining=_remaining_rows(rows,include_conflicts=True)
        recheck_count=sum(bool(r.get('recheck_kind')) for r in rows)
        return {**archive_fields,'last_run':last_run,'execution_channel':'web',
                'batch_id':meta['batch'],'account_id':meta['account'],'rows':rows,'publishable_count':queued,
                'daily_budget_total':str(Decimal(config['budget'])*queued),'budget':config['budget'],'roi':config['roi'],
                'can_recheck':bool(recheck_count and not activity and not archived),'recheck_count':recheck_count,'started':bool(meta['started']),
                'can_publish':bool(queued and not activity and not archived and not meta['started']),
                'can_resume':bool(queued and not activity and not archived and meta['started']),
                'can_retry_failed':bool(available_failed and not activity and not archived and meta['started']),
                'can_publish_remaining':bool(remaining and not activity and not archived),
                'remaining_count':sum(r['status']!='delivery_conflict' for r in remaining),
                'remaining_with_conflicts_count':len(remaining),
                'failed_count':failed,'retry_daily_budget_total':str(Decimal(config['budget'])*available_failed),
                'conflict_count':conflicts,'conflict_daily_budget_total':str(Decimal(config['budget'])*available_conflicts),
                'can_resolve_conflicts':bool(available_conflicts and not activity and not archived and meta['started']),
                'held_count':sum(r['blocked_by_receipt'] for r in rows),
                'last_stop_item_id':last_stop,
                'can_reconcile':bool(receipt_count and not activity),'receipt_pending_count':receipt_count,
                'submission_evidence_count':sum(r['has_submission_evidence'] for r in rows),'activity':activity,
                'regroupable_count':sum(r['regroupable'] for r in rows),
                'counts':dict(Counter(r['status'] for r in rows)),
                'recent_batches':recent,'account_ids':config['account_ids'],
                'independent_account_ids':config.get('independent_account_ids',[]),'include_videos':config['include_videos'],
                'pause_when_empty':config['pause_when_empty'],'commission':config.get('commission'),
                'smart_coupon':config.get('smart_coupon'),'aigc_creative':config.get('aigc_creative'),
                'naming_date':config.get('naming_date'),
                'auto_accounts':config.get('auto_accounts') is True}

    def archives(self,owner=None):
        account=_id(owner) if owner else None
        fields=('batch_id','account_id','title','created_at','updated_at','archived','pause_requested','paused',
                'archive_message','stop_reason','activity','account_ids','independent_account_ids','counts',
                'remaining_count','remaining_with_conflicts_count','receipt_pending_count','submission_evidence_count',
                'budget','roi','daily_budget_total','failed_count','conflict_count','held_count','started',
                'can_reconcile','last_stop_item_id')
        result=[]
        with self.database() as db:
            db.execute('BEGIN')
            rows=db.execute('SELECT batch,account FROM qc_workbench_batches'+(' WHERE account=?' if account else '')+
                            ' ORDER BY created DESC,rowid DESC',(account,) if account else ()).fetchall()
            held={owner:unresolved_products(db,owner) for owner in {r['account'] for r in rows}}
            for row in rows:
                state=self.status(row['batch'],owner=row['account'],_connection=db,_include_recent=False,
                                  _held_products=held[row['account']])
                summary={key:state[key] for key in fields}
                summary['total']=len(state['rows'])
                summary['product_total']=len({r['product_id'] for r in state['rows']})
                summary['published_count']=sum(state['counts'].get(k,0) for k in ('published','paused','published_pause_pending'))
                summary['remaining_daily_budget_total']=str(Decimal(state['budget'])*state['remaining_count'])
                result.append(summary)
        return {'archives':result}

    def archive(self,batch,owner,*,title=None):
        batch_archive.change(self.database,batch,owner,'archive',self.clock,label=title,activity=self.progress.get(batch))
        return self.status(batch,owner=owner)

    def restore(self,batch,owner):
        batch_archive.change(self.database,batch,owner,'restore',self.clock,activity=self.progress.get(batch))
        return self.status(batch,owner=owner)

    def rename_archive(self,batch,owner,title):
        batch_archive.change(self.database,batch,owner,'rename',self.clock,label=title,activity=self.progress.get(batch))
        return self.status(batch,owner=owner)

    def _archive_requested(self,batch,owner=None,*,connection=None):
        with (self.database() if connection is None else nullcontext(connection)) as db:
            if owner is None:
                row=db.execute('SELECT account FROM qc_workbench_batches WHERE batch=?',(batch,)).fetchone()
                if row is None:raise ValueError('本机没有这次发布预览。')
                owner=row['account']
            return batch_archive.stopped(db,batch,owner)

    @staticmethod
    def _receipt_ref(db,batch,account,row):
        item=db.execute("""SELECT i.name,n.display,n.submitted,n.official_id,f.proof FROM qc_workbench_batch_items i
                    LEFT JOIN qc_workbench_plan_names n ON i.name=n.tracking
                    LEFT JOIN qc_workbench_preflight f ON i.name=f.tracking WHERE i.batch=? AND i.product=? AND i.name=?""",
                    (batch,row['product_id'],row['item_id'])).fetchone()
        if item is None:
            raise ValueError('本次计划行已变化，请刷新批次。')
        return {'tracking':item['name'],'account':account,'name':row['plan_name'],'product':row['product_id'],
                'named':item['display'] is not None,'created':item['submitted'],'authors':row['account_ids'],
                'acknowledged_id':item['official_id'],'plan':row.get('plan_id') or item['official_id'],
                'preflight_zero':json.loads(item['proof']) if item['proof'] else None}

    def _write(self,batch,name,stage,message,plan='',*,connection=None,error=None,error_stage='draft'):
        # A delayed preparation failure must never make an already-claimed write retryable.
        previous = {
            'skipped':('ready','needs_draft','product_failed','delivery_conflict'), 'needs_draft':('ready','needs_draft','product_failed'),
            'product_failed':('ready','needs_draft','product_failed'),
            **dict.fromkeys(PRODUCT_OUTCOMES,('ready','needs_draft','product_failed','delivery_conflict')),
            'submitted':('sending','submitted'),
            'published_pause_pending':('sending','submitted','published_pause_pending'),
            'published':('sending','submitted','published_pause_pending'),
        }[stage]
        with (self.database() if connection is None else nullcontext(connection)) as db:
            slots=','.join('?' for _ in previous)
            guard=""" AND plan='' AND NOT EXISTS(SELECT 1 FROM qc_workbench_plan_names n
                WHERE n.tracking=qc_workbench_batch_items.name AND (n.submitted IS NOT NULL OR COALESCE(n.official_id,'')!=''))
                AND NOT EXISTS(SELECT 1 FROM qc_workbench_receipts r WHERE r.name=qc_workbench_batch_items.name)""" \
                if stage not in ('submitted','published','published_pause_pending') else ''
            changed=db.execute(f'UPDATE qc_workbench_batch_items SET stage=?,message=?,plan=? WHERE batch=? AND name=? AND stage IN ({slots})'+guard,
                       (stage,message,plan,batch,name,*previous)).rowcount
            if stage in ('needs_draft','product_failed'):
                changed+=db.execute("""UPDATE qc_workbench_batch_items SET message=?
                    WHERE batch=? AND name=? AND stage='delivery_conflict' AND plan=''""",
                    (_CONFLICT_REASON+' 本次单独处理未完成。'+message,batch,name)).rowcount
            if changed:
                stored=db.execute('SELECT account,stage,message FROM qc_workbench_batch_items WHERE batch=? AND name=?',
                                  (batch,name)).fetchone()
                batch_journal.outcome(db,batch,stored['account'],name,stored['stage'],stored['message'],self.clock,
                                      error=error,error_stage=error_stage)

    def _record_stop(self,batch,name):
        with self.database() as db:
            db.execute('''INSERT INTO qc_workbench_item_progress(tracking,batch,halted) VALUES(?,?,1)
                ON CONFLICT(tracking) DO UPDATE SET halted=1''',(name,batch))

    def _record_submission_event(self,batch,owner,item,code):
        with self.database() as db:
            db.execute('BEGIN IMMEDIATE')
            batch_journal.submission_event(db,batch,owner,item,code,self.clock)

    def prioritize(self,batch,owner,*,item_ids=None):
        """Move the last unsubmitted stop to the front without preparing or publishing it."""
        _id(owner)
        with self.progress.begin(batch,1,phase='reordering'):
            with self.database() as db:
                db.execute('BEGIN IMMEDIATE')
                state=self.status(batch,owner=owner,_connection=db)
                if state['archived']:
                    raise ValueError('本批已存档，请先恢复再调整队列。')
                ids=_requested_items(state['rows'],None,item_ids)
                row=next((r for r in state['rows'] if r['item_id']==ids[0]),None)
                if (len(ids)!=1 or ids[0]!=state['last_stop_item_id'] or row['blocked_by_receipt']
                        or row['status']!='needs_draft' or row['has_submission_evidence']
                        or row['merchant_excluded'] or row.get('recheck_kind')):
                    raise ValueError('这款已变化或有待核对的提交记录，请刷新批次后再加入队列。')
                first=db.execute('SELECT MIN(position) FROM qc_workbench_batch_items WHERE batch=?',(batch,)).fetchone()[0]
                db.execute('UPDATE qc_workbench_batch_items SET position=? WHERE batch=? AND name=?',(first-1,batch,ids[0]))
                self._write(batch,ids[0],'needs_draft','已重新加入队首，点击开始发布后处理。',connection=db)
                db.execute('UPDATE qc_workbench_item_progress SET halted=0 WHERE batch=? AND tracking=?',(batch,ids[0]))
        return self.status(batch,owner=owner)

    def _match(self,batch,account,row,sent_at=None,*,on_pending=None,on_blocked=None,report=None):
        # Only an account-bound, exact draft name and a real plan ID acknowledge a submission.
        item_pending=False
        try:
            with (self.plans() if self.plans else _background_plans(account)) as view:
                if view.account!=account:
                    raise SessionError('专用登录的广告账户与该批发布账户不同，请选择发布账户后核对回执。',
                                       code='account_mismatch',kind='qianchuan')
                with self.database() as db:
                    ref=self._receipt_ref(db,batch,account,row)
                tracking=ref['tracking']
                seen=view.locate(ref) if hasattr(view,'locate') else view.find(ref)
                if not seen:
                    item_pending=True
                    if on_pending is not None:
                        on_pending('尚未读到本款唯一的新计划，稍候重新核对。')
                    raise ValueError('当前账户仍未匹配到本款的唯一新计划。可稍后在工具箱选择「核对回执」。')
                plan=_id(seen['id'])
                if ref['plan'] and ref['plan']!=plan:
                    raise ValueError('计划名与上次读到的计划 ID 不再一致，请在官方页核对。')
                with self.database() as db:
                    used=db.execute('SELECT 1 FROM qc_workbench_batch_items WHERE account=? AND plan=? AND name!=?',
                                    (account,plan,tracking)).fetchone()
                    if used:
                        raise ValueError('此计划 ID 已被另一批次核对，请检查本次计划回执。')
                    if seen.get('submission_verified') is True and ref['named'] and not ref['acknowledged_id']:
                        if not confirm_workbench_creation(db,tracking,plan):
                            raise ValueError('官方计划与本机提交占用不一致，请核对回执。')
                        ref['acknowledged_id']=plan
                    pause=db.execute('SELECT stage FROM qc_workbench_receipts WHERE name=?',(tracking,)).fetchone()
                if pause and pause['stage']!='paused':
                    if row['status']!='published_pause_pending' or row.get('plan_id')!=plan:
                        self._write(batch,tracking,'published_pause_pending','已找到新计划，等待核对暂停。',plan)
                    def pause_allowed():
                        return not self._archive_requested(batch,account)
                    def pause_window():
                        return sent_at is not None and 0<=time.monotonic()-sent_at<=60 and pause_allowed()
                    just_created=pause_window()
                    recovery=(pause_allowed if not just_created and seen.get('submission_verified') is True
                              and (not ref['named'] or ref['acknowledged_id']==plan) else None)
                    self.receipts.reconcile(view,only_name=tracking,read_only=not just_created,
                                            recover_pause=recovery,pause_window=pause_window if just_created else None,
                                            propagate_session_error=True,report=report)
                    if just_created and pause_window() and (not ref['named'] or ref['acknowledged_id']==plan):
                        self.receipts.pause_just_created(view,tracking,plan,pause_window=pause_window,
                                                        propagate_session_error=True,report=report)
                    with self.database() as db:
                        pause=db.execute('SELECT stage,message FROM qc_workbench_receipts WHERE name=?',(tracking,)).fetchone()
                    if pause['stage']!='paused':
                        self._write(batch,tracking,'published_pause_pending',pause['message'],plan)
                        if on_pending is not None:
                            on_pending(pause['message'])
                        return False
                self._write(batch,tracking,'published','已回读计划 ID 及暂停状态。' if pause else '已回读官方新计划 ID。',plan)
                with self.database() as db:
                    settled=db.execute('SELECT stage,plan FROM qc_workbench_batch_items WHERE batch=? AND name=?',
                                       (batch,tracking)).fetchone()
                if not settled or settled['stage'] not in ('published','paused') or settled['plan']!=plan:
                    raise ValueError('已读到官方计划，但本机提交记录已变化，请先核对这款回执。')
                return True
        except (ValueError,RuntimeError,OSError) as exc:
            if on_pending is not None and _retryable_read(exc):
                on_pending(diagnostic(exc,'receipt')['reason'])
            elif on_blocked is not None and not item_pending:
                on_blocked(diagnostic(exc,'receipt')['reason'])
            with self.database() as db:
                db.execute("""UPDATE qc_workbench_batch_items SET message=? WHERE batch=? AND name=?
                              AND stage IN ('sending','submitted','published_pause_pending')""",(str(exc),batch,row['item_id']))
            return False

    def _confirm_submission(self,batch,account,row,sent_at,advance,position):
        reasons=[]
        blocked=[]
        for attempt in range(len(_RECEIPT_DELAYS)+1):
            reasons.clear()
            if self._match(batch,account,row,sent_at=sent_at,on_pending=reasons.append,on_blocked=blocked.append,
                           report=lambda phase,detail=None:advance(phase,row['product_id'],position,row['item_id'],detail=detail)):
                return 'confirmed'
            if blocked or not reasons:
                return 'stop'
            if attempt==len(_RECEIPT_DELAYS):
                return 'isolated'
            advance('checking_receipt',row['product_id'],position,row['item_id'],
                    receipt_retry=attempt+1,error=reasons[-1])
            time.sleep(_RECEIPT_DELAYS[attempt])

    def _recheck_run_receipts(self,batch,authorized,advance):
        """A late receipt may settle, but a submitted row never re-enters preparation."""
        state=self.status(batch)
        rows=[r for r in state['rows'] if r['item_id'] in authorized and r['status'] in _RECEIPT_PENDING]
        for row in rows:
            if self._archive_requested(batch,state['account_id']):
                return False
            blocked=[]
            advance('checking_receipt',row['product_id'],item_id=row['item_id'])
            if row['status']=='unknown':
                self._normalize_receipt_claim(batch,row['item_id'])
            self._match(batch,state['account_id'],row,on_pending=lambda reason:None,on_blocked=blocked.append,
                        report=lambda phase,detail=None:advance(phase,row['product_id'],item_id=row['item_id'],detail=detail))
            if blocked:
                self._record_stop(batch,row['item_id'])
                return False
        return True

    def _normalize_receipt_claim(self,batch,item):
        # A delayed acknowledgement may arrive while the old stage still says unsubmitted.
        # Keep all evidence and only move to the read-only receipt path.
        with self.database() as db:
            db.execute("""UPDATE qc_workbench_batch_items SET stage='submitted' WHERE batch=? AND name=?
                AND (stage='unknown' OR (stage IN ('ready','needs_draft','product_failed','skipped','delivery_conflict','product_unavailable','product_no_match') AND
                (plan!='' OR EXISTS(SELECT 1 FROM qc_workbench_plan_names n WHERE n.tracking=qc_workbench_batch_items.name
                 AND (n.submitted IS NOT NULL OR COALESCE(n.official_id,'')!='')) OR EXISTS(SELECT 1 FROM qc_workbench_receipts r
                 WHERE r.name=qc_workbench_batch_items.name))))""",(batch,item))

    def reconcile(self,batch,owner=None):
        state=self.status(batch,owner=owner)
        if not state['can_reconcile']:
            return state
        pending=[row for row in state['rows'] if row['status'] in _RECEIPT_PENDING]
        with self.progress.begin(batch,len(pending),phase='checking_receipt') as advance:
            for position,row in enumerate(pending,1):
                advance('checking_receipt',row['product_id'],position,row['item_id'])
                if row['status']=='unknown':
                    self._normalize_receipt_claim(batch,row['item_id'])
                self._match(batch,state['account_id'],row,
                            report=lambda phase,detail=None:advance(phase,row['product_id'],position,row['item_id'],detail=detail))
        return self.status(batch,owner=owner)

    @staticmethod
    def _selected_roster(proof,owner,product,handles):
        if not isinstance(proof,dict) or proof.get('product_id')!=product:
            return None,'尚未取得该投放户、本商品的可选号记录。'
        if proof.get('account_id')!=owner:
            return None,(proof.get('selection_reason') or proof.get('message') or '未能确认可选号所属投放户。'
                         ) if not proof.get('account_id') else '可选号记录属于其他投放户，请核对当前登录。'
        if confirmed_product_outcome(proof,owner,product):
            return False,proof['diagnostic']['reason']
        if proof.get('source')=='legacy_batch':
            if confirmed_saved_selection(proof,owner,product,handles):
                return True,''
            return None,'原批次选号记录已过期或与本次所选抖音号不符。'
        complete=proof.get('roster_complete',proof.get('accounts_complete')) is True
        records=proof.get('accounts')
        reason=proof.get('selection_reason') or proof.get('message') or '所选抖音号的本款资格尚未读全。'
        if not complete or not isinstance(records,list):
            return None,reason
        selected=[]
        for handle in handles:
            matches=[r for r in records if isinstance(r,dict) and str(r.get('id','')).casefold()==handle.casefold()]
            if not matches:
                return False,handle+' 未列入本商品的完整可选号名单。'
            if len(matches)!=1 or matches[0]['id']!=handle or type(matches[0].get('eligible')) is not bool:
                return None,reason
            if not matches[0]['eligible']:
                return False,handle+' 不能投放本商品。'+str(matches[0].get('reason') or '')
            selected.append(matches[0])
        if proof.get('requires_mall') is True and not any(r.get('mall') is True for r in selected):
            return (False if all(r.get('mall') is False for r in selected) else None),reason
        if 'selection_ready' in proof and proof['selection_ready'] is not True:
            return None,reason
        return True,''

    def recheck(self,batch,owner=None,product_ids=None,*,item_ids=None):
        """Recover unsubmitted items using product and handle evidence, without opening a draft."""
        state=self.status(batch,owner=owner)
        if state['activity'] or state['archived']:
            return state
        owner=state['account_id']
        targets={r['item_id']:r for r in state['rows'] if r.get('recheck_kind')}
        explicit=product_ids is not None or item_ids is not None
        if explicit:
            requested=_requested_items(state['rows'],product_ids,item_ids)
            available={**targets,**{r['item_id']:{**r,'recheck_kind':'accounts'} for r in state['rows'] if r.get('product_outcome')}}
            if any(item not in available for item in requested):
                raise ValueError('本款状态已变化，请刷新批次后核对。')
            targets={item:available[item] for item in requested}
        if not targets:
            return state
        rosters={}
        roster_errors={}
        by_refresh=defaultdict(list)
        forced=set()
        for item,row in targets.items():
            if row['recheck_kind']=='accounts':
                # The short legacy message also covers rows that never reached the platform.
                previous_failure=row['message'].startswith(_ROSTER_PENDING) and row['message']!=_ROSTER_PENDING
                force=bool(row.get('product_outcome') or explicit and previous_failure)
                if force:
                    forced.add(item)
                by_refresh[force,tuple(row['target_account_ids'])].append(item)
        for (force,group),items in by_refresh.items():
            if not self.eligible_accounts:
                continue
            try:
                # A merchant explicitly rechecking a platform refusal needs a new official read.
                extra={'force_refresh':True} if force else {}
                ids=[targets[i]['product_id'] for i in items]
                reads=self.eligible_accounts(owner,ids,list(group),**extra)
                if not isinstance(reads,dict):
                    raise ValueError('可选号查询未返回逐款记录。')
                rosters.update({i:reads[p] for i,p in zip(items,ids) if p in reads})
            except (ValueError,RuntimeError,OSError) as exc:
                roster_errors.update(dict.fromkeys(items,diagnostic(exc,'accounts')['reason']))
        groups=defaultdict(list)
        results={}
        restored={}
        for item,row in targets.items():
            pid=row['product_id']
            handles=row['target_account_ids']
            if not row['plan_name']:
                results[item]=('skipped','原批次缺少计划名称，请补全货号后重新预览。')
                continue
            wanted=row['account_ids']
            if row['recheck_kind']=='accounts':
                proof=rosters.get(item)
                if item in forced and isinstance(proof,dict) and (proof.get('source')=='legacy_batch' or
                        proof.get('cache_source') in ('local','legacy','attempt')):
                    proof=None
                verified,reason=self._selected_roster(proof,owner,pid,handles)
                if verified is not True:
                    outcome=confirmed_product_outcome(proof,owner,pid)
                    if outcome:
                        results[item]=(outcome,'千川：'+reason)
                    else:
                        detail=reason if item in rosters else roster_errors.get(item,'请重新读取本款可选抖音号。')
                        if row.get('product_outcome') and verified is None:
                            previous=row['message'].split(' 本次重新检查：',1)[0]
                            results[item]=(row['product_outcome'],previous+' 本次重新检查：'+detail)
                            continue
                        message=('已核实本款所选号不可用。' if verified is False else _ROSTER_PENDING)+detail
                        results[item]=('skipped',message)
                    continue
                restored[item]=wanted=list(handles)
            groups[tuple(sorted(wanted)),row['separate_group']].append(item)
        for (selected,separate),items in groups.items():
            products=[targets[i]['product_id'] for i in items]
            blocked=self._blocked_creations(owner,products,selected,final=len(products)==1 and self.final_plans is not None,
                                            separate_group=separate)
            for item,pid in zip(items,products):
                results[item]=blocked.get(pid,('ready','已核实本款所选抖音号均无计划，等待确认发布。'))
        with self.database() as db:
            db.execute('BEGIN IMMEDIATE')
            if self._archive_requested(batch,owner,connection=db):
                return self.status(batch,owner=owner,_connection=db)
            config=json.loads(db.execute('SELECT config FROM qc_workbench_batches WHERE batch=?',(batch,)).fetchone()[0])
            changed_config=False
            for item,(stage,message) in results.items():
                row=targets[item]
                pid=row['product_id']
                previous=db.execute("""SELECT i.name,g.handles FROM qc_workbench_batch_items i LEFT JOIN qc_workbench_plan_names n
                    ON n.tracking=i.name LEFT JOIN qc_workbench_item_groups g ON g.tracking=i.name
                    WHERE i.batch=? AND i.account=? AND i.name=? AND i.stage=?
                    AND i.message LIKE ? AND i.plan='' AND n.submitted IS NULL AND COALESCE(n.official_id,'')=''
                    AND NOT EXISTS (SELECT 1 FROM qc_workbench_receipts r WHERE r.name=i.name)""",
                    (batch,owner,item,row.get('product_outcome') or row['status'],
                     ('千川：' if row.get('product_outcome') else _ROSTER_PENDING if row['recheck_kind']=='accounts' else _COVERAGE_PENDING)+'%')).fetchone()
                if not previous:
                    continue
                current=json.loads(previous['handles']) if previous['handles'] is not None else _product_accounts(config,pid)
                if current!=row['account_ids']:
                    continue
                if db.execute('SELECT 1 FROM qc_excluded_products WHERE id=?',(pid,)).fetchone():
                    stage,message='skipped','本商品已加入排除清单。'
                elif self._duplicate(db,owner,pid,restored.get(item,row['account_ids']) or row['target_account_ids'],exclude_item=item):
                    stage,message='skipped','本商品的所选号已有提交记录，请先核对原计划及回执。'
                elif item in restored:
                    if previous['handles'] is not None:
                        db.execute('UPDATE qc_workbench_item_groups SET handles=? WHERE tracking=?',(json.dumps(restored[item]),item))
                    else:
                        config.setdefault('product_accounts',{})[pid]=restored[item]
                        changed_config=True
                if stage=='ready' and not config.get('verify_new_products'):
                    config['verify_new_products']=True
                    changed_config=True
                db.execute('UPDATE qc_workbench_batch_items SET stage=?,message=? WHERE batch=? AND name=?',
                           (stage,message,batch,item))
            if changed_config:
                db.execute('UPDATE qc_workbench_batches SET config=? WHERE batch=?',(json.dumps(config,ensure_ascii=False),batch))
        return self.status(batch,owner=owner)

    def _blocked_creations(self,account,products,handles,*,final=False,read_failures=None,preflight=None,separate_group=False):
        pending=_COVERAGE_PENDING
        try:
            verify=self.final_plans if final and self.final_plans else self.current_plans
            if verify is None:
                raise ValueError('未连接当前投放户的计划视图。')
            decisions=verify(account,products,list(handles),**({'separate_group':True} if separate_group else {}))
            if not isinstance(decisions,dict):
                raise ValueError('计划视图未返回逐商品核对结果。')
        except (ValueError,RuntimeError,OSError) as exc:
            reason=diagnostic(exc,'lookup')['reason']
            if read_failures is not None:
                read_failures.append(exc)
            return dict.fromkeys(products,('needs_draft',pending+reason))
        blocked={}
        for product in products:
            result=decisions.get(product)
            status=result.get('action') if isinstance(result,dict) else result
            if status=='repair':
                blocked[product]=('skipped','一个号已有计划，请到「处理补号」给原计划添加缺少的号和视频。')
            elif status=='skip':
                blocked[product]=('skipped','所选抖音号都已在该商品的计划中。')
            elif status!='new':
                reason=diagnostic(result['reason'],'lookup')['reason'] if isinstance(result,dict) and result.get('reason') else ''
                blocked[product]=('needs_draft',pending+reason)
            elif final and preflight is not None and isinstance(result,dict):
                zero=result.get('preflight') or result.get('preflight_zero')
                prior=zero.get('prior_plan_ids',[]) if isinstance(zero,dict) else None
                if (isinstance(zero,dict) and zero.get('account_id')==account and zero.get('product_id')==product
                        and zero.get('account_ids')==sorted(handles) and zero.get('source')=='web_product_filter'
                        and zero.get('complete') is True and type(zero.get('total')) is int
                        and (zero['total']==0 or separate_group and zero['total']>0)
                        and isinstance(prior,list) and len(prior)==zero['total'] and all(isinstance(p,str)
                            and re.fullmatch(r'[1-9][0-9]{5,19}',p) for p in prior) and len(set(prior))==len(prior)
                        and type(zero.get('checked_at')) in (int,float)):
                    preflight[product]=zero
        return blocked

    def skip_conflict(self,batch,owner,product_ids=None,*,item_ids=None):
        owner=_id(owner)
        with self.database() as db:
            db.execute('BEGIN IMMEDIATE')
            state=self.status(batch,owner=owner,_connection=db)
            if state['archived']:
                raise ValueError('本批已存档，请先恢复再处理互斥。')
            chosen=_requested_items(state['rows'],product_ids,item_ids)
            if len(chosen)!=1 or not any(r['item_id']==chosen[0] and r['status']=='delivery_conflict' for r in state['rows']):
                raise ValueError('请选择一条等待确认投放互斥的计划。')
            changed=db.execute("""UPDATE qc_workbench_batch_items SET stage='skipped',message='已按选择跳过本款的投放互斥确认。'
                WHERE batch=? AND account=? AND name=? AND (stage='delivery_conflict' OR (stage='needs_draft' AND message=?)) AND plan=''
                AND NOT EXISTS(SELECT 1 FROM qc_workbench_plan_names n WHERE n.tracking=qc_workbench_batch_items.name
                    AND (n.submitted IS NOT NULL OR COALESCE(n.official_id,'')!=''))
                AND NOT EXISTS(SELECT 1 FROM qc_workbench_receipts r WHERE r.name=qc_workbench_batch_items.name)""",
                (batch,owner,chosen[0],_CANCELLED_CONFLICT)).rowcount
            if changed!=1:
                raise ValueError('该商品的投放互斥状态已变化，请刷新进度。')
        return self.status(batch,owner=owner)

    @staticmethod
    def _normalize_legacy_conflict(db,batch,tracking):
        # Only the old, verified cancellation message can become a new conflict decision.
        db.execute("""UPDATE qc_workbench_batch_items SET stage='delivery_conflict',message=?
            WHERE batch=? AND name=? AND stage='needs_draft' AND message=? AND plan=''
            AND NOT EXISTS(SELECT 1 FROM qc_workbench_plan_names n WHERE n.tracking=qc_workbench_batch_items.name
                AND (n.submitted IS NOT NULL OR COALESCE(n.official_id,'')!=''))
            AND NOT EXISTS(SELECT 1 FROM qc_workbench_receipts r WHERE r.name=qc_workbench_batch_items.name)""",
            (_CONFLICT_REASON,batch,tracking,_CANCELLED_CONFLICT))

    def publish(self,batch,resume=False,owner=None,expected_products=None,*,retry_failed=False,run_limit=None,
                accept_delivery_conflicts=False,expected_items=None,scope=None):
        if (type(accept_delivery_conflicts) is not bool or scope not in (None,'queue','conflicts','remaining')
                or (scope=='conflicts' and not accept_delivery_conflicts) or (retry_failed and scope in ('remaining','conflicts'))):
            raise ValueError('请明确确认本次所选计划的投放互斥处理方式。')
        explicit=expected_items is not None or expected_products is not None
        if (accept_delivery_conflicts or scope=='remaining') and (not owner or not explicit):
            raise ValueError('请先核对本次投放户、计划清单及预算。')
        state=self.status(batch,owner=owner)
        if state.get('archived') or state.get('activity') or (state.get('receipt_pending_count') and (not explicit or not owner)):
            return state
        permission='can_retry_failed' if retry_failed else 'can_resume' if resume else 'can_publish'
        if scope=='remaining':
            permission='can_publish_remaining'
        if not state.get(permission) and (not accept_delivery_conflicts or scope=='remaining'):
            return state
        confirmed=_requested_items(state['rows'],expected_products,expected_items) if explicit else None
        conflicts={r['item_id'] for r in state['rows'] if r['status']=='delivery_conflict'
                   and not r['blocked_by_receipt'] and not r['merchant_excluded']}
        # Older callers used this flag alone to explicitly resolve one known conflict.
        if scope is None and accept_delivery_conflicts and not retry_failed and len(confirmed)==1 and confirmed[0] in conflicts:
            scope='conflicts'
        if scope=='conflicts':
            permission='can_resolve_conflicts'
            if not set(confirmed)<=conflicts or (run_limit is not None and
                    (type(run_limit) is not int or run_limit!=len(confirmed))):
                raise ValueError('本次互斥清单已变化，请核对选择的计划与条数。')
            queued=confirmed
        else:
            if scope=='remaining':
                queued=[r['item_id'] for r in _remaining_rows(state['rows'],include_conflicts=accept_delivery_conflicts)]
            else:
                stages=('product_failed',) if retry_failed else ('ready','needs_draft')
                queued=[r['item_id'] for r in state['rows'] if r['status'] in stages and not r.get('recheck_kind')
                        and not r['blocked_by_receipt'] and not r['merchant_excluded']]
            if run_limit is not None:
                if type(run_limit) is not int or not 1<=run_limit<=len(queued):
                    raise ValueError('本次处理数量已变化，请重新确认商品数量与预算。')
                if confirmed is None:
                    raise ValueError('请选择本次要处理的商品，并确认这几款的预算。')
                queued=queued[:run_limit]
            if (confirmed is not None and confirmed!=queued or confirmed is None and state['independent_account_ids']):
                raise ValueError('本批可提交的商品已经变化，请刷新进度后确认当前商品与预算。')
        if not state.get(permission):
            return state
        phase='loading_batch' if self.final_plans else 'checking_plans'
        with batch_archive.run(self.database,batch,state['account_id'],uuid.uuid4().hex,self.clock), \
                self.progress.begin(batch,len(queued),phase=phase) as advance:
            with self.database() as db:
                db.execute('BEGIN IMMEDIATE')
                batch_journal.begin(db,batch,state['account_id'],queued,
                                    'failed' if retry_failed else scope or 'queue',accept_delivery_conflicts,self.clock)
            try:
                by_id={row['item_id']:row for row in state['rows']}
                self._publish_rows(batch,[by_id[item] for item in queued],advance,accept_delivery_conflicts)
            finally:
                with self.database() as db:
                    db.execute('BEGIN IMMEDIATE')
                    batch_journal.finish(db,batch,state['account_id'],self.clock)
        return self.status(batch,owner=owner)

    def _publish_rows(self,batch,rows,advance,accept_delivery_conflicts=False):
        authorized={r['item_id'] for r in rows}
        for auto_round in range(4):
            if self._archive_requested(batch):
                return
            pending=self._publish_round(batch,rows,advance,accept_delivery_conflicts)
            if pending is None:
                return
            if not self._recheck_run_receipts(batch,authorized,advance):
                return
            state=self.status(batch)
            if not pending:
                return
            by_id={r['item_id']:r for r in state['rows']}
            retry_stages={'needs_draft','delivery_conflict'} if accept_delivery_conflicts else {'needs_draft'}
            for item in pending:
                if item in by_id and by_id[item]['status'] in retry_stages and by_id[item]['merchant_excluded']:
                    self._write(batch,item,'skipped','本商品已加入排除清单。')
                    by_id[item]['status']='skipped'
            retry=[item for item in pending if item in authorized and item in by_id
                   and by_id[item]['status'] in retry_stages and not by_id[item]['has_submission_evidence']
                   and not by_id[item]['merchant_excluded'] and not by_id[item].get('recheck_kind')
                   and not by_id[item]['blocked_by_receipt']]
            if not retry:
                return
            if self._archive_requested(batch):
                return
            if auto_round==3:
                for item in retry:
                    self._write(batch,item,'product_failed','自动重试已达 3 轮，本款已跳过。'+pending[item])
                return
            advance('retry_wait',retry_round=auto_round+1)
            time.sleep(8)
            if self._archive_requested(batch):
                return
            # Retain the activity lock and the exact originally confirmed item IDs.
            # Late receipts or exclusions during the wait must not authorize another send.
            state=self.status(batch)
            by_id={r['item_id']:r for r in state['rows']}
            rows=[by_id[item] for item in retry if item in by_id and by_id[item]['status'] in retry_stages
                  and not by_id[item]['has_submission_evidence'] and not by_id[item].get('recheck_kind')
                  and not by_id[item]['blocked_by_receipt']]
            if not rows:
                return

    def _publish_round(self,batch,rows,advance,accept_delivery_conflicts):
        with self.database() as db:
            db.execute('UPDATE qc_workbench_batches SET started=1 WHERE batch=?',(batch,))
            db.execute('UPDATE qc_workbench_item_progress SET halted=0 WHERE batch=? AND halted=1',(batch,))
            meta=db.execute('SELECT * FROM qc_workbench_batches WHERE batch=?',(batch,)).fetchone()
        config=json.loads(meta['config'])
        blocked={}
        known_handles={a['id'] for a in load_accounts(self.database,meta['account'])}
        groups=defaultdict(list)
        for row in rows:
            handles=tuple(sorted(row['account_ids']))
            if handles and (self.final_plans is not None or config.get('verify_new_products') or set(handles)<=known_handles):
                groups[handles,row['separate_group']].append(row['product_id'])
        # The desktop queue has a bounded, live single-product check immediately before submit.
        # Its saved selection can be resumed without replaying the shop-wide discovery scan.
        if self.final_plans is None:
            for (handles,separate),pending in groups.items():
                blocked[handles,separate]=self._blocked_creations(meta['account'],pending,handles,separate_group=separate)
        shared_read_failures=0
        pending={}
        for position,row in enumerate(rows,1):
            if self._archive_requested(batch,meta['account']):
                return
            product=row['product_id']
            item=row['item_id']
            handles=row['account_ids']
            group=(tuple(sorted(handles)),row['separate_group'])
            request={k:v for k,v in config.items() if k not in ('product_accounts','verify_new_products','independent_account_ids')}
            request.update(phase='apply',product_id=product,plan_name=row['plan_name'],account_ids=handles)
            request['accept_delivery_conflicts']=accept_delivery_conflicts
            request['_report_phase']=lambda phase,detail=None,_product=product,_position=position,_item=item:advance(
                phase,_product,_position,_item,detail=detail)
            request['_report_submission']=lambda code,_owner=meta['account'],_item=item:self._record_submission_event(batch,_owner,_item,code)
            with self.database() as db:
                ref=self._receipt_ref(db,batch,meta['account'],row)
                name=ref['tracking']
                if row['previously_attempted']:
                    db.execute('''INSERT INTO qc_workbench_item_progress(tracking,batch,retried) VALUES(?,?,1)
                        ON CONFLICT(tracking) DO UPDATE SET retried=1''',(name,batch))
                if row['status']=='delivery_conflict':
                    self._normalize_legacy_conflict(db,batch,name)
                if ref['named']:
                    request['receipt_key']=name
                duplicate=self._duplicate(db,meta['account'],product,handles,exclude_item=item)
                excluded=db.execute('SELECT 1 FROM qc_excluded_products WHERE id=?',(product,)).fetchone()
                held=product in unresolved_products(db,meta['account'])
            if excluded:
                self._write(batch,name,'skipped','本商品已加入排除清单。')
                continue
            if held:
                self._write(batch,name,'needs_draft',_HELD_RECEIPT)
                pending[item]=_HELD_RECEIPT
                continue
            if product in blocked.get(group,{}):
                self._write(batch,name,*blocked[group][product])
                continue
            if duplicate:
                self._write(batch,name,'skipped','该商品已有提交记录的抖音号：'+'、'.join(duplicate)+'。请核对原计划，有缺号时使用「处理补号」。')
                continue
            armed=False
            preflight={}
            submitted=None
            try:
                with self.database() as db:
                    db.execute('BEGIN IMMEDIATE')
                    batch_journal.attempt(db,batch,meta['account'],item,self.clock)
                advance('preparing_draft',product,position,item)
                with self.prepare(request) as (proof,submit):
                    if self._archive_requested(batch,meta['account']):
                        return
                    if not self._verified(request,proof):
                        raise ValueError('当前草稿与已确认的商品、账号、设置或素材不一致，请核对后继续。')
                    if group in groups:
                        # The merchant can add a plan while earlier rows or this draft are being prepared.
                        advance('checking_product',product,position,item)
                        read_failures=[]
                        final_check=self._blocked_creations(meta['account'],[product],handles,final=True,
                                                            read_failures=read_failures,preflight=preflight,separate_group=row['separate_group'])
                        if product in final_check:
                            stage,message=final_check[product]
                            if self.final_plans and read_failures:
                                raise read_failures[0]
                            if self.final_plans and stage=='needs_draft':
                                stage='product_failed'
                            self._write(batch,name,stage,message)
                            continue
                    # Reserve before the irreversible platform action. A crash after the
                    # reservation, even before Invoke returns, may only be reconciled.
                    with self.database() as db:
                        db.execute('BEGIN IMMEDIATE')
                        if self._archive_requested(batch,meta['account'],connection=db):
                            return
                        if db.execute('SELECT 1 FROM qc_excluded_products WHERE id=?',(product,)).fetchone():
                            self._write(batch,name,'skipped','本商品已加入排除清单。',connection=db)
                            continue
                        if product in unresolved_products(db,meta['account']):
                            self._write(batch,name,'needs_draft',_HELD_RECEIPT,connection=db)
                            pending[item]=_HELD_RECEIPT
                            continue
                        prior=preflight.get(product,{})
                        prior_ids=prior.get('prior_plan_ids',[]) if 0<=self.clock()-prior.get('checked_at',0)<=60 else []
                        if self._duplicate(db,meta['account'],product,handles,exclude_item=item,verified_prior_ids=prior_ids):
                            self._write(batch,name,'skipped','本机已有同款相关账号的提交记录，请核对原计划和回执。',connection=db)
                            continue
                        claimed=reserve_workbench_creation(db,batch,name,row['status'])
                        if claimed and request['pause_when_empty'] and all(r['count']==0 for r in proof['video_results']):
                            if not self.receipts.record(request,proof,connection=db):
                                raise ValueError('未能登记本款无视频暂停规则，请核对草稿。')
                        if claimed and ref['named']:
                            submitted=self.clock()
                            db.execute('UPDATE qc_workbench_plan_names SET submitted=? WHERE tracking=?',(submitted,name))
                            zero=preflight.get(product)
                            if zero and 0<=submitted-zero['checked_at']<=60:
                                db.execute('INSERT INTO qc_workbench_preflight(tracking,proof) VALUES (?,?)',
                                           (name,json.dumps(zero,separators=(',',':'))))
                    if not claimed:
                        # Another worker can invalidate the originally confirmed scope.
                        return
                    armed=True
                    sent_at=time.monotonic()
                    advance('submitting',product,position,item)
                    official=submit()
                    if ref['named'] and isinstance(official,str) and re.fullmatch(r'[1-9][0-9]{5,19}',official):
                        with self.database() as db:
                            confirm_workbench_creation(db,name,official)
                    self._write(batch,name,'submitted','发布操作已发出，等待官方计划 ID。')
            except Exception as exc:
                if armed:
                    from qianchuan_web_draft import DeliveryConflictConfirmationRequired
                    if isinstance(exc,DeliveryConflictConfirmationRequired):
                        with self.database() as db:
                            db.execute('BEGIN IMMEDIATE')
                            if release_workbench_creation(db,batch,name,submitted,_CONFLICT_REASON):
                                continue
                    self._write(batch,name,'submitted','发布回执待核对。'+public_reason(exc,fallback=''))
                else:
                    if (isinstance(exc,SessionError) and exc.kind=='qianchuan' and exc.code in PRODUCT_OUTCOMES
                            and getattr(exc,'account_id',None)==meta['account']
                            and getattr(exc,'product_id',None)==product):
                        self._write(batch,name,exc.code,'千川：'+diagnostic(exc,'draft')['reason'],error=exc)
                        continue
                    if _retryable_read(exc):
                        reason=diagnostic(exc,'draft')['reason']
                        pending[item]=reason
                        self._write(batch,name,'needs_draft','当前页未读全，将自动重试。'+reason,error=exc,
                                    error_stage='lookup' if isinstance(exc,(IncompleteProductResult,UnverifiedPlanScope)) else 'draft')
                        advance('deferred',product,position,item,error=reason)
                        item_only=isinstance(exc,IncompleteProductResult) or getattr(exc,'code','') in _ITEM_READ_CODES
                        shared_read_failures=0 if item_only else shared_read_failures+1
                        if shared_read_failures<5:
                            continue
                        self._write(batch,name,'needs_draft','连续 5 款未能读取共用的千川页面，本批暂停。'+reason,error=exc)
                        self._record_stop(batch,name)
                        return
                    if isinstance(exc,ProductDraftIssue):
                        reason=diagnostic(exc,'draft')['reason']
                        self._write(batch,name,'product_failed',reason,error=exc)
                        advance('deferred',product,position,item,error=reason)
                        shared_read_failures=0
                        continue
                    reason=public_reason(exc,fallback='未能完成本款草稿。')
                    self._write(batch,name,'needs_draft','本批暂停。'+reason,error=exc)
                    self._record_stop(batch,name)
                    return
            advance('checking_receipt',product,position,item)
            outcome=self._confirm_submission(batch,meta['account'],row,sent_at,advance,position)
            if outcome=='stop':
                self._record_stop(batch,name)
                return
            if outcome=='isolated':
                advance('deferred',product,position,item,error='本款待回执已保留，其他商品继续处理。')
                continue
            shared_read_failures=0
        return pending

    @staticmethod
    def _verified(request,proof):
        if not (proof.get('stage')=='filled' and proof.get('product_id')==request['product_id']
                and proof.get('account_id')==request['expected_account_id'] and proof.get('plan_name')==request['plan_name']
                and proof.get('budget_verified') is True and proof.get('roi_verified') is True
                and sorted(proof.get('author_ids') or [])==sorted(request['account_ids'])):
            return False
        if (Decimal(str(proof['budget']))!=Decimal(request['budget']) or Decimal(str(proof['roi']))!=Decimal(request['roi'])):
            return False
        settings=proof.get('settings',{})
        if settings.get('auto_accounts') is not (request.get('auto_accounts') is True) or settings.get('auto_budget') is not False:
            return False
        if any(key in request and settings.get(key) is not request[key] for key in ('commission','smart_coupon','aigc_creative')):
            return False
        if not (request['include_videos'] or request['pause_when_empty']):
            return True
        results=proof.get('video_results') or []
        return (proof.get('all_videos_verified') is True and proof.get('staged') is True and
                sorted(r['account_id'] for r in results)==sorted(request['account_ids']) and
                all(type(r.get('count')) is int and r['count']>=0 and type(r.get('added')) is int and
                    r['added']==(r['count'] if request['include_videos'] else 0) for r in results))
