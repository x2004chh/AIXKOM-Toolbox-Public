"""Offline creation, receipt isolation and eligibility checks for calendar-based plan names."""
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from qianchuan_service import QianchuanService
from qianchuan_workbench_batch import WorkbenchBatch, preview_names
from qianchuan_workbench_receipt import _new_named_row, _success_id, published_id


P,Q,R,S=[str(3700000000000000000+i) for i in range(1,5)]
OWNER='1860000000000001'
OLD_ID='1700000000000001'
NEW_ID='1800000000000001'
X,Y='test_first','test_second'
DAY='2026-11-30'
SH=timezone(timedelta(hours=8))
NOW=datetime(2026,11,30,9,30,0,tzinfo=SH).timestamp()+.75


def displayed_time(seconds):
    return datetime.fromtimestamp(seconds,SH).strftime('%Y-%m-%d %H:%M:%S')


class Platform:
    account=OWNER

    def __init__(self):
        self.submits=[]
        self.pauses=[]
        self.applied=[]
        self.rows=[]
        self.stale_receipt=False
        self.hide_new=False
        self.display_wrong_id=False
        self.settings_override={}
        self.omit=set()

    @contextmanager
    def prepare(self,request):
        self.applied.append(request.copy())
        settings={'auto_accounts':False,'auto_budget':False}
        settings.update({k:request[k] for k in ('smart_coupon','aigc_creative','commission') if k in request})
        settings.update(self.settings_override)
        for k in self.omit:settings.pop(k,None)
        proof=dict(stage='filled',staged=True,product_id=request['product_id'],plan_name=request['plan_name'],
                   account_id=OWNER,author_ids=request['account_ids'],budget_verified=True,roi_verified=True,
                   budget=request['budget'],roi=request['roi'],all_videos_verified=True,settings=settings,
                   video_results=[{'account_id':a,'count':0,'added':0} for a in request['account_ids']])
        def publish():
            self.submits.append(request['product_id'])
            pid=str(int(NEW_ID)+len(self.submits)-1)
            if not self.hide_new:
                self.rows.append(dict(name=request['plan_name'],id=pid,product=request['product_id'],created=NOW+2,
                                      authors=list(request['account_ids'])))
            return None if self.stale_receipt else pid
        yield proof,publish

    @contextmanager
    def view(self):
        yield self

    def find(self,ref):
        if self.display_wrong_id:
            return {'id':OLD_ID,'state':'active'}
        hits=[]
        for row in self.rows:
            if row['name']!=ref['name']:continue
            words={'商品ID：'+row['product'],'创建时间：'+displayed_time(row['created'])}
            if row.get('authors'):
                words.add('所选抖音号 ID：'+'、'.join(row['authors']))
            if _new_named_row(ref,row['id'],words):
                hits.append({'id':row['id'],'state':'paused' if row['id'] in self.pauses else 'active'})
        if len(hits)>1:
            raise ValueError('当前有多个可疑同名计划。')
        return hits[0] if hits else None

    def unchanged_empty(self,*unused):
        return True

    def can_pause(self,*unused):
        return True

    def pause(self,rec,plan,confirmed):
        self.pauses.append(plan)


