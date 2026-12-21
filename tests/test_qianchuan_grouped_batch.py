"""Same-product plan groups keep separate approvals, budgets, and official receipts."""
import json
import sqlite3
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing,contextmanager
from pathlib import Path
from threading import Barrier

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from qianchuan_roster_legacy import READY_MESSAGE,legacy_roster
from qianchuan_service import QianchuanService
from qianchuan_workbench_batch import WorkbenchBatch
from test_qianchuan_named_batch import DAY,NOW,OWNER,P,Q,X,Y,NEW_ID,Platform


Z='test_third'


def ids(state):
    return [row['item_id'] for row in state['rows']]


class GroupedBatchTests(unittest.TestCase):
    def setUp(self):
        folder=tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root=Path(folder.name)
        self.db=QianchuanService(self.root).database
        self.platform=Platform()
        self.checks=[]
        self.queue=WorkbenchBatch(self.db,self.platform.prepare,self.platform.view,clock=lambda:NOW,
                                  final_plans=self.checked)

    def checked(self,owner,products,handles,*,separate_group=False):
        self.assertEqual(owner,OWNER)
        self.checks.append((products.copy(),handles.copy(),separate_group))
        result={}
        for product in products:
            prior=[r['id'] for r in self.platform.rows if r['product']==product]
            proof=dict(account_id=owner,product_id=product,account_ids=sorted(handles),source='web_product_filter',
                       complete=True,total=len(prior),prior_plan_ids=prior,checked_at=NOW-1)
            result[product]=dict(action='new',preflight=proof)
        return result

    def preview(self,products=(P,),handles=(X,Y),independent=(X,),**options):
        data=dict(advertiser_id=OWNER,product_ids=list(products),account_ids=list(handles),
                  independent_account_ids=list(independent),product_accounts={p:list(handles) for p in products},
                  budget='125.50',roi='3.25',pause_when_empty=True,include_videos=True,
                  naming=dict(naming_date=DAY,products=[dict(id=p,product_code='08601') for p in products]))
        return self.queue.preview(dict(data,**options))

    def test_order_names_per_link_budget_and_three_accounts_survive_reopening(self):
        state=self.preview((P,Q),(X,Y,Z))
        rows=state['rows']
        self.assertEqual([(r['product_id'],r['group_kind'],r['target_account_ids']) for r in rows],[
            (P,'shared',[Y,Z]),(P,'independent',[X]),(Q,'shared',[Y,Z]),(Q,'independent',[X])])
        self.assertEqual([r['plan_name'] for r in rows],[
            '08601 26.11.30 1号','08601 26.11.30 1号 @'+X,'08601 26.11.30 2号','08601 26.11.30 2号 @'+X])
        self.assertEqual((state['publishable_count'],state['daily_budget_total'],state['regroupable_count']),(4,'502.00',4))
        self.assertEqual(len(set(ids(state))),4)
        self.assertEqual(WorkbenchBatch(QianchuanService(self.root).database).status(state['batch_id'])['rows'],rows)
        self.assertEqual((self.checks,self.platform.applied,self.platform.submits),([],[],[]))
        for bad in ([X,X],['not_selected']):
            with self.assertRaises(ValueError):
                self.preview(independent=bad)

    def test_per_row_approval_limit_current_product_baseline_videos_and_receipts(self):
        state=self.preview()
        batch=state['batch_id']
        first,second=ids(state)
        with self.assertRaises(ValueError):
            self.queue.publish(batch,expected_products=[P],run_limit=1)
        with self.assertRaises(ValueError):
            self.queue.publish(batch,expected_items=[second],run_limit=1)
        activity=[]
        @contextmanager
        def prepare(request):
            with self.platform.prepare(request) as (proof,submit):
                activity.append(self.queue.status(batch)['activity']['item_id'])
                if request['account_ids']==[X]:
                    proof['video_results'][0].update(count=1,added=1)
                yield proof,submit
        self.queue.prepare=prepare
        one=self.queue.publish(batch,owner=OWNER,expected_items=[first],run_limit=1)
        self.assertEqual(one['counts'],{'published':1,'ready':1})
        self.assertEqual(one['regroupable_count'],1)
        self.assertEqual(one['daily_budget_total'],'125.50')
        with self.assertRaises(ValueError):
            self.queue.publish(batch,resume=True,expected_items=[first],run_limit=1)
        both=self.queue.publish(batch,owner=OWNER,resume=True,expected_items=[second])
        self.assertEqual(activity,[first,second])
        self.assertEqual([r['account_ids'] for r in self.platform.applied],[[Y],[X]])
        self.assertEqual([r['receipt_key'] for r in self.platform.applied],[first,second])
        self.assertEqual(self.checks,[([P],[Y],True),([P],[X],True)])
        self.assertEqual([r['plan_id'] for r in both['rows']],[NEW_ID,str(int(NEW_ID)+1)])
        self.assertEqual(both['regroupable_count'],0)
        self.assertEqual(self.platform.pauses,[NEW_ID])
        with self.db() as db:
            refs=[self.queue._receipt_ref(db,batch,OWNER,r) for r in both['rows']]
        self.assertEqual([ref['preflight_zero']['prior_plan_ids'] for ref in refs],[[],[NEW_ID]])
        self.assertEqual([ref['authors'] for ref in refs],[[Y],[X]])
        self.assertFalse(self.queue.publish(batch,resume=True,expected_items=[second])['can_resume'])
        self.assertEqual(self.platform.submits,[P,P])

    def test_proposal_is_local_repeatable_and_external_covered_group_untouched(self):
        state=self.preview(handles=(X,Y,Z),independent=(X,Y,Z))
        batch=state['batch_id']
        original=ids(state)
        original_check=self.checked
        def checked(owner,products,handles,**kwargs):
            if handles==[X]:
                return {P:{'action':'skip'}}
            return original_check(owner,products,handles,**kwargs)
        self.queue.final_plans=checked
        some=self.queue.publish(batch,owner=OWNER,expected_items=original[:2],run_limit=2)
        self.assertEqual([r['status'] for r in some['rows']],['skipped','published','ready'])
        def stored():
            with self.db() as db:
                return {t:[tuple(r) for r in db.execute('SELECT * FROM '+t+' ORDER BY rowid')] for t in (
                    'qc_workbench_batches','qc_workbench_batch_items','qc_workbench_plan_names',
                    'qc_workbench_item_groups','qc_workbench_receipts','qc_workbench_preflight')}
        before=stored()
        proposal=self.queue.regroup(batch,OWNER,[],expected_item_ids=original,preview_only=True)
        self.assertEqual(stored(),before)
        self.assertEqual(self.platform.submits,[P])
        self.assertEqual(proposal['regroupable_count'],1)
        saved=self.queue.regroup(batch,OWNER,[],expected_item_ids=original)
        self.assertEqual(ids(proposal),ids(saved))
        kept={r['item_id']:r for r in saved['rows']}
        self.assertEqual(kept[original[0]],some['rows'][0])
        self.assertEqual(kept[original[1]],some['rows'][1])
        changed=[r for r in saved['rows'] if r['regroupable']]
        self.assertEqual([(r['target_account_ids'],r['group_kind']) for r in changed],[([Z],'shared')])
        with self.assertRaises(ValueError):
            self.queue.regroup(batch,OWNER,[Z],expected_item_ids=original)

    def test_partial_business_targets_remain_partial_and_mall_is_verified_for_each_group(self):
        state=self.preview(handles=(X,Y,Z),independent=(X,Y),product_accounts={P:[]},product_target_accounts={P:[Y,Z]})
        shared,independent=state['rows']
        self.assertEqual((shared['target_account_ids'],independent['target_account_ids']),([Z],[Y]))
        calls=[]
        def accounts(owner,products,handles,**unused):
            calls.append((products.copy(),handles.copy()))
            return {P:dict(product_id=P,account_id=owner,roster_complete=True,requires_mall=True,accounts=[
                dict(id=X,eligible=True,mall=True),dict(id=Y,eligible=True,mall=True),dict(id=Z,eligible=True,mall=False)])}
        self.queue.eligible_accounts=accounts
        batch=state['batch_id']
        with self.assertRaises(ValueError):
            self.queue.recheck(batch,OWNER,[P])
        state=self.queue.recheck(batch,OWNER,item_ids=[independent['item_id']])
        self.assertEqual([r['account_ids'] for r in state['rows']],[[],[Y]])
        state=self.queue.recheck(batch,OWNER,item_ids=[shared['item_id']])
        self.assertEqual([(r['status'],r['account_ids']) for r in state['rows']],[('skipped',[]),('ready',[Y])])
        self.assertEqual(calls,[([P],[Y]),([P],[Z])])
        self.assertEqual(self.checks,[([P],[Y],True)])
        proposal=self.queue.regroup(batch,OWNER,[Z],expected_item_ids=ids(state),preview_only=True)
        self.assertNotIn(X,[h for r in proposal['rows'] for h in r['target_account_ids']])

    def test_uncertain_sibling_prevents_reissue_and_conflict_skip_never_changes_another_row(self):
        state=self.preview()
        batch=state['batch_id']
        first,second=ids(state)
        self.platform.hide_new=True
        waiting=self.queue.publish(batch,expected_items=[first],run_limit=1)
        self.assertEqual([r['status'] for r in waiting['rows']],['submitted','ready'])
        self.assertFalse(waiting['can_resume'])
        self.assertEqual(self.queue.reconcile(batch)['receipt_pending_count'],1)
        self.assertFalse(self.queue.publish(batch,resume=True,expected_items=[second])['can_resume'])
        self.assertEqual(self.platform.submits,[P])
        self.platform.rows.append(dict(id=NEW_ID,name=waiting['rows'][0]['plan_name'],product=P,created=NOW+2,authors=[Y]))
        with self.db() as db:
            db.execute("UPDATE qc_workbench_batch_items SET stage='needs_draft',message=? WHERE name=?",
                       ('千川要求确认投放互斥。本款已退出官方确认窗口，尚未发布。',second))
        with self.assertRaises(ValueError):
            self.queue.skip_conflict(batch,OWNER,[P])
        skipped=self.queue.skip_conflict(batch,OWNER,item_ids=[second])
        self.assertEqual([(r['item_id'],r['status']) for r in skipped['rows']],[(first,'submitted'),(second,'skipped')])
        self.assertEqual(skipped['regroupable_count'],0)
        with self.assertRaises(ValueError):
            self.queue.regroup(batch,OWNER,[],expected_item_ids=ids(skipped))
        self.assertEqual(self.platform.submits,[P])

    def test_grouped_plan_rows_can_never_supply_legacy_whole_product_eligibility(self):
        state=self.preview(independent=(X,Y))
        with self.db() as db:
            config=json.loads(db.execute('SELECT config FROM qc_workbench_batches').fetchone()[0])
            config.pop('roster_storage')
            config.pop('independent_account_ids')
            db.execute('UPDATE qc_workbench_batches SET started=1,config=?',(json.dumps(config),))
            db.execute('UPDATE qc_workbench_batch_items SET message=?',(READY_MESSAGE,))
        self.assertFalse(legacy_roster(self.db,OWNER,[P],[X,Y],now=NOW+1))
        with self.db() as db:
            db.execute('DELETE FROM qc_workbench_item_groups')
        self.assertFalse(legacy_roster(self.db,OWNER,[P],[X,Y],now=NOW+1))
        self.assertEqual(len(state['rows']),2)

    def test_previous_ungrouped_batch_keeps_a_recorded_row_exactly_when_another_product_is_split(self):
        state=self.preview((P,Q),independent=())
        batch=state['batch_id']
        sent,unsent=ids(state)
        # A crashed older process can leave "ready" on a row whose write was already reserved.
        with self.db() as db:
            db.execute('UPDATE qc_workbench_plan_names SET submitted=? WHERE tracking=?',(NOW,sent))
            db.execute('INSERT INTO qc_workbench_receipts VALUES(?,?,?,?,?,?,?,?)',
                       (OWNER,P,sent,json.dumps([X,Y]),NOW,None,'waiting','等待回执'))
        before=self.queue.status(batch)
        self.assertEqual(before['rows'][0]['status'],'unknown')
        after=self.queue.regroup(batch,OWNER,[X,Y],expected_item_ids=[sent,unsent])
        self.assertEqual(after['rows'][0],before['rows'][0])
        self.assertEqual([(r['product_id'],r['target_account_ids']) for r in after['rows'][1:]],[(Q,[X]),(Q,[Y])])
        self.assertTrue(after['can_publish'])
        self.assertEqual(after['publishable_count'],2)
        self.assertTrue(all(not row['blocked_by_receipt'] for row in after['rows'][1:]))
        with self.db() as db:
            self.assertEqual(db.execute('SELECT submitted FROM qc_workbench_plan_names WHERE tracking=?',(sent,)).fetchone()[0],NOW)
            self.assertEqual(tuple(db.execute('SELECT name,stage,plan FROM qc_workbench_receipts').fetchone()),(sent,'waiting',None))
            self.assertIsNone(db.execute('SELECT * FROM qc_workbench_plan_names WHERE tracking=?',(unsent,)).fetchone())
        self.assertEqual((self.checks,self.platform.submits),([],[]))

    def test_another_worker_cannot_regroup_an_active_draft_or_send_the_old_confirmation(self):
        state=self.preview()
        batch=state['batch_id']
        previous=ids(state)
        worker=WorkbenchBatch(QianchuanService(self.root).database)
        @contextmanager
        def prepare(request):
            with self.platform.prepare(request) as (proof,submit):
                worker.regroup(batch,OWNER,[Y],expected_item_ids=previous)
                yield proof,submit
        self.queue.prepare=prepare
        result=self.queue.publish(batch,expected_items=previous)
        # A persisted run marker now blocks another instance before it can replace
        # the confirmed plan rows; the original rows and their scope stay intact.
        self.assertEqual(previous,ids(result))
        self.assertIn('批次正在处理',result['rows'][0]['message'])
        self.assertEqual(result['submission_evidence_count'],0)
        self.assertEqual(self.platform.submits,[])

    def test_concurrent_migration_of_old_schema_preserves_reserved_row_and_unique_tracking(self):
        path=self.root/'qianchuan.sqlite3'
        original=('old-batch',0,OWNER,P,'old-tracking','submitted','','等待官方回执。')
        with closing(sqlite3.connect(path)) as db, db:
            db.execute("""CREATE TABLE qc_workbench_batch_items(batch TEXT NOT NULL,position INTEGER NOT NULL,
                account TEXT NOT NULL,product TEXT NOT NULL,name TEXT NOT NULL UNIQUE,stage TEXT NOT NULL,
                plan TEXT NOT NULL,message TEXT NOT NULL,PRIMARY KEY(batch,product))""")
            db.execute('INSERT INTO qc_workbench_batch_items VALUES (?,?,?,?,?,?,?,?)',original)
            db.execute('CREATE TABLE qc_workbench_plan_names(tracking TEXT PRIMARY KEY,display TEXT NOT NULL,submitted REAL,official_id TEXT)')
            db.execute('INSERT INTO qc_workbench_plan_names VALUES (?,?,?,?)',(original[4],'历史计划',NOW,NEW_ID))
        barrier=Barrier(4)
        def reopen(_):
            api=QianchuanService(self.root)
            barrier.wait(timeout=5)
            with api.database() as db:
                return tuple(db.execute('SELECT * FROM qc_workbench_batch_items').fetchone())
        with ThreadPoolExecutor(4) as pool:
            self.assertEqual(list(pool.map(reopen,range(4))),[original]*4)
        with self.db() as db:
            self.assertEqual(tuple(db.execute('SELECT * FROM qc_workbench_plan_names').fetchone()),(original[4],'历史计划',NOW,NEW_ID))
            db.execute('INSERT INTO qc_workbench_batch_items VALUES(?,?,?,?,?,?,?,?)',(*original[:4],'another',*original[5:]))
            with self.assertRaises(sqlite3.IntegrityError):
                db.execute('INSERT INTO qc_workbench_batch_items VALUES(?,?,?,?,?,?,?,?)',original)


if __name__=='__main__':
    unittest.main()
