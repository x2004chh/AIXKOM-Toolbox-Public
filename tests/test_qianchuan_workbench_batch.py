import json
import sys
import tempfile
import threading
import time
import unittest
from contextlib import contextmanager
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1] / 'source'))
from qianchuan_service import QianchuanService
from qianchuan_workbench_batch import BatchPublishProgress,WorkbenchBatch
from qianchuan_batch_accounts import BatchAccountJobs
from qianchuan_webview2 import SessionError


def setUpModule():
    import qianchuan_account_lookup as lookup
    import qianchuan_account_registry as registry
    from unittest.mock import patch
    fixtures = (
        dict(id='samplealpha1', name='示例账号甲', official_name='示例账号甲', verified_name=True),
        dict(id='demo002', name='示例账号乙', official_name='示例账号乙', verified_name=True),
    )
    for module in (lookup, registry):
        account_patch = patch.object(module, 'ACCOUNTS', fixtures)
        account_patch.start()
        unittest.addModuleCleanup(account_patch.stop)


class FakePlatform:
    account='88888888'

    def __init__(self):
        self.lookup={}
        self.submitted=[]
        self.paused=[]
        self.visible=True
        self.timeout=False
        self.override={}
        self.video_count=0

    @contextmanager
    def prepare(self,r):
        ids=r['account_ids']
        proof={'stage':'filled','staged':True,'product_id':r['product_id'],'account_id':self.account,
               'plan_name':r['plan_name'],'author_ids':ids,'budget_verified':True,'roi_verified':True,
               'budget':r['budget'],'roi':r['roi'],'all_videos_verified':True,'settings':{'auto_accounts':False,
                'auto_budget':False,'commission':False},'video_results':[{'account_id':i,'count':self.video_count,
                'added':self.video_count} for i in ids]}
        def publish():
            self.submitted.append(r['product_id'])
            self.lookup[r['plan_name']]=str(10000000+len(self.submitted))
            if self.timeout:
                raise TimeoutError('连接中断')
        yield {**proof,**self.override},publish

    @contextmanager
    def view(self):
        yield self

    def find(self,rec):
        if self.visible and rec['name'] in self.lookup:
            plan=self.lookup[rec['name']]
            return {'id':plan,'state':'paused' if plan in self.paused else 'active'}

    def unchanged_empty(self,rec,observed):
        return False

    def can_pause(self,rec,observed):
        return True

    def pause(self,rec,plan,confirmed):
        self.paused.append(plan)