class NamedBatchTests(unittest.TestCase):
    def setUp(self):
        folder=tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.db=QianchuanService(Path(folder.name)).database
        self.platform=Platform()
        self.queue=WorkbenchBatch(self.db,self.platform.prepare,self.platform.view,clock=lambda:NOW)

    def config(self,products=None,**changes):
        products=products if products is not None else [{'id':P,'product_code':'001'}]
        return dict({'advertiser_id':OWNER,'product_ids':[p['id'] for p in products],'account_ids':[X,Y],
                     'budget':'125.50','roi':'3.25','pause_when_empty':True,'include_videos':True,
                     'naming':{'naming_date':DAY,'products':products}},**changes)

    def conflict_platform(self,conflicts,draft_errors=None):
        from qianchuan_errors import ProductDraftIssue
        from qianchuan_web_draft import DeliveryConflictConfirmationRequired
        attempts=[]
        @contextmanager
        def prepare(request):
            product=request['product_id']
            if draft_errors and product in draft_errors:
                raise ProductDraftIssue(draft_errors[product])
            with self.platform.prepare(request) as (proof,submit):
                def click():
                    allowed=request['accept_delivery_conflicts']
                    attempts.append((product,allowed))
                    if product in conflicts and not allowed:
                        raise DeliveryConflictConfirmationRequired('已取消本款官方互斥确认。')
                    return submit()
                yield proof,click
        self.queue.prepare=prepare
        return attempts

    def test_normal_run_accepts_conflicts_on_each_confirmed_row_and_a_restart_resets_consent(self):
        products=[{'id':p,'product_code':str(i)} for i,p in enumerate([P,Q,R,S],1)]
        state=self.queue.preview(self.config(products,accept_delivery_conflicts=True))
        batch=state['batch_id']
        ids=[r['item_id'] for r in state['rows']]
        attempts=self.conflict_platform({P,Q,R,S})
        for extra in ({'accept_delivery_conflicts':1},{'expected_items':ids[1:],'run_limit':3},
                      {'expected_items':ids[:3]},{'owner':None},{'expected_items':None}):
            args={'owner':OWNER,'expected_items':ids,'accept_delivery_conflicts':True,**extra}
            with self.subTest(extra=extra),self.assertRaises(ValueError):
                self.queue.publish(batch,**args)
        self.assertEqual(attempts,[])
        state=self.queue.publish(batch,owner=OWNER,expected_items=ids[:3],run_limit=3,accept_delivery_conflicts=True)
        self.assertEqual((state['counts'],attempts),({'published':3,'ready':1},[(P,True),(Q,True),(R,True)]))
        self.assertEqual(state['daily_budget_total'],'125.50')
        with self.db() as db:
            config=json.loads(db.execute('SELECT config FROM qc_workbench_batches WHERE batch=?',(batch,)).fetchone()[0])
            self.assertNotIn('accept_delivery_conflicts',config)
            # Even a stale field in a restored config cannot authorize a later run.
            config['accept_delivery_conflicts']=True
            db.execute('UPDATE qc_workbench_batches SET config=? WHERE batch=?',(json.dumps(config),batch))
        queue=WorkbenchBatch(self.db,self.queue.prepare,self.platform.view,clock=lambda:NOW)
        after=queue.publish(batch,resume=True,owner=OWNER,expected_items=ids[3:])
        self.assertEqual(after['counts'],{'published':3,'delivery_conflict':1})
        self.assertEqual(attempts[-1],(S,False))
        self.assertEqual(self.platform.submits,[P,Q,R])

    def test_cancelled_conflict_and_product_material_failure_continue_and_retry_covers_only_failed_items(self):
        products=[{'id':p,'product_code':str(i)} for i,p in enumerate([P,Q,R,S],1)]
        state=self.queue.preview(self.config(products))
        batch=state['batch_id']
        ids=[r['item_id'] for r in state['rows']]
        errors={Q:'本商品主页视频的筛选或空态尚未核实。',S:'本款素材不可用。'}
        attempts=self.conflict_platform({P,Q,S},errors)
        first=self.queue.publish(batch,owner=OWNER,expected_items=ids)
        self.assertEqual([r['status'] for r in first['rows']],['delivery_conflict','product_failed','published','product_failed'])
        self.assertEqual((first['receipt_pending_count'],first['last_stop_item_id']),(0,''))
        self.assertEqual(attempts,[(P,False),(R,False)])
        errors.clear()
        retried=self.queue.publish(batch,resume=True,owner=OWNER,expected_items=[ids[1],ids[3]],
                                  retry_failed=True,accept_delivery_conflicts=True)
        self.assertEqual(retried['counts'],{'delivery_conflict':1,'published':3})
        self.assertEqual(attempts,[(P,False),(R,False),(Q,True),(S,True)])
        self.assertEqual(self.platform.submits,[R,Q,S])

    def test_conflict_queue_accepts_an_exact_ordered_subset_and_stops_on_an_unknown_receipt(self):
        products=[{'id':p,'product_code':str(i)} for i,p in enumerate([P,Q,R,S],1)]
        batch=self.queue.preview(self.config(products))['batch_id']
        attempts=self.conflict_platform({P,Q,R})
        state=self.queue.publish(batch,owner=OWNER,expected_products=[P,Q,R,S])
        ids=[r['item_id'] for r in state['rows']]
        def resolve(selected,**overrides):
            args=dict(owner=OWNER,expected_items=selected,scope='conflicts',accept_delivery_conflicts=True)
            return self.queue.publish(batch,**{**args,**overrides})
        for selected,options in (([ids[0],ids[3]],{}),([ids[1],ids[1]],{}),(ids[:2],{'run_limit':1}),
                                 (ids[:2],{'accept_delivery_conflicts':False}),(ids[:2],{'retry_failed':True})):
            with self.subTest(selected=selected,options=options),self.assertRaises(ValueError):
                resolve(selected,**options)
        self.assertEqual(len(attempts),4)
        chosen=[ids[2],ids[0]]
        state=resolve(chosen,run_limit=2)
        self.assertEqual(self.platform.submits,[S,R,P])
        self.assertEqual((state['counts'],attempts[-2:]),({'published':3,'delivery_conflict':1},[(R,True),(P,True)]))
        self.platform.hide_new=True
        self.platform.stale_receipt=True
        state=resolve([ids[1]])
        self.assertEqual((state['rows'][1]['status'],state['receipt_pending_count']),('submitted',1))
        self.assertFalse(state['can_resolve_conflicts'])
        with self.assertRaises(ValueError):
            resolve([ids[1]])
        self.assertEqual(self.queue.status(batch)['receipt_pending_count'],1)
        with self.assertRaises(ValueError):
            self.queue.publish(batch,resume=True,owner=OWNER,expected_items=[ids[1]],accept_delivery_conflicts=True,scope='queue')
        self.assertEqual(self.platform.submits,[S,R,P,Q])

    def test_all_remaining_freezes_the_ordinary_failed_and_opted_in_conflict_scope_and_budget(self):
        extra=[str(int(S)+n) for n in range(1,5)]
        products=[{'id':p,'product_code':str(i)} for i,p in enumerate([P,Q,R,S,*extra],1)]
        state=self.queue.preview(self.config(products))
        batch=state['batch_id']
        with self.db() as db:
            db.execute('UPDATE qc_workbench_batches SET started=1 WHERE batch=?',(batch,))
            for p,stage in ((P,'delivery_conflict'),(Q,'product_failed'),(S,'product_failed'),
                            (extra[1],'product_unavailable'),(extra[2],'published'),(extra[3],'skipped')):
                db.execute('UPDATE qc_workbench_batch_items SET stage=? WHERE batch=? AND product=?',(stage,batch,p))
            # It was a ready row until the merchant later excluded this product.
            db.execute('INSERT INTO qc_excluded_products VALUES(?,?,?)',(extra[0],'',''))
        state=self.queue.status(batch,owner=OWNER)
        by_product={r['product_id']:r['item_id'] for r in state['rows']}
        errors={Q:'本款素材归属尚未核实。'}
        attempts=self.conflict_platform({P,R,S},errors)
        def remaining(products,**options):
            return self.queue.publish(batch,owner=OWNER,scope='remaining',expected_items=[by_product[p] for p in products],**options)
        self.assertTrue(state['can_publish_remaining'])
        self.assertEqual((state['remaining_count'],state['remaining_with_conflicts_count']),(3,4))
        self.assertTrue(next(r for r in state['rows'] if r['product_id']==extra[0])['merchant_excluded'])
        for wrong in ([P,R,Q,S],[R,Q],[R,Q,S,P],[R,Q,S,extra[0]]):
            with self.subTest(wrong=wrong),self.assertRaises(ValueError):
                remaining(wrong)
        self.assertEqual(attempts,[])
        # Original conflict P is untouched. R's new conflict and Q's SKU problem each finish once.
        state=remaining([R,Q,S])
        self.assertEqual((attempts,self.platform.submits),([(R,False),(S,False)],[]))
        self.assertEqual((state['remaining_count'],state['remaining_with_conflicts_count']),(1,4))
        self.assertEqual(state['last_stop_item_id'],'')
        errors.clear()
        with self.assertRaises(ValueError):
            remaining([P,Q],accept_delivery_conflicts=True,run_limit=2)
        state=remaining([Q,P],accept_delivery_conflicts=True,run_limit=2)
        self.assertEqual((attempts[-2:],self.platform.submits),([(Q,True),(P,True)],[Q,P]))
        self.assertEqual((state['remaining_count'],state['remaining_with_conflicts_count']),(0,2))
        state=remaining([R,S],accept_delivery_conflicts=True)
        self.assertEqual(self.platform.submits,[Q,P,R,S])
        self.assertEqual((state['can_publish_remaining'],state['remaining_with_conflicts_count']),(False,0))

    def test_new_combined_run_starts_once_and_isolates_unknown_receipts_without_resending(self):
        products=[{'id':p,'product_code':str(i)} for i,p in enumerate([P,Q,R],1)]
        state=self.queue.preview(self.config(products))
        batch=state['batch_id']
        ids=[r['item_id'] for r in state['rows']]
        self.assertTrue(state['can_publish_remaining'])
        self.platform.hide_new=True
        self.platform.stale_receipt=True
        attempts=self.conflict_platform({P,Q,R})
        for _ in range(2):
            after=self.queue.publish(batch,owner=OWNER,scope='remaining',expected_items=ids,accept_delivery_conflicts=True)
            self.assertEqual([r['status'] for r in after['rows']],['submitted']*3)
            self.assertEqual((after['can_publish_remaining'],after['receipt_pending_count']),(False,3))
        self.assertEqual((attempts,self.platform.submits),([(P,True),(Q,True),(R,True)],[P,Q,R]))

    def test_current_product_official_refusal_is_excluded_from_future_batches_until_explicit_recheck(self):
        from qianchuan_webview2 import SessionError
        state=self.queue.preview(self.config([{'id':P,'product_code':'001'},{'id':Q,'product_code':'002'}]))
        @contextmanager
        def prepare(request):
            if request['product_id']==P:
                exc=SessionError('商品为非卖品，暂不支持投放。',code='product_unavailable',kind='qianchuan')
                exc.product_id,exc.account_id=P,OWNER
                raise exc
            with self.platform.prepare(request) as draft:
                yield draft
        self.queue.prepare=prepare
        after=self.queue.publish(state['batch_id'],owner=OWNER,scope='remaining',expected_products=[P,Q])
        self.assertEqual(after['counts'],{'skipped':1,'published':1})
        self.assertEqual(after['rows'][0]['product_outcome'],'product_unavailable')
        self.assertIn('非卖品',after['rows'][0]['message'])
        self.assertFalse(after['can_publish_remaining'] or after['can_retry_failed'])
        self.assertEqual(self.platform.submits,[Q])

    def test_ordered_naming_real_product_rosters_skip_budget_and_no_external_actions_in_preview(self):
        products=[{'id':Q,'product_code':'001'},{'id':P,'product_code':'001'},{'id':Q,'product_code':'001'},
                  {'id':R,'product_code':'022'},{'id':S,'name':'标题里没有可用的款号'}]
        cfg=self.config(products,product_accounts={Q:[Y],P:[X],R:[],S:[Y]})
        state=self.queue.preview(cfg)
        self.assertEqual(preview_names(cfg['naming'])['naming_date'],DAY)
        self.assertFalse(self.platform.applied or self.platform.submits)
        self.assertEqual([r['product_id'] for r in state['rows']],[Q,P,R,S])
        self.assertEqual([r['plan_name'] for r in state['rows']],['001 26.11.30 1号','001 26.11.30 2号','022 26.11.30',''])
        self.assertEqual([r['status'] for r in state['rows']],['ready','ready','skipped','skipped'])
        self.assertEqual((state['publishable_count'],state['daily_budget_total']),(2,'251.00'))
        done=self.queue.publish(state['batch_id'])
        self.assertEqual([(r['product_id'],r['account_ids']) for r in self.platform.applied],[(Q,[Y]),(P,[X])])
        self.assertEqual(self.platform.submits,[Q,P])
        self.assertEqual([r['status'] for r in done['rows']],['published','published','skipped','skipped'])
        self.assertEqual(self.platform.pauses,[NEW_ID,str(int(NEW_ID)+1)])
        self.assertEqual(len(set(r['receipt_key'] for r in self.platform.applied)),2)

    def test_submit_keeps_only_the_current_products_proven_empty_search(self):
        products=[{'id':pid,'product_code':str(i)} for i,pid in enumerate((P,Q,R,S),1)]
        cfg=self.config(products)
        def checked(owner,ids,handles):
            product=ids[0]
            zero=dict(account_id=owner,product_id=product,account_ids=sorted(handles),
                      source='web_product_filter',complete=True,total=0,checked_at=NOW-1)
            if product==Q:zero['account_ids']=[Y]
            if product==R:zero['checked_at']=NOW-90
            if product==S:zero['total']=1
            return {product:{'action':'new','preflight_zero':zero}}
        self.queue.final_plans=checked
        state=self.queue.publish(self.queue.preview(cfg)['batch_id'])
        self.assertEqual(state['counts'],{'published':4})
        with self.db() as db:
            proofs=[self.queue._receipt_ref(db,state['batch_id'],OWNER,r)['preflight_zero'] for r in state['rows']]
        self.assertEqual(proofs[0]['product_id'],P)
        self.assertEqual(proofs[1:],[None,None,None])

    def test_verified_conflicts_release_only_their_reservations_and_regular_rows_continue(self):
        from qianchuan_web_draft import DeliveryConflictConfirmationRequired
        products=[{'id':pid,'product_code':str(i)} for i,pid in enumerate([P,Q,R],1)]
        cfg=self.config(products)
        batch=self.queue.preview(cfg)['batch_id']
        decisions=[]
        underlying=self.platform.prepare
        @contextmanager
        def prepare(request):
            with underlying(request) as (proof,submit):
                def click():
                    decisions.append((request['product_id'],request['accept_delivery_conflicts']))
                    if request['product_id']==R or request['accept_delivery_conflicts']:
                        return submit()
                    raise DeliveryConflictConfirmationRequired('千川要求确认投放互斥，本款尚未发布。')
                yield proof,click
        self.queue.prepare=prepare
        state=self.queue.publish(batch,owner=OWNER,expected_products=[P,Q,R])
        self.assertEqual(state['counts'],{'delivery_conflict':2,'published':1})
        self.assertEqual(state['submission_evidence_count'],1)
        self.assertEqual(state['conflict_count'],2)
        self.assertEqual(state['conflict_daily_budget_total'],'251.00')
        self.assertEqual(state['publishable_count'],0)
        self.assertEqual(state['failed_count'],0)
        self.assertEqual(state['last_stop_item_id'],'')
        with self.db() as db:
            self.assertEqual(db.execute('SELECT count(*) FROM qc_workbench_receipts WHERE product IN (?,?)',(P,Q)).fetchone()[0],0)
        with self.assertRaises(ValueError):
            self.queue.publish(batch,owner=OWNER,resume=True,accept_delivery_conflicts=True)
        for wrong in ([P,Q],[R],[P,R]):
            with self.assertRaises(ValueError):
                self.queue.publish(batch,owner=OWNER,resume=True,expected_products=wrong,accept_delivery_conflicts=True)
        self.queue.publish(batch,owner=OWNER,retry_failed=True)
        self.queue.publish(batch,owner=OWNER,resume=True)
        self.assertEqual(decisions,[(P,False),(Q,False),(R,False)])
        state=self.queue.publish(batch,owner=OWNER,resume=True,expected_products=[Q],run_limit=1,
                                 accept_delivery_conflicts=True)
        self.assertEqual(state['counts'],{'published':2,'delivery_conflict':1})
        self.assertEqual(decisions[-1],(Q,True))
        self.assertEqual(self.queue.skip_conflict(batch,OWNER,[P])['counts'],{'published':2,'skipped':1})
        with self.assertRaises(ValueError):
            self.queue.skip_conflict(batch,OWNER,[Q])
        self.assertEqual(self.platform.submits,[R,Q])

    def test_legacy_cancelled_drafts_are_recovered_without_repeating_work_or_erasing_a_receipt(self):
        batch=self.queue.preview(self.config([{'id':p,'product_code':str(n)} for n,p in enumerate([P,Q,R,S],1)]))['batch_id']
        legacy='千川要求确认投放互斥。本款已退出官方确认窗口，尚未发布。'
        with self.db() as db:
            db.execute('UPDATE qc_workbench_batches SET started=1 WHERE batch=?',(batch,))
            db.execute("UPDATE qc_workbench_batch_items SET stage='needs_draft',message=? WHERE product IN (?,?)",(legacy,P,Q))
            db.execute("UPDATE qc_workbench_plan_names SET submitted=? WHERE tracking IN (SELECT name FROM qc_workbench_batch_items WHERE product=?)",(NOW,Q))
            db.execute("UPDATE qc_workbench_batch_items SET stage='product_failed' WHERE product=?",(R,))
        with self.db() as db:
            db.execute("UPDATE qc_workbench_batch_items SET stage='needs_draft',message='千川要求确认投放互斥。当前确认框仍待核实。' WHERE product=?",(S,))
        with self.assertRaises(ValueError):
            self.queue.skip_conflict(batch,OWNER,[S])
        with self.db() as db:
            db.execute("UPDATE qc_workbench_batch_items SET stage='ready' WHERE product=?",(S,))
        state=self.queue.status(batch)
        self.assertEqual([r['status'] for r in state['rows']],['delivery_conflict','unknown','product_failed','ready'])
        self.assertEqual((state['conflict_count'],state['failed_count'],state['publishable_count'],state['receipt_pending_count']),(1,1,1,1))
        self.assertTrue(state['rows'][0]['previously_attempted'])
        self.assertTrue(state['rows'][2]['previously_attempted'])
        self.assertTrue(state['can_resolve_conflicts'] and state['can_resume'])
        self.assertEqual(next(r['unresolved'] for r in state['recent_batches'] if r['batch_id']==batch),1)
        self.queue.publish(batch,owner=OWNER,resume=True,expected_products=[P],accept_delivery_conflicts=True)
        self.assertEqual([r['product_id'] for r in self.platform.applied],[P])
        with self.db() as db:
            self.assertEqual(db.execute('SELECT stage FROM qc_workbench_batch_items WHERE product=?',(P,)).fetchone()[0],'published')
            self.assertEqual(db.execute('SELECT submitted FROM qc_workbench_plan_names n JOIN qc_workbench_batch_items i ON i.name=n.tracking WHERE i.product=?',(Q,)).fetchone()[0],NOW)
            db.execute("UPDATE qc_workbench_batch_items SET stage='published',plan=? WHERE product=?",(OLD_ID,Q))
        with self.assertRaises(ValueError):
            self.queue.publish(batch,owner=OWNER,resume=True,expected_products=[P],accept_delivery_conflicts=True)
        state=self.queue.status(batch)
        self.assertEqual(self.platform.submits,[P])
        self.assertEqual([r['status'] for r in state['rows']],['published','published','product_failed','ready'])

    def test_retry_keeps_each_uncertain_receipt_and_continues_other_confirmed_products(self):
        batch=self.queue.preview(self.config([{'id':p,'product_code':str(i)} for i,p in enumerate([P,Q],1)]))['batch_id']
        with self.db() as db:
            db.execute('UPDATE qc_workbench_batches SET started=1')
            db.execute("UPDATE qc_workbench_batch_items SET stage='product_failed'")
        self.platform.hide_new=True
        state=self.queue.publish(batch,owner=OWNER,retry_failed=True,expected_products=[P,Q])
        current,other=state['rows']
        self.assertEqual((current['status'],other['status']),('submitted','submitted'))
        self.assertFalse(state['last_stop_item_id'])
        self.assertTrue(all(r['previously_attempted'] for r in state['rows']))
        self.assertEqual(self.queue.status(batch)['receipt_pending_count'],2)
        self.assertFalse(state['can_retry_failed'] or state['can_resume'])
        self.assertEqual(self.platform.submits,[P,Q])

    def test_repeated_preview_same_display_names_have_distinct_tracking_legacy_batches_still_publish(self):
        cfg=self.config()
        first=self.queue.preview(cfg)
        second=self.queue.preview(cfg)
        self.assertNotEqual(first['batch_id'],second['batch_id'])
        self.assertEqual(first['rows'][0]['plan_name'],second['rows'][0]['plan_name'])
        with self.db() as db:
            track=[dict(row) for row in db.execute('SELECT tracking,display FROM qc_workbench_plan_names')]
        self.assertEqual(len({r['tracking'] for r in track}),2)
        self.assertEqual({r['display'] for r in track},{'001 26.11.30'})
        self.assertEqual(self.queue.publish(first['batch_id'])['rows'][0]['status'],'published')
        self.assertEqual(self.queue.publish(second['batch_id'])['rows'][0]['status'],'skipped')
        cfg=self.config([{'id':R}],product_accounts={R:[X]})
        del cfg['naming']
        del cfg['product_accounts']
        legacy=self.queue.preview(cfg)
        self.assertIn(R,legacy['rows'][0]['plan_name'])
        restarted=WorkbenchBatch(self.db,self.platform.prepare,self.platform.view,clock=lambda:NOW+86400)
        self.assertEqual(restarted.publish(legacy['batch_id'])['rows'][0]['status'],'published')
        self.assertNotIn('receipt_key',self.platform.applied[-1])
        self.assertEqual(restarted.status(first['batch_id'])['naming_date'],DAY)

    def test_missing_or_contradictory_switch_readback_never_invokes_submit(self):
        for key in ('smart_coupon','aigc_creative'):
            for target in (True,False):
                for bad in ('omit','opposite'):
                    with self.subTest(key=key,target=target,bad=bad):
                        self.platform.omit={key} if bad=='omit' else set()
                        self.platform.settings_override={} if bad=='omit' else {key:not target}
                        cfg=self.config(smart_coupon=target,aigc_creative=target)
                        state=self.queue.publish(self.queue.preview(cfg)['batch_id'])
                        self.assertEqual(state['rows'][0]['status'],'needs_draft')
        self.assertFalse(self.platform.submits or self.platform.pauses)

    def test_old_same_name_unknown_result_cannot_pause_or_mark_published_even_after_restart(self):
        for product,seconds in [(P,NOW-3600),(Q,NOW+2)]:
            self.platform.rows.append(dict(name='001 26.11.30',id=OLD_ID,product=product,created=seconds,authors=[Y,X]))
        self.platform.stale_receipt=True
        self.platform.hide_new=True
        batch=self.queue.preview(self.config())['batch_id']
        with patch('qianchuan_workbench_receipt.time.time',return_value=NOW+5):
            state=self.queue.publish(batch)
            self.assertEqual(state['rows'][0]['status'],'submitted')
            self.assertEqual(state['rows'][0]['plan_id'],'')
            reopened=WorkbenchBatch(self.db,self.platform.prepare,self.platform.view,clock=lambda:NOW+5)
            self.assertEqual(reopened.reconcile(batch)['rows'][0]['status'],'submitted')
            self.assertFalse(reopened.publish(batch,resume=True)['can_resume'])
            self.assertFalse(reopened.receipts.status()['rows'][0]['plan_id'])
        self.assertEqual(self.platform.submits,[P])
        self.assertEqual(self.platform.pauses,[])

    def test_without_success_dialog_exact_current_roster_time_product_still_needs_manual_pause(self):
        self.platform.stale_receipt=True
        b=self.queue.preview(self.config())['batch_id']
        with patch('qianchuan_workbench_receipt.time.time',return_value=NOW+10):
            row=self.queue.publish(b)['rows'][0]
            self.assertEqual((row['status'],row['plan_id']),('published_pause_pending',NEW_ID))
            waiting=self.queue.receipts.status()['rows'][0]
            self.assertEqual(waiting['status'],'needs_confirmation')
            self.assertEqual(self.platform.pauses,[])
            confirmed=self.queue.receipts.reconcile(self.platform,waiting)['rows'][0]
            self.assertEqual(confirmed['status'],'paused')
            self.assertEqual(self.platform.pauses,[NEW_ID])

    def test_matching_visible_name_cannot_override_conflicting_official_id(self):
        self.platform.display_wrong_id=True
        batch=self.queue.preview(self.config(pause_when_empty=False))['batch_id']
        state=self.queue.publish(batch)
        self.assertEqual(state['rows'][0]['status'],'submitted')
        self.assertFalse(state['rows'][0]['plan_id'])
        self.assertFalse(self.platform.pauses)

    def test_success_dialog_requires_actual_product_and_same_window_new_receipt(self):
        req={'product_id':P,'plan_name':'001 26.11.30','expected_account_id':OWNER}
        words=['计划创建成功','计划名称：001 26.11.30','商品ID：'+P,'新计划 ID：'+NEW_ID]
        self.assertEqual(_success_id(words,req),NEW_ID)
        for wrong in [words[:2]+['商品ID：'+Q,words[3]],words+[words[3]],words+['商品ID：'+Q],
                      words[:2]+[words[3]],['已保存草稿']+words[1:]]:
            self.assertIsNone(_success_id(wrong,req))
        win=object()
        with patch('qianchuan_workbench_receipt._success_ids',return_value={OLD_ID,NEW_ID}) as ids:
            self.assertEqual(published_id(win,req,(87,{OLD_ID})),NEW_ID)
            ids.assert_called_once_with(win,req,87)
        with patch('qianchuan_workbench_receipt._success_ids',return_value={OLD_ID}), \
             patch('qianchuan_workbench_receipt.time.monotonic',side_effect=[5,5,8]), \
             patch('qianchuan_workbench_receipt.time.sleep'):
            self.assertIsNone(published_id(win,req,(87,{OLD_ID})))

    def test_new_named_row_requires_unambiguous_product_and_truly_post_submission_time(self):
        ref={'named':True,'product':P,'created':NOW,'authors':[X,Y]}
        def fields(pid,moment):
            return {'商品 ID：'+pid,'创建时间：'+displayed_time(moment),'所选抖音号 ID：'+Y+'、'+X}
        with patch('qianchuan_workbench_receipt.time.time',return_value=NOW+10):
            for words in (fields(Q,NOW+2),fields(P,NOW-3),fields(P,NOW-.2),{'商品 ID：'+P}):
                self.assertFalse(_new_named_row(ref,NEW_ID,words),words)
            self.assertFalse(_new_named_row(dict(ref,plan=NEW_ID),NEW_ID,fields(Q,NOW+2)))
            self.assertFalse(_new_named_row(dict(ref,plan=NEW_ID),OLD_ID,fields(P,NOW+2)))
            self.assertTrue(_new_named_row(dict(ref,plan=NEW_ID),NEW_ID,fields(P,NOW+2)))
            self.assertTrue(_new_named_row(ref,NEW_ID,fields(P,NOW+2)))
            self.assertFalse(_new_named_row(dict(ref,authors=[X]),NEW_ID,fields(P,NOW+2)))
        with patch('qianchuan_workbench_receipt.time.time',return_value=NOW+3*86400):
            self.assertFalse(_new_named_row(ref,NEW_ID,fields(P,NOW+3*86400)))


if __name__=='__main__':
    unittest.main()
