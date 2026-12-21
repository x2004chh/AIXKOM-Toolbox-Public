"""Desktop progress polling must stay local even while the batch owns its workbench."""
import sys
import tempfile
import threading
import unittest
from contextlib import contextmanager, nullcontext
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from desktop import AppApi
from qianchuan_workbench_batch import WorkbenchBatch
from test_qianchuan_workbench_batch import FakePlatform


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


class BatchProgressBridgeTests(unittest.TestCase):
    def setUp(self):
        temp=tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.app=AppApi(data_root=Path(temp.name))
        self.owner='1800000000000001'
        self.products=['970000000000000001','970000000000000002']
        settings=dict(advertiser_id=self.owner,product_ids=self.products,account_ids=['demo002'],budget=300,roi=7.99)
        self.batch=self.app.qianchuan_workbench_batch('preview',settings)['data']['batch_id']
        self.payload={'batch_id':self.batch,'advertiser_id':self.owner}

    def test_local_status_and_empty_receipt_check_do_not_acquire_a_second_worker(self):
        checking=threading.Event()
        finish=threading.Event()
        calls=[]
        def plans(owner,products,handles):
            self.assertEqual(owner,self.owner)
            self.assertEqual(len(products),1)
            checking.set()
            self.assertTrue(finish.wait(5))
            return dict.fromkeys(products,'skip')
        @contextmanager
        def access():
            calls.append('access')
            yield
        result=[]
        fake=FakePlatform()
        fake.account=self.owner
        with patch.object(self.app,'_final_product_plans',side_effect=plans), patch.object(self.app,'_workbench_access',access), \
                patch.object(self.app,'_current_product_plans',side_effect=AssertionError('unexpected shop-wide scan')), \
                patch.object(self.app,'_batch_plan_view',side_effect=AssertionError('unexpected remote receipt view')), \
                patch.object(self.app,'_batch_prepare',side_effect=fake.prepare), patch.object(self.app,'_notify') as notice:
            worker=threading.Thread(target=lambda: result.append(self.app.qianchuan_workbench_batch('publish',self.payload)))
            worker.start()
            try:
                self.assertTrue(checking.wait(5))
                for action in ('status','reconcile'):
                    state=self.app.qianchuan_workbench_batch(action,self.payload)['data']
                    self.assertEqual((state['activity']['phase'],state['activity']['product_id'],state['activity']['position']),
                                     ('checking_product',self.products[0],1))
                    self.assertEqual((state['submission_evidence_count'],state['receipt_pending_count']),(0,0))
                    self.assertFalse(state['can_resume'])
            finally:
                finish.set()
                worker.join(5)
            self.assertEqual(calls,['access'])
            self.assertEqual(result[0]['data']['counts'],{'skipped':2})
            self.assertIsNone(result[0]['data']['activity'])
            notice.assert_called_once()
            self.assertIn('跳过 2 条',notice.call_args.args[1])

    def test_a_preflight_failure_is_not_a_submission_and_an_armed_item_stays_blocked(self):
        with patch.object(self.app,'_workbench_access',side_effect=AssertionError('wrong owner acquired worker')):
            reply=self.app.qianchuan_workbench_batch('publish',{**self.payload,'advertiser_id':'1900000000000001'})
            self.assertFalse(reply['ok'])
            self.assertEqual(reply['diagnostic']['write_state'],'none')
        with patch.object(self.app,'_workbench_access',return_value=nullcontext()), \
                patch.object(WorkbenchBatch,'publish',side_effect=ValueError('核对范围已变化。')):
            reply=self.app.qianchuan_workbench_batch('publish',self.payload)
            self.assertFalse(reply['ok'])
            self.assertEqual(reply['diagnostic']['write_state'],'none')
            self.assertEqual(reply['data']['submission_evidence_count'],0)
            with self.app._qianchuan.database() as db:
                db.execute("UPDATE qc_workbench_batch_items SET stage='sending' WHERE batch=? AND product=?",
                           (self.batch,self.products[0]))
            reply=self.app.qianchuan_workbench_batch('resume',self.payload)
            self.assertEqual(reply['diagnostic']['write_state'],'unknown')
            self.assertEqual(reply['data']['receipt_pending_count'],1)
            self.assertFalse(reply['data']['can_resume'])

    def test_conflict_consent_and_all_remaining_scope_are_forwarded_for_this_call_only(self):
        status=self.app.qianchuan_workbench_batch('status',self.payload)['data']
        item_ids=[r['item_id'] for r in status['rows']]
        payload={**self.payload,'expected_item_ids':item_ids}
        with patch.object(self.app,'_workbench_access',return_value=nullcontext()), \
                patch.object(WorkbenchBatch,'publish',autospec=True,return_value=status) as publish, patch.object(self.app,'_notify'):
            for action,scope,accept in [('publish','queue',True),('resume','queue',True),('retry_failed','queue',True),
                                        ('resolve_conflicts','conflicts',True),('publish_remaining','remaining',True),
                                        ('publish_remaining','remaining',False),('resume','queue',False)]:
                with self.subTest(action=action,accept=accept):
                    args={**payload,'accept_delivery_conflicts':accept} if accept else payload
                    self.assertTrue(self.app.qianchuan_workbench_batch(action,args)['ok'])
                    sent=publish.call_args.kwargs
                    self.assertIs(sent['accept_delivery_conflicts'],accept)
                    self.assertEqual((sent['scope'],sent['expected_items'],sent['owner']),(scope,item_ids,self.owner))
            calls=publish.call_count
            for action,flag in [('publish_remaining',1),('publish','true'),('resolve_conflicts',False)]:
                self.assertFalse(self.app.qianchuan_workbench_batch(action,{**payload,'accept_delivery_conflicts':flag})['ok'])
            self.assertEqual(publish.call_count,calls)