class BatchTests(unittest.TestCase):
    def setUp(self):
        temp=tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.db=QianchuanService(Path(temp.name)).database
        self.platform=FakePlatform()
        self.queue=WorkbenchBatch(self.db,self.platform.prepare,self.platform.view)
        self.config={'advertiser_id':self.platform.account,'product_ids':['99112233','99112255'],
                     'account_ids':['first','second'],'budget':'145.50','roi':5,
                     'include_videos':True,'pause_when_empty':True}

    def test_limited_run_reserves_only_the_confirmed_prefix_and_cannot_replay_it(self):
        products=['99112233','99112255','99112277','99112299']
        state=self.queue.preview({**self.config,'product_ids':products})
        batch=state['batch_id']
        for ids,limit in ((None,3),(products,3),(products[1:],3),(products[:3],True),(products[:3],5)):
            with self.subTest(ids=ids,limit=limit), self.assertRaises(ValueError):
                self.queue.publish(batch,expected_products=ids,run_limit=limit)
        self.assertEqual(self.platform.submitted,[])
        checks=[]
        def exact(owner,ids,handles):
            checks.extend(ids)
            return {p:'new' for p in ids}
        self.queue.final_plans=exact
        state=self.queue.publish(batch,expected_products=products[:3],run_limit=3)
        self.assertEqual(self.platform.submitted,products[:3])
        self.assertEqual(checks,products[:3])
        self.assertEqual([r['status'] for r in state['rows']],['published']*3+['ready'])
        self.assertEqual(state['daily_budget_total'],'145.50')
        with self.assertRaises(ValueError):
            self.queue.publish(batch,resume=True,expected_products=products[:3],run_limit=3)
        self.assertEqual(self.platform.submitted,products[:3])

    def test_combined_roster_and_recheck_saved_coverage_before_any_draft(self):
        p,q=self.config['product_ids']
        config={**self.config,'require_all_accounts':True,'verify_new_products':True,
                'product_accounts':{p:['first','second'],q:['first','second']}}
        with self.assertRaisesRegex(ValueError,'全部所选号'):
            self.queue.preview({**config,'product_accounts':{p:['first'],q:[]}})
        self.queue.current_plans=lambda owner,products,handles:{p:'repair',q:'review'}
        self.platform.prepare=lambda request:self.fail('已有计划或待核实的商品不应进入草稿')
        self.queue.prepare=self.platform.prepare
        state=self.queue.preview(config)
        self.assertEqual([r['account_ids'] for r in state['rows']],[['first','second']]*2)
        self.assertEqual(state['publishable_count'],2)
        state=self.queue.publish(state['batch_id'])
        self.assertEqual([r['status'] for r in state['rows']],['skipped','needs_draft'])
        self.assertIn('处理补号',state['rows'][0]['message'])
        self.assertFalse(self.platform.submitted)

    def test_platform_confirmed_unsellable_is_saved_separately_and_only_explicit_recheck_can_restore(self):
        p,q=self.config['product_ids']
        owner=self.platform.account
        handles=self.config['account_ids']
        batch=self.queue.preview({**self.config,'product_accounts':{p:[],q:[]}})['batch_id']
        calls=[]
        restored=set()
        def read(pid,advertiser):
            self.assertEqual(advertiser,owner)
            calls.append(pid)
            if pid in restored:
                return dict(product_id=pid,account_id=advertiser,accounts_complete=True,accounts=[
                    dict(id=h,eligible=True,mall=True) for h in handles])
            error=SessionError('商品为非卖品，暂不支持投放。',code='product_unavailable',kind='qianchuan')
            error.product_id,error.account_id=pid,advertiser
            raise error
        self.queue.eligible_accounts=BatchAccountJobs(None,None,read).read_for_batch
        self.queue.current_plans=lambda a,ids,actors:{i:'new' for i in ids}
        first=self.queue.recheck(batch,owner)
        self.assertEqual(first['publishable_count'],0)
        self.assertEqual(first['recheck_count'],0)
        self.assertEqual(calls,[p,q])
        rows=WorkbenchBatch(self.db).status(batch)['rows']
        self.assertTrue(all(r['status']=='skipped' and r['product_outcome']=='product_unavailable' for r in rows))
        self.assertTrue(all('千川：商品为非卖品' in r['message'] and not r.get('recheck_kind') for r in rows))
        self.queue.recheck(batch,owner)
        self.assertEqual(calls,[p,q])
        restored.add(p)
        second=self.queue.recheck(batch,owner,product_ids=[p])
        self.assertEqual(calls,[p,q,p])
        self.assertEqual(second['publishable_count'],1)
        self.assertEqual(second['rows'][0]['account_ids'],handles)
        self.assertTrue(second['can_publish'])
        self.assertEqual(second['rows'][1]['product_outcome'],'product_unavailable')
        self.assertFalse(self.platform.submitted or self.platform.paused)

    def test_preview_only_and_explicit_publish_with_exact_receipts(self):
        initial=self.queue.preview(self.config)
        self.assertEqual(self.platform.submitted,[])
        self.assertEqual((initial['publishable_count'],initial['daily_budget_total']),(2,'291.00'))
        self.assertEqual(len(set(r['plan_name'] for r in initial['rows'])),2)
        self.assertEqual(self.queue.publish(initial['batch_id'],resume=True),initial)
        final=self.queue.publish(initial['batch_id'])
        self.assertEqual([r['status'] for r in final['rows']],['published','published'])
        self.assertEqual(self.platform.paused,['10000001','10000002'])
        self.assertEqual(self.queue.publish(initial['batch_id']),final)
        again=self.queue.preview(self.config)
        self.assertFalse(again['can_publish'])
        self.assertEqual(self.platform.submitted,self.config['product_ids'])

    def test_an_explicit_retry_forces_only_past_failures_and_never_clears_a_refusal_from_a_stale_group(self):
        p,q=self.config['product_ids']
        owner=self.platform.account
        handles=self.config['account_ids']
        batch=self.queue.preview({**self.config,'product_accounts':{p:[],q:[]}})['batch_id']
        with self.db() as db:
            db.execute("UPDATE qc_workbench_batch_items SET stage='product_unavailable',message=? WHERE product=?",
                       ('千川：此商品暂不支持投放。',p))
            db.execute("UPDATE qc_workbench_batch_items SET message=message||? WHERE product=?",('上次连接中断。',q))
        calls=[]
        def read(advertiser,ids,actors,*,force_refresh=False):
            calls.append((ids,force_refresh))
            # Even if a provider erroneously hands back a cached positive during forced refresh,
            # a stored official rejection can be replaced only by an actual fresh read.
            return {pid:{'product_id':pid,'account_id':owner,'status':'complete','cache_source':'local',
                    'accounts_complete':True,'accounts':[{'id':h,'eligible':True} for h in actors]} for pid in ids}
        self.queue.eligible_accounts=read
        self.queue.current_plans=lambda advertiser,products,actors:{pid:'new' for pid in products}
        report=self.queue.recheck(batch,owner,product_ids=[p,q])
        self.assertEqual(calls,[([p,q],True)])
        self.assertEqual(report['rows'][0]['product_outcome'],'product_unavailable')
        self.assertIn('此商品暂不支持投放',report['rows'][0]['message'])
        self.assertFalse(report['rows'][0].get('recheck_kind'))
        self.assertEqual(report['rows'][1]['status'],'skipped')
        self.assertEqual(report['rows'][1]['recheck_kind'],'accounts')
        self.assertFalse(self.platform.submitted)

    def test_unverified_receipt_continues_to_next_item_then_requires_reconcile(self):
        # Submission succeeds but the plan page is unavailable during receipt reading.
        self.platform.visible=False
        batch=self.queue.preview(self.config)['batch_id']
        state=self.queue.publish(batch)
        # Both items are submitted despite receipt reading failing — batch no longer stops.
        self.assertEqual([r['status'] for r in state['rows']],['submitted','submitted'])
        self.assertTrue(state['can_reconcile'])
        self.assertFalse(state['can_resume'])
        # Cannot proceed while receipts are unresolved.
        restored=WorkbenchBatch(self.db,self.platform.prepare,self.platform.view)
        restored.publish(batch,resume=True)
        self.assertEqual(self.platform.submitted,self.config['product_ids'])
        # Once the plan page is available, reconcile reads both receipts.
        self.platform.visible=True
        state=restored.reconcile(batch)
        self.assertFalse(state['can_resume'])
        self.assertEqual(state['rows'][0]['status'],'published_pause_pending')
        self.assertEqual(state['rows'][1]['status'],'published_pause_pending')
        self.assertEqual(self.platform.paused,[])
        # Confirm each pause rule in turn.
        for stored in list(restored.receipts.status()['rows']):
            self.assertEqual(stored['status'],'needs_confirmation')
            restored.receipts.reconcile(self.platform,stored)
        state=restored.reconcile(batch)
        self.assertEqual([r['status'] for r in state['rows']],['published','published'])
        self.assertEqual(sorted(self.platform.paused),['10000001','10000002'])
        self.assertFalse(state['can_resume'])

    def test_late_batch_pause_requires_fresh_official_identity_and_empty_materials(self):
        for outcome in ('empty','unverified','timeout','already_paused'):
            with self.subTest(outcome=outcome):
                pid=str(99300000+('empty','unverified','timeout','already_paused').index(outcome))
                self.platform.visible=False
                self.platform.timeout=True
                verified=[]
                events=[]
                find=FakePlatform.find
                def locate(rec):
                    result=find(self.platform,rec)
                    if result:
                        result.update(submission_verified=True,signature='current-row')
                    return result
                def verify_empty(rec,plan):
                    verified.append((rec['product'],plan,sorted(json.loads(rec['authors']))))
                    if outcome=='timeout':
                        from qianchuan_webview2 import PageTransition
                        raise PageTransition('编辑页跳转超时',executed=True,code='navigation_timeout')
                    if outcome=='already_paused':
                        return dict(locate(rec),state='paused')
                    return locate(rec) if outcome=='empty' else None
                def pause(rec,plan,confirmed,*,verified_signature=None):
                    self.assertEqual(verified_signature,'current-row')
                    self.assertFalse(confirmed)
                    events.append(plan)
                    self.platform.paused.append(plan)
                self.platform.locate=locate
                self.platform.verify_empty=verify_empty
                self.platform.pause=pause
                cfg={**self.config,'product_ids':[pid]}
                batch=self.queue.preview(cfg)['batch_id']
                with patch('qianchuan_workbench_batch.time.sleep'):
                    self.assertEqual(self.queue.publish(batch)['rows'][0]['status'],'submitted')
                self.assertEqual(self.queue.preview(cfg)['rows'][0]['status'],'skipped')
                self.platform.visible=True
                if outcome=='empty':
                    submitted=self.queue.status(batch)['rows'][0]
                    self.assertTrue(self.queue._match(batch,self.platform.account,submitted,sent_at=time.monotonic()-61))
                    row=self.queue.status(batch)['rows'][0]
                else:
                    row=self.queue.reconcile(batch)['rows'][0]
                self.assertEqual(verified,[(pid,row['plan_id'],sorted(cfg['account_ids']))])
                self.assertEqual(events,[row['plan_id']] if outcome=='empty' else [])
                if outcome in ('empty','already_paused'):
                    self.assertEqual(row['status'],'published')
                else:
                    self.assertEqual(row['status'],'published_pause_pending')
                    self.assertIn('核对',row['message'])
                self.assertEqual(self.platform.submitted.count(pid),1)

    def test_local_progress_while_checking_and_preparing_has_zero_receipt_evidence(self):
        progress=BatchPublishProgress()
        entered,release=threading.Event(),threading.Event()
        reader=WorkbenchBatch(self.db,plans=lambda:self.fail('纯本机状态不应打开计划页'),progress=progress)
        config={**self.config,'verify_new_products':True}
        batch=self.queue.preview(config)['batch_id']
        def plans(owner,products,accounts):
            progress.report_plans(batch,3,10)
            progress.report_plans(batch,12,10)
            progress.report_plans(batch,True,10)
            progress.report_plans('other',6,10)
            entered.set()
            release.wait(3)
            return dict.fromkeys(products,'new')
        @contextmanager
        def prepare(request):
            state=reader.status(batch)
            self.assertEqual((state['activity']['phase'],state['activity']['position']),('preparing_draft',1))
            self.assertNotIn('plans_read',state['activity'])
            self.assertEqual(state['receipt_pending_count'],0)
            raise ValueError('专用草稿没有唯一回显本款完整商品 ID。')
            yield
        publisher=WorkbenchBatch(self.db,prepare=prepare,plans=self.platform.view,current_plans=plans,progress=progress)
        result=[]
        worker=threading.Thread(target=lambda:result.append(publisher.publish(batch)))
        worker.start()
        try:
            self.assertTrue(entered.wait(2))
            state=reader.status(batch)
            self.assertEqual([r['status'] for r in state['rows']],['ready','ready'])
            self.assertTrue(state['started'])
            self.assertEqual((state['receipt_pending_count'],state['submission_evidence_count']),(0,0))
            self.assertFalse(state['can_resume'] or state['can_reconcile'])
            self.assertEqual((state['activity']['phase'],state['activity']['plans_read'],state['activity']['plans_total']),
                             ('checking_plans',3,10))
            self.assertEqual(reader.reconcile(batch,owner=self.platform.account),state)
        finally:
            release.set()
            worker.join(3)
        self.assertFalse(worker.is_alive())
        final=result[0]
        self.assertIsNone(final['activity'])
        self.assertEqual([r['status'] for r in final['rows']],['needs_draft','ready'])
        self.assertIn('商品 ID',final['rows'][0]['diagnostic']['reason'])
        self.assertTrue(final['can_resume'])
        self.assertEqual(final['receipt_pending_count'],0)
        self.assertFalse(final['can_reconcile'])
        self.assertEqual(reader.reconcile(batch,owner=self.platform.account),final)
        self.assertFalse(self.platform.submitted or self.platform.paused)

    def test_pending_starts_at_claim_checking_a_receipt_never_applies_a_pause(self):
        progress=BatchPublishProgress()
        reader=WorkbenchBatch(self.db,self.platform.prepare,self.platform.view,progress=progress)
        def confirm_no_pause(*args):
            self.fail('只读回执不应查找暂停按钮')
        call_count=[0]
        @contextmanager
        def prepare(request):
            with self.platform.prepare(request) as (proof,submit):
                def dispatch():
                    call_count[0]+=1
                    state=reader.status(batch)
                    self.assertEqual(state['activity']['phase'],'submitting')
                    # Each successive submission adds one more pending receipt.
                    self.assertEqual(state['receipt_pending_count'],call_count[0])
                    self.assertEqual(state['submission_evidence_count'],call_count[0])
                    self.assertFalse(state['can_reconcile'] or state['can_resume'])
                    return submit()
                yield proof,dispatch
        reader.prepare=prepare
        self.platform.visible=False
        batch=reader.preview(self.config)['batch_id']
        pending=reader.publish(batch)
        self.assertIsNone(pending['activity'])
        self.assertTrue(pending['can_reconcile'])
        self.assertFalse(pending['can_resume'])
        self.platform.visible=True
        self.platform.unchanged_empty=lambda *_:True
        self.platform.can_pause=confirm_no_pause
        seen=reader.reconcile(batch,owner=self.platform.account)
        self.assertEqual((seen['rows'][0]['status'],seen['receipt_pending_count']),('published_pause_pending',2))
        self.assertFalse(seen['can_resume'])
        self.assertFalse(self.platform.paused)
        self.assertEqual(reader.reconcile(batch),seen)
        self.assertEqual(len(self.platform.submitted),2)

    def test_late_acknowledgement_prevents_claiming_and_registering_another_pause(self):
        batch=self.queue.preview(self.config)['batch_id']
        @contextmanager
        def late(request):
            with self.db() as db:
                tracking=db.execute('SELECT name FROM qc_workbench_batch_items WHERE batch=? AND product=?',
                                    (batch,request['product_id'])).fetchone()[0]
                db.execute('INSERT INTO qc_workbench_plan_names(tracking,display,official_id) VALUES(?,?,?)',
                           (tracking,request['plan_name'],'10000009'))
            with self.platform.prepare(request) as prepared:
                yield prepared
        self.queue.prepare=late
        state=self.queue.publish(batch)
        self.assertEqual((state['receipt_pending_count'],state['rows'][0]['status']),(2,'submitted'))
        self.assertFalse(state['can_resume'])
        self.assertFalse(self.queue.receipts.status()['rows'])
        self.assertFalse(self.platform.submitted)
        duplicate=self.queue.preview(self.config)
        self.assertEqual(duplicate['rows'][0]['status'],'skipped')

    def test_progress_clears_on_uncaught_failure_and_rejects_a_second_worker(self):
        progress=BatchPublishProgress()
        with self.assertRaisesRegex(RuntimeError,'模拟中断'):
            with progress.begin('batch-1',2) as advance:
                with self.assertRaises(ValueError):
                    with progress.begin('batch-1',2):
                        self.fail('同批不应同时开始第二轮')
                advance('submitting','99112233',1)
                progress.report_plans('batch-1',1,2)
                self.assertNotIn('plans_read',progress.get('batch-1'))
                raise RuntimeError('模拟中断')
        self.assertIsNone(progress.get('batch-1'))

    def test_timeout_and_competing_batch_never_reissue(self):
        first=self.queue.preview({**self.config,'pause_when_empty':False})['batch_id']
        second=self.queue.preview({**self.config,'pause_when_empty':False})['batch_id']
        self.platform.timeout=True
        self.platform.visible=False
        with patch('qianchuan_workbench_batch.time.sleep'):
            self.queue.publish(first)
            blocked=self.queue.publish(second)
        # First batch submitted both items despite receipt timeouts; second batch finds both blocked.
        self.assertEqual([r['status'] for r in blocked['rows']],['ready','ready'])
        self.assertEqual(blocked['held_count'],2)
        self.assertTrue(all(r['blocked_by_receipt'] for r in blocked['rows']))
        self.assertEqual(self.platform.submitted,self.config['product_ids'])
        self.platform.visible=True
        self.queue.reconcile(first)
        # After reconcile the first batch has no unsubmitted items left; resume is a no-op.
        self.assertEqual(self.queue.publish(first,resume=True)['rows'][1]['status'],'published')
        self.assertEqual(self.platform.submitted,self.config['product_ids'])

    def test_each_product_is_rechecked_after_draft_even_when_the_batch_has_already_checked_it(self):
        p,q=self.config['product_ids']
        picks=['samplealpha1','demo002']
        calls=[]
        def current(owner,products,handles):
            self.assertEqual(owner,self.platform.account)
            self.assertEqual(set(handles),set(picks))
            calls.append(list(products))
            return {pid:'repair' if pid==q and p in self.platform.submitted else 'new' for pid in products}
        self.queue.current_plans=current
        batch=self.queue.preview({**self.config,'account_ids':picks})['batch_id']
        result=self.queue.publish(batch)
        self.assertEqual(calls,[[p,q],[p],[q]])
        self.assertEqual([r['status'] for r in result['rows']],['published','skipped'])
        self.assertIn('补号',result['rows'][1]['message'])
        self.assertEqual(self.platform.submitted,[p])
        self.assertEqual(len(self.queue.receipts.status()['rows']),1)

    def test_final_draft_time_changes_or_unread_relations_never_issue_a_submission(self):
        p,q=self.config['product_ids']
        filled=set()
        offline=True
        @contextmanager
        def prepare(request):
            with self.platform.prepare(request) as draft:
                filled.add(request['product_id'])
                yield draft
        def current(owner,products,handles):
            if products==[q] and q in filled and offline:
                raise RuntimeError('计划页已断线')
            return {pid:'skip' if pid==p and pid in filled else 'new' for pid in products}
        self.queue.prepare=prepare
        self.queue.current_plans=current
        batch=self.queue.preview({**self.config,'verify_new_products':True})['batch_id']
        result=self.queue.publish(batch)
        self.assertEqual([r['status'] for r in result['rows']],['skipped','needs_draft'])
        self.assertIn('都已',result['rows'][0]['message'])
        self.assertIn('断线',result['rows'][1]['message'])
        self.assertFalse(self.platform.submitted)
        self.assertFalse(self.queue.receipts.status()['rows'])
        offline=False
        self.assertFalse(self.queue.publish(batch,resume=True)['can_resume'])
        self.assertTrue(self.queue.recheck(batch)['can_resume'])
        self.assertFalse(self.platform.submitted)
        resumed=self.queue.publish(batch,resume=True)
        self.assertEqual([r['status'] for r in resumed['rows']],['skipped','published'])
        self.assertEqual(self.platform.submitted,[q])

    def test_exclusion_added_while_filling_draft_is_checked_before_reserving(self):
        p=self.config['product_ids'][0]
        @contextmanager
        def prepare(request):
            with self.platform.prepare(request) as draft:
                with self.db() as db:
                    db.execute('INSERT INTO qc_excluded_products VALUES (?,?,?)',(p,'样衣','123'))
                yield draft
        self.queue.prepare=prepare
        batch=self.queue.preview({**self.config,'product_ids':[p]})['batch_id']
        [row]=self.queue.publish(batch)['rows']
        self.assertEqual(row['status'],'skipped')
        self.assertFalse(self.platform.submitted)
        self.assertFalse(self.queue.receipts.status()['rows'])

    def test_previous_campaign_for_other_store_handle_goes_to_repair_for_manual_selection(self):
        cfg={**self.config,'product_ids':['99112233'],'pause_when_empty':False}
        self.queue.current_plans=lambda owner,products,handles:{p:'repair' if self.platform.submitted else 'new' for p in products}
        self.queue.publish(self.queue.preview({**cfg,'account_ids':['samplealpha1']})['batch_id'])
        other=self.queue.preview({**cfg,'account_ids':['demo002']})
        self.assertTrue(other['can_publish'])
        self.assertFalse(other['auto_accounts'])
        [row]=self.queue.publish(other['batch_id'])['rows']
        self.assertEqual(row['status'],'skipped')
        self.assertIn('补号',row['message'])
        both=self.queue.preview({**cfg,'account_ids':['samplealpha1','demo002']})
        self.assertFalse(both['can_publish'])
        self.assertEqual(self.platform.submitted,['99112233'])

    def test_read_only_recovery_of_legacy_115_rows_merges_verified_rosters_into_one_plan_lookup(self):
        products=[str(99000000+n) for n in range(115)]
        handles=['samplealpha1','demo002']
        self.config.update(product_ids=products,account_ids=handles,
                           product_accounts={p:handles if i<92 else [] for i,p in enumerate(products)})
        batch=self.queue.preview(self.config)['batch_id']
        with self.db() as db:
            db.execute('UPDATE qc_workbench_batches SET started=1 WHERE batch=?',(batch,))
            db.execute("""UPDATE qc_workbench_batch_items SET stage='needs_draft',
                message='发布前尚未核实该商品与所选抖音号的计划关系。官方页面地址已在操作前更新。'
                WHERE batch=? AND position<92""",(batch,))
        restored=WorkbenchBatch(self.db,prepare=lambda req:self.fail('只读复核打开了创编页'),
                                plans=lambda:self.fail('只读复核检查了回执或暂停'))
        calls=[]
        def roster(owner,ids,selected):
            self.assertEqual((owner,ids,selected),(self.platform.account,products[92:],handles))
            calls.append('roster')
            result={}
            for p in ids:
                # A third account with unknown permissions does not invalidate the two selected accounts.
                accounts=[{'id':h,'eligible':True,'mall':True} for h in handles]+[{'id':'other','eligible':None}]
                result[p]=dict(product_id=p,account_id=owner,roster_complete=True,accounts_complete=False,accounts=accounts,
                               requires_mall=True,selection_ready=True)
            result[products[-1]]['accounts'][0]['eligible']=False
            result[products[-2]].update(account_id='77777777')
            return result
        def plans(owner,ids,selected):
            self.assertEqual((owner,set(selected)),(self.platform.account,set(handles)))
            self.assertEqual(ids,products[:-2])
            calls.append('plans')
            return {p:{products[0]:'repair',products[1]:'skip',products[2]:'review'}.get(p,'new') for p in ids}
        restored.eligible_accounts=roster
        restored.current_plans=plans
        self.queue.preview({**self.config,'advertiser_id':'77777777'})
        before=restored.status(owner=self.platform.account)
        self.assertEqual(before['batch_id'],batch)
        self.assertEqual((before['recheck_count'],before['publishable_count'],before['can_resume']),(115,0,False))
        with self.assertRaisesRegex(ValueError,'投放户不同'):
            restored.recheck(batch,owner='77777777')
        self.assertFalse(calls)
        result=restored.recheck(batch,owner=self.platform.account)
        self.assertEqual(calls,['roster','plans'])
        self.assertEqual((result['recheck_count'],result['publishable_count'],result['can_resume']),(2,110,True))
        self.assertIn('处理补号',result['rows'][0]['message'])
        self.assertIn('都已',result['rows'][1]['message'])
        self.assertEqual(result['rows'][-1]['status'],'skipped')
        self.assertNotIn('recheck_kind',result['rows'][-1])
        self.assertEqual(result['rows'][-2]['recheck_kind'],'accounts')
        stored=WorkbenchBatch(self.db).status(owner=self.platform.account)
        self.assertEqual(stored['rows'][-3]['account_ids'],handles)
        self.assertEqual(stored['publishable_count'],110)
        self.assertFalse(self.platform.submitted or self.platform.paused)

    def test_recheck_preserves_sent_receipts_unrelated_skips_and_a_concurrent_submission_claim(self):
        products=[str(99110000+n) for n in range(7)]
        batch=self.queue.preview({**self.config,'product_ids':products})['batch_id']
        pending='发布前尚未核实该商品与所选抖音号的计划关系。'
        with self.db() as db:
            db.execute('UPDATE qc_workbench_batches SET started=1 WHERE batch=?',(batch,))
            for i,(status,message) in enumerate([('needs_draft',pending),('published','已发布'),('skipped','缺货号'),('submitted','确认中'),
                                                 ('published_pause_pending','待核实暂停'),('needs_draft',pending),('paused','已暂停')]):
                db.execute('UPDATE qc_workbench_batch_items SET stage=?,message=? WHERE batch=? AND product=?',(status,message,batch,products[i]))
            db.execute("INSERT INTO qc_workbench_plan_names(tracking,display,submitted) SELECT name,'旧记录',42 FROM qc_workbench_batch_items WHERE product=?",(products[5],))
        def plans(owner,ids,selected):
            self.assertEqual(ids,products[:1])
            with self.db() as db:
                db.execute("UPDATE qc_workbench_batch_items SET stage='sending' WHERE batch=? AND product=?",(batch,products[0]))
            return {products[0]:'new'}
        self.queue.current_plans=plans
        state=self.queue.recheck(batch)
        self.assertFalse(state['can_resume'] or state['can_recheck'])
        self.assertTrue(state['can_reconcile'])
        self.assertEqual([r['status'] for r in state['rows']],['sending','published','skipped','submitted','published_pause_pending','unknown','paused'])
        self.assertEqual(self.queue.recheck(batch),state)
        self.assertFalse(self.platform.submitted or self.platform.paused)

    def test_recheck_respects_existing_exclusions_and_final_confirmation_matches_exact_items(self):
        p,q=self.config['product_ids']
        batch=self.queue.preview(self.config)['batch_id']
        with self.db() as db:
            db.execute('UPDATE qc_workbench_batches SET started=1 WHERE batch=?',(batch,))
            db.execute("UPDATE qc_workbench_batch_items SET stage='needs_draft',message='发布前尚未核实该商品与所选抖音号的计划关系。' WHERE batch=?",(batch,))
        calls=[]
        def lookup(owner,ids,handles):
            calls.append(ids)
            with self.db() as db:
                db.execute("INSERT INTO qc_excluded_products VALUES (?,'','')",(p,))
            return dict.fromkeys(ids,'new')
        self.queue.current_plans=lookup
        state=self.queue.recheck(batch)
        self.assertEqual((state['rows'][0]['status'],state['publishable_count'],state['daily_budget_total']),('skipped',1,'145.50'))
        with self.assertRaisesRegex(ValueError,'商品已经变化'):
            self.queue.publish(batch,True,expected_products=[p,q])
        self.assertEqual(calls,[[p,q]])
        self.assertFalse(self.platform.submitted)

    def test_inaccessible_final_read_pauses_and_preserves_unvisited_rows(self):
        products=[str(99440000+n) for n in range(8)]
        def initial(owner,ids,handles):
            return dict.fromkeys(ids,'new')
        calls=[]
        def final(owner,ids,handles):
            calls.append(ids)
            raise ValueError('官方页面地址已在操作前更新。')
        self.queue.current_plans=initial
        self.queue.final_plans=final
        batch=self.queue.preview({**self.config,'product_ids':products,'verify_new_products':True})['batch_id']
        state=self.queue.publish(batch)
        self.assertEqual(calls,[products[:1]])
        self.assertEqual((state['recheck_count'],state['publishable_count'],state['can_resume']),(0,8,True))
        self.assertEqual(state['counts'],{'needs_draft':1,'ready':7})
        self.assertFalse(self.platform.submitted)

    def test_restored_batch_uses_single_product_checks_and_only_retries_a_failed_product(self):
        p,q=self.config['product_ids']
        @contextmanager
        def prepare(req):
            if req['product_id']==p:
                from qianchuan_errors import ProductDraftIssue
                raise ProductDraftIssue('本款的素材面板未能回到草稿。')
            with self.platform.prepare(req) as result:
                yield result
        def full(*_):
            self.fail('续跑不能再次读取整店计划')
        calls=[]
        def exact(owner,products,handles):
            self.assertEqual(owner,self.platform.account)
            self.assertEqual(len(products),1)
            calls.append(products[0])
            return dict.fromkeys(products,'skip' if products==[p] else 'new')
        self.queue.prepare,self.queue.current_plans,self.queue.final_plans=prepare,full,exact
        batch=self.queue.preview(self.config)['batch_id']
        with self.db() as db:
            db.execute('UPDATE qc_workbench_batches SET started=1 WHERE batch=?',(batch,))
            db.execute("UPDATE qc_workbench_batch_items SET stage='needs_draft' WHERE batch=? AND product=?",(batch,p))
        state=self.queue.publish(batch,resume=True,expected_products=[p,q])
        self.assertEqual((state['failed_count'],state['can_retry_failed'],state['retry_daily_budget_total']),(1,True,'145.50'))
        self.assertEqual(calls,[q])
        self.assertEqual(self.platform.submitted,[q])
        self.assertFalse(state['can_resume'])
        self.queue.prepare=self.platform.prepare
        with self.assertRaisesRegex(ValueError,'商品已经变化'):
            self.queue.publish(batch,resume=True,retry_failed=True,expected_products=[p,q])
        final=self.queue.publish(batch,resume=True,retry_failed=True,expected_products=[p])
        self.assertEqual(calls,[q,p])
        self.assertEqual(final['counts'],{'skipped':1,'published':1})
        self.assertEqual(self.platform.submitted,[q])

    def test_document_mismatch_is_pre_submission_and_recoverable(self):
        self.platform.override={'account_id':'12345678'}
        batch=self.queue.preview(self.config)['batch_id']
        state=self.queue.publish(batch)
        self.assertTrue(state['can_resume'])
        self.assertEqual(self.platform.submitted,[])
        self.platform.override={}
        self.platform.video_count=1
        state=self.queue.publish(batch,resume=True)
        self.assertEqual([r['status'] for r in state['rows']],['published','published'])
        self.assertEqual(self.platform.paused,[])

    def test_no_pause_when_video_counts_unknown_or_settings_changed(self):
        for override in ({'all_videos_verified':False},{'settings':{'auto_accounts':True,'auto_budget':False}},
                         {'video_results':[{'account_id':'first','count':0,'added':0}]},
                         {'plan_name':'其他计划'},{'budget':'200.50'}):
            with self.subTest(override=override):
                self.platform.override=override
                state=self.queue.publish(self.queue.preview(self.config)['batch_id'])
                self.assertEqual(state['rows'][0]['status'],'needs_draft')
        self.assertEqual(self.platform.submitted,[])
        self.assertEqual(self.platform.paused,[])

    def test_invalid_accounts_and_missing_batches(self):
        for key,val in [('advertiser_id',''),('product_ids',[]),('account_ids',[]),('roi','NaN'),('budget',-5)]:
            with self.assertRaises(ValueError):
                self.queue.preview({**self.config,key:val})
        self.assertEqual(self.queue.status()['rows'],[])
        with self.assertRaises(ValueError):
            self.queue.status('missing')

    def test_desktop_preview_and_readback_have_no_platform_write(self):
        from desktop import AppApi
        with tempfile.TemporaryDirectory() as temp:
            api=AppApi(data_root=Path(temp))
            with patch('qianchuan_workbench_batch.DraftWindow') as native:
                preview=api.qianchuan_workbench_batch('preview',self.config)
                self.assertTrue(preview['ok'])
                self.assertEqual(preview,api.qianchuan_workbench_batch('status',{}))
                self.assertFalse(api.qianchuan_workbench_batch('publish',{})['ok'])
                native.assert_not_called()
            request={**self.config,'phase':'apply','product_id':self.config['product_ids'][0],
                     'plan_name':'caller-supplied-name','staged':True,'video_results':[]}
            def unverified(r):
                self.assertNotEqual(r['plan_name'],request['plan_name'])
                return {'stage':'manual'}
            with patch.object(api,'_owned_window') as isolated, patch('qianchuan_workbench_form.prepare_draft',side_effect=unverified):
                response=api.prepare_qianchuan_form(request)
            if sys.platform=='win32':
                self.assertFalse(response['data']['pause_registered'])
                isolated.assert_called_once_with('draft', request.get('expected_account_id'), request['product_id'])
            self.assertEqual(api.qianchuan_workbench_receipt('status',{})['data']['rows'],[])

    def test_transient_picker_error_skips_item_and_continues_queue(self):
        p,q=self.config['product_ids']
        batch=self.queue.preview(self.config)['batch_id']
        # Simulate author_picker_unverified on first product, second should still publish.
        call_count=[0]
        original_prepare=self.platform.prepare
        @contextmanager
        def flaky_prepare(r):
            call_count[0]+=1
            if r['product_id']==p and call_count[0]==1:
                exc=SessionError('抖音号候选分页没有刷新。',code='author_picker_unverified',kind='qianchuan')
                raise exc
            with original_prepare(r) as result:
                yield result
        self.queue.prepare=flaky_prepare
        activities=[]
        def wait(seconds):
            self.assertEqual(seconds,8)
            active=self.queue.status(batch)
            activities.append(active['activity'])
            self.assertEqual(active['counts'],{'needs_draft':1,'published':1})
            self.assertFalse(active['can_resume'])
            self.assertEqual(self.queue.publish(batch,resume=True)['activity'],active['activity'])
        with patch('qianchuan_workbench_batch.time.sleep',side_effect=wait) as sleep:
            state=self.queue.publish(batch)
        statuses={r['product_id']:r['status'] for r in state['rows']}
        self.assertEqual(statuses[p],'published')
        self.assertEqual(statuses[q],'published')
        self.assertEqual(self.platform.submitted,[q,p])
        sleep.assert_called_once_with(8)
        self.assertEqual((activities[0]['phase'],activities[0]['retry_round']),('retry_wait',1))
        self.assertIsNone(state['activity'])
        self.assertFalse(state['last_stop_item_id'])

    def test_five_consecutive_transient_errors_stop_the_batch(self):
        products=['99112233','99112255','99112277','99112299','99112211','99112222']
        batch=self.queue.preview({**self.config,'product_ids':products})['batch_id']
        call_count=[0]
        original_prepare=self.platform.prepare
        @contextmanager
        def always_flaky(r):
            call_count[0]+=1
            exc=SessionError('共用页面尚未加载。',code='page_loading',kind='qianchuan')
            raise exc
        self.queue.prepare=always_flaky
        with patch('qianchuan_workbench_batch.time.sleep') as sleep:
            state=self.queue.publish(batch)
        sleep.assert_not_called()
        # After 5 consecutive transient errors the batch stops; not all items processed.
        statuses=[r['status'] for r in state['rows']]
        self.assertEqual(call_count[0],5)
        self.assertEqual(statuses,['needs_draft']*5+['ready'])
        self.assertEqual(state['last_stop_item_id'],state['rows'][4]['item_id'])
        self.assertIn('连续 5 款',state['rows'][4]['message'])
        self.assertEqual(self.platform.submitted,[])

    def _transient_prepare(self,failures,code='author_picker_unverified'):
        calls=[]
        original=self.platform.prepare
        @contextmanager
        def prepare(request):
            product=request['product_id']
            calls.append((product,list(request['account_ids']),request['accept_delivery_conflicts']))
            if failures.get(product,0)>0:
                failures[product]-=1
                raise SessionError('模拟候选页尚未刷新',code=code,kind='qianchuan')
            with original(request) as result:
                yield result
        self.queue.prepare=prepare
        return calls

    def test_transient_codes_retry_only_confirmed_limited_prefix(self):
        p,q=self.config['product_ids']
        extra='99112277'
        for code in ('author_picker_unverified','product_search_unverified','page_loading','draft_read_unverified','material_read_unverified'):
            with self.subTest(code=code):
                # Each subcase needs an independent local database and platform history.
                case=BatchTests();case.setUp()
                try:
                    state=case.queue.preview({**case.config,'product_ids':[p,q,extra]})
                    original_ids=[r['item_id'] for r in state['rows']]
                    calls=case._transient_prepare({p:1},code)
                    with patch('qianchuan_workbench_batch.time.sleep') as sleep:
                        result=case.queue.publish(state['batch_id'],owner=case.platform.account,
                            expected_items=original_ids[:2],run_limit=2,scope='remaining',accept_delivery_conflicts=True)
                    self.assertEqual([c[0] for c in calls],[p,q,p])
                    self.assertTrue(all(c[2] for c in calls))
                    self.assertEqual([r['item_id'] for r in result['rows']],original_ids)
                    self.assertEqual([r['status'] for r in result['rows']],['published','published','ready'])
                    sleep.assert_called_once_with(8)
                finally:
                    case.doCleanups()

    def test_auto_retry_has_three_additional_rounds_and_retains_last_error(self):
        products=[str(99112230+i) for i in range(5)]
        batch=self.queue.preview({**self.config,'product_ids':products})['batch_id']
        calls=self._transient_prepare(dict(zip(products,[4,3,2,1,0])))
        with patch('qianchuan_workbench_batch.time.sleep') as sleep:
            state=self.queue.publish(batch)
        self.assertEqual(sleep.call_args_list,[((8,),)]*3)
        self.assertEqual([c[0] for c in calls],products+products[:4]+products[:3]+products[:2])
        self.assertEqual(self.platform.submitted,products[:0:-1])
        self.assertEqual(state['counts'],{'product_failed':1,'published':4})
        self.assertIn('自动重试已达 3 轮',state['rows'][0]['message'])
        self.assertIn('模拟候选页尚未刷新',state['rows'][0]['message'])
        self.assertFalse(state['last_stop_item_id'])

    def test_picker_retries_even_without_a_success_in_the_first_round(self):
        p,q=self.config['product_ids']
        batch=self.queue.preview(self.config)['batch_id']
        calls=self._transient_prepare({p:1,q:1})
        with patch('qianchuan_workbench_batch.time.sleep') as sleep:
            state=self.queue.publish(batch)
        sleep.assert_called_once_with(8)
        self.assertEqual(len(calls),4)
        self.assertEqual(self.platform.submitted,[p,q])
        self.assertEqual(state['counts'],{'published':2})

    def test_persistent_local_error_becomes_failure_without_halting_batch(self):
        p,q=self.config['product_ids']
        batch=self.queue.preview(self.config)['batch_id']
        calls=self._transient_prepare({p:20})
        with patch('qianchuan_workbench_batch.time.sleep') as sleep:
            state=self.queue.publish(batch)
        self.assertEqual(sleep.call_count,3)
        self.assertEqual([c[0] for c in calls],[p,q,p,p,p])
        self.assertEqual(state['counts'],{'product_failed':1,'published':1})

    def test_product_local_pagination_failures_do_not_hit_shared_page_cutoff(self):
        products=[str(99112230+i) for i in range(7)]
        batch=self.queue.preview({**self.config,'product_ids':products})['batch_id']
        calls=self._transient_prepare({p:1 for p in products[:-1]})
        with patch('qianchuan_workbench_batch.time.sleep') as sleep:
            state=self.queue.publish(batch)
        sleep.assert_called_once_with(8)
        self.assertEqual([c[0] for c in calls],products+products[:-1])
        self.assertFalse(state['last_stop_item_id'])
        self.assertEqual(state['counts'],{'published':7})

    def test_uncertain_submission_never_triggers_auto_retry(self):
        p,q=self.config['product_ids']
        batch=self.queue.preview(self.config)['batch_id']
        calls=self._transient_prepare({p:1})
        self.platform.visible=False
        with patch('qianchuan_workbench_batch.time.sleep') as sleep:
            state=self.queue.publish(batch)
        self.assertEqual([c.args[0] for c in sleep.call_args_list],[2,5,8,2,5])
        self.assertEqual([c[0] for c in calls],[p,q,p])
        self.assertEqual(self.platform.submitted,[q,p])
        self.assertEqual(state['receipt_pending_count'],2)
        self.assertFalse(state['can_resume'])

    def test_armed_transient_error_is_a_receipt_problem_and_is_not_retried(self):
        p,q=self.config['product_ids']
        batch=self.queue.preview(self.config)['batch_id']
        original=self.platform.prepare
        @contextmanager
        def prepare(request):
            with original(request) as (proof,submit):
                def send():
                    submit()
                    raise SessionError('发出后页面切换',code='page_loading',kind='qianchuan')
                yield proof,send
        self.queue.prepare=prepare
        with patch('qianchuan_workbench_batch.time.sleep') as sleep:
            state=self.queue.publish(batch)
        sleep.assert_not_called()
        self.assertEqual(self.platform.submitted,[p,q])
        self.assertEqual([r['status'] for r in state['rows']],['published','published'])

    def test_96_item_resume_handles_delayed_receipts_pagination_and_accepted_conflict(self):
        from qianchuan_web_plans import IncompleteProductResult
        products=[str(99112000+i) for i in range(121)]
        start=self.queue.preview({**self.config,'product_ids':products,'pause_when_empty':False})
        batch=start['batch_id']
        with self.db() as db:
            for i,row in enumerate(start['rows'][:25]):
                db.execute("UPDATE qc_workbench_batch_items SET stage='published',plan=? WHERE name=?",
                           (str(90000000+i),row['item_id']))
            db.execute("UPDATE qc_workbench_batches SET started=1 WHERE batch=?",(batch,))
            db.execute("UPDATE qc_workbench_batch_items SET stage='delivery_conflict' WHERE name=?",
                       (start['rows'][27]['item_id'],))
        remaining=[r['item_id'] for r in start['rows'][25:] if r['product_id']!=products[27]]
        remaining.append(start['rows'][27]['item_id'])
        calls=self._transient_prepare({p:1 for p in products[25:32]})
        scans=[]
        def final(owner,ids,handles):
            if ids==[products[36]] and ids[0] not in scans:
                scans.append(ids[0])
                raise IncompleteProductResult(owner,ids[0],'筛选表尚未读全。')
            return {p:'new' for p in ids}
        self.queue.final_plans=final
        find=self.platform.find
        observed=[]
        def receipt(ref):
            if ref['product']==products[32] and not observed:
                observed.append(ref['product'])
                return None
            return find(ref)
        with patch.object(self.platform,'find',side_effect=receipt),patch('qianchuan_workbench_batch.time.sleep'):
            state=self.queue.publish(batch,resume=True,owner=self.platform.account,expected_items=remaining,
                                     scope='remaining',accept_delivery_conflicts=True)
        self.assertEqual(state['counts'],{'published':121})
        self.assertEqual(len(self.platform.submitted),96)
        self.assertEqual(set(self.platform.submitted),set(products[25:]))
        self.assertEqual(len({r['plan_id'] for r in state['rows']}),121)
        self.assertTrue(all(c[2] for c in calls))
        self.assertFalse(state['last_stop_item_id'])

    def test_exclusion_during_retry_wait_is_saved_without_another_prepare(self):
        p,q=self.config['product_ids']
        batch=self.queue.preview(self.config)['batch_id']
        calls=self._transient_prepare({p:1})
        def wait(seconds):
            with self.db() as db:
                db.execute("INSERT INTO qc_excluded_products VALUES (?,'','')",(p,))
        with patch('qianchuan_workbench_batch.time.sleep',side_effect=wait):
            state=self.queue.publish(batch)
        self.assertEqual([c[0] for c in calls],[p,q])
        self.assertEqual([r['status'] for r in state['rows']],['skipped','published'])
        self.assertIn('排除清单',state['rows'][0]['message'])

    def test_late_submission_during_retry_wait_prevents_another_prepare(self):
        p,q=self.config['product_ids']
        initial=self.queue.preview(self.config)
        calls=self._transient_prepare({p:1})
        def wait(seconds):
            with self.db() as db:
                db.execute("UPDATE qc_workbench_batch_items SET plan='12345678' WHERE name=?",(initial['rows'][0]['item_id'],))
        with patch('qianchuan_workbench_batch.time.sleep',side_effect=wait):
            state=self.queue.publish(initial['batch_id'])
        self.assertEqual([c[0] for c in calls],[p,q])
        self.assertEqual(state['receipt_pending_count'],1)
        self.assertEqual(state['rows'][0]['status'],'unknown')

    def test_prioritize_is_local_persistent_and_only_accepts_the_last_unsubmitted_stop(self):
        state=self.queue.preview(self.config)
        batch=state['batch_id'];first,last=[r['item_id'] for r in state['rows']]
        self.queue._write(batch,last,'needs_draft','候选分页没有刷新。')
        self.queue._record_stop(batch,last)
        with self.assertRaises(ValueError):
            self.queue.prioritize(batch,self.platform.account,item_ids=[first])
        with self.assertRaises(ValueError):
            self.queue.prioritize(batch,'99999999',item_ids=[last])
        result=self.queue.prioritize(batch,self.platform.account,item_ids=[last])
        self.assertEqual([r['item_id'] for r in result['rows']],[last,first])
        self.assertFalse(result['last_stop_item_id'])
        self.assertEqual(result['rows'],WorkbenchBatch(self.db).status(batch)['rows'])
        self.assertEqual(self.platform.submitted,[])
        self.queue._record_stop(batch,last)
        with self.queue.progress.begin(batch,1):
            with self.assertRaises(ValueError):
                self.queue.prioritize(batch,self.platform.account,item_ids=[last])
        with self.db() as db:
            db.execute("UPDATE qc_workbench_batch_items SET plan='12345678' WHERE name=?",(last,))
        with self.assertRaises(ValueError):
            self.queue.prioritize(batch,self.platform.account,item_ids=[last])

    def test_prioritize_bridge_needs_no_login_and_never_opens_a_platform_window(self):
        from desktop import AppApi
        with tempfile.TemporaryDirectory() as folder:
            api=AppApi(data_root=Path(folder))
            state=api.qianchuan_workbench_batch('preview',self.config)['data']
            row=state['rows'][-1]
            queue=WorkbenchBatch(api._qianchuan.database)
            queue._write(state['batch_id'],row['item_id'],'needs_draft','分页未刷新')
            queue._record_stop(state['batch_id'],row['item_id'])
            with patch.object(api,'_owned_window') as window, patch.object(api,'_batch_prepare') as prepare:
                result=api.qianchuan_workbench_batch('prioritize',dict(batch_id=state['batch_id'],
                    advertiser_id=self.platform.account,item_ids=[row['item_id']]))
            self.assertTrue(result['ok'],result)
            self.assertEqual(result['data']['rows'][0]['item_id'],row['item_id'])
            window.assert_not_called()
            prepare.assert_not_called()

    def test_106_item_batch_retries_independent_products_while_preserving_old_unknown_receipt(self):
        from qianchuan_errors import ProductDraftIssue
        products=[str(99200000+i) for i in range(106)]
        start=self.queue.preview({**self.config,'product_ids':products,'pause_when_empty':False})
        batch=start['batch_id']
        with self.db() as db:
            for i,row in enumerate(start['rows'][:48]):
                db.execute("UPDATE qc_workbench_batch_items SET stage='published',plan=? WHERE name=?",
                           (str(90000000+i),row['item_id']))
            for row in start['rows'][48:60]:
                db.execute("UPDATE qc_workbench_batch_items SET stage='product_failed' WHERE name=?",(row['item_id'],))
            db.execute("UPDATE qc_workbench_batch_items SET stage='delivery_conflict' WHERE name=?",(start['rows'][60]['item_id'],))
            for row in start['rows'][61:67]:
                db.execute("UPDATE qc_workbench_batch_items SET stage='needs_draft' WHERE name=?",(row['item_id'],))
            db.execute("UPDATE qc_workbench_batch_items SET stage='submitted' WHERE name=?",(start['rows'][67]['item_id'],))
            db.execute('UPDATE qc_workbench_batches SET started=1 WHERE batch=?',(batch,))
        before=self.queue.status(batch)
        self.assertEqual(before['receipt_pending_count'],1)
        self.assertEqual(before['remaining_with_conflicts_count'],57)
        self.assertTrue(before['can_publish_remaining'])
        self.assertTrue(before['can_reconcile'])
        expected=[r['item_id'] for stage in (('ready','needs_draft'),('product_failed',),('delivery_conflict',))
                  for r in before['rows'] if r['status'] in stage]
        attempts={}
        original=self.platform.prepare
        @contextmanager
        def prepare(request):
            p=request['product_id']
            attempts[p]=attempts.get(p,0)+1
            self.assertTrue(request['accept_delivery_conflicts'])
            if p in products[61:67] and attempts[p]==1:
                raise SessionError('候选分页尚未刷新',code='author_picker_unverified',kind='qianchuan')
            if p in products[48:50]:
                raise ProductDraftIssue('本商品的官方固定设置与本次设置不一致。')
            with original(request) as ready:
                yield ready
        self.queue.prepare=prepare
        with patch('qianchuan_workbench_batch.time.sleep') as sleep:
            result=self.queue.publish(batch,resume=True,owner=self.platform.account,expected_items=expected,
                                      scope='remaining',accept_delivery_conflicts=True)
        self.assertEqual(result['counts'],{'published':103,'product_failed':2,'submitted':1})
        self.assertEqual(len(self.platform.submitted),55)
        self.assertEqual(len(set(self.platform.submitted)),55)
        self.assertNotIn(products[67],attempts)
        self.assertFalse(set(products[:48]).intersection(attempts))
        self.assertTrue(all(attempts[p]==2 for p in products[61:67]))
        self.assertEqual(result['rows'][67]['item_id'],before['rows'][67]['item_id'])
        self.assertEqual(result['rows'][67]['status'],'submitted')
        sleep.assert_called_once_with(8)

    def test_cross_batch_unknown_blocks_the_same_product_even_for_different_authors(self):
        p,q=self.config['product_ids']
        original=self.queue.preview({**self.config,'product_ids':[p],'account_ids':['first'],'pause_when_empty':False})
        with self.db() as db:
            db.execute("UPDATE qc_workbench_batch_items SET stage='submitted' WHERE name=?",(original['rows'][0]['item_id'],))
        state=self.queue.preview({**self.config,'account_ids':['second'],'pause_when_empty':False})
        self.assertEqual(state['held_count'],1)
        self.assertTrue(state['rows'][0]['blocked_by_receipt'])
        self.assertFalse(state['rows'][1]['blocked_by_receipt'])
        self.assertEqual(state['remaining_count'],1)
        with self.assertRaises(ValueError):
            self.queue.publish(state['batch_id'],owner=self.platform.account,expected_items=[r['item_id'] for r in state['rows']],scope='remaining')
        result=self.queue.publish(state['batch_id'],owner=self.platform.account,expected_items=[state['rows'][1]['item_id']],scope='remaining')
        self.assertEqual(self.platform.submitted,[q])
        self.assertEqual(result['held_count'],1)
        self.assertEqual(result['rows'][0]['status'],'ready')

    def test_pending_api_claim_holds_same_product_without_suppressing_unrelated_products(self):
        p,q=self.config['product_ids']
        state=self.queue.preview(self.config)
        with self.db() as db:
            db.execute("INSERT INTO qc_api_plan_groups VALUES(?,?,?, ?,NULL,'pending_named',0)",
                       (self.platform.account,p,'other-author','prior-unknown'))
        state=self.queue.status(state['batch_id'])
        self.assertEqual((state['held_count'],state['publishable_count']),(1,1))
        with patch.object(self.queue,'prepare',wraps=self.queue.prepare) as prepare:
            result=self.queue.publish(state['batch_id'],owner=self.platform.account,
                                      expected_items=[state['rows'][1]['item_id']],scope='remaining')
        self.assertEqual(prepare.call_count,1)
        self.assertEqual(self.platform.submitted,[q])
        self.assertEqual(result['rows'][0]['status'],'ready')

    def test_a_claim_arriving_during_draft_blocks_only_that_product_before_submission(self):
        p,q=self.config['product_ids']
        state=self.queue.preview({**self.config,'pause_when_empty':False})
        original=self.platform.prepare
        @contextmanager
        def prepare(request):
            if request['product_id']==p:
                with self.db() as db:
                    db.execute("INSERT INTO qc_creations VALUES(?,?,?,NULL,'pending',0)",
                               (self.platform.account,p,'another-process'))
            with original(request) as result:
                yield result
        self.queue.prepare=prepare
        result=self.queue.publish(state['batch_id'])
        self.assertEqual(self.platform.submitted,[q])
        self.assertEqual(result['held_count'],1)
        self.assertTrue(result['rows'][0]['blocked_by_receipt'])
        self.assertIn('同商品',result['rows'][0]['message'])

    def test_receipt_account_mismatch_and_login_failure_stop_before_the_next_product(self):
        for code in ('account_mismatch','login_required'):
            with self.subTest(code=code):
                case=BatchTests();case.setUp()
                try:
                    state=case.queue.preview({**case.config,'pause_when_empty':False})
                    @contextmanager
                    def bad_view():
                        raise SessionError('回执页登录失效或账户不匹配',code=code,kind='qianchuan')
                        yield
                    case.queue.plans=bad_view
                    with patch('qianchuan_workbench_batch.time.sleep') as sleep:
                        result=case.queue.publish(state['batch_id'])
                    self.assertEqual(case.platform.submitted,[case.config['product_ids'][0]])
                    self.assertEqual([r['status'] for r in result['rows']],['submitted','ready'])
                    self.assertEqual(result['last_stop_item_id'],result['rows'][0]['item_id'])
                    sleep.assert_not_called()
                finally:
                    case.doCleanups()

    def test_late_plan_evidence_is_never_erased_when_a_product_is_held(self):
        state=self.queue.preview(self.config)
        item=state['rows'][0]['item_id']
        with self.db() as db:
            db.execute("UPDATE qc_workbench_batch_items SET plan='12345678' WHERE name=?",(item,))
        self.queue._write(state['batch_id'],item,'needs_draft','同商品待核对')
        self.queue._write(state['batch_id'],item,'skipped','同商品待核对')
        row=self.queue.status(state['batch_id'])['rows'][0]
        self.assertEqual((row['status'],row['plan_id']),('unknown','12345678'))

    def test_api_cannot_bypass_an_unresolved_web_submission_using_different_authors(self):
        p,q=self.config['product_ids']
        state=self.queue.preview({**self.config,'product_ids':[p],'account_ids':['first']})
        api=self.db.__self__
        api.primary=self.platform.account
        with self.db() as db:
            db.execute("UPDATE qc_workbench_batch_items SET stage='submitted' WHERE name=?",(state['rows'][0]['item_id'],))
            reason=api._claim_api_row(db,{'id':p,'accounts':['77777777'],'action':'create'},'next-plan',{},True,['second'])
            self.assertIn('同商品',reason)
            self.assertFalse(db.execute('SELECT 1 FROM qc_api_plan_groups').fetchone())

    def test_end_of_round_can_settle_late_plan_evidence_without_another_submit(self):
        state=self.queue.preview({**self.config,'product_ids':[self.config['product_ids'][0]],'pause_when_empty':False})
        row=state['rows'][0];batch=state['batch_id']
        self.queue._write(batch,row['item_id'],'needs_draft','早前页面未返回')
        with self.db() as db:
            db.execute("UPDATE qc_workbench_batch_items SET plan='10000009' WHERE name=?",(row['item_id'],))
        self.platform.lookup[row['plan_name']]='10000009'
        self.assertTrue(self.queue._recheck_run_receipts(batch,{row['item_id']},lambda *a,**k:None))
        result=self.queue.status(batch)
        self.assertEqual((result['rows'][0]['status'],result['rows'][0]['plan_id']),('published','10000009'))
        self.assertEqual(result['receipt_pending_count'],0)
        self.assertEqual(self.platform.submitted,[])

    def test_receipt_match_cannot_report_success_without_a_persisted_claim(self):
        state=self.queue.preview({**self.config,'pause_when_empty':False})
        row=state['rows'][0]
        self.platform.lookup[row['plan_name']]='10000009'
        self.assertFalse(self.queue._match(state['batch_id'],self.platform.account,row))
        self.assertEqual(self.queue.status(state['batch_id'])['rows'][0]['status'],'ready')

    def test_session_failure_inside_empty_video_pause_stops_other_products(self):
        state=self.queue.preview(self.config)
        find=self.platform.find
        calls=[]
        def observed(ref):
            calls.append(ref['product'])
            if len(calls)==2:
                raise SessionError('暂停核对时广告账户已改变',code='account_mismatch',kind='qianchuan')
            return find(ref)
        with patch.object(self.platform,'find',side_effect=observed),patch('qianchuan_workbench_batch.time.sleep') as sleep:
            result=self.queue.publish(state['batch_id'])
        self.assertEqual(calls,[self.config['product_ids'][0]]*2)
        self.assertEqual(self.platform.submitted,[self.config['product_ids'][0]])
        self.assertEqual(self.platform.paused,[])
        self.assertEqual([r['status'] for r in result['rows']],['published_pause_pending','ready'])
        self.assertEqual(result['last_stop_item_id'],result['rows'][0]['item_id'])
        sleep.assert_not_called()
