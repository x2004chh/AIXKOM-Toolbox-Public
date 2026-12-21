"""Archives preserve independent batches and stop only at safe submission boundaries."""
import json
import sys
import tempfile
import threading
import unittest
from contextlib import contextmanager
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
import qianchuan_batch_archive as archive
from desktop import AppApi
from qianchuan_service import QianchuanService
from qianchuan_webview2 import SessionError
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


class BatchArchiveTests(unittest.TestCase):
    def setUp(self):
        temporary=tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.database=QianchuanService(Path(temporary.name)).database
        self.platform=FakePlatform()
        self.queue=WorkbenchBatch(self.database,self.platform.prepare,self.platform.view)
        # A separate controller has no in-memory worker state, as after opening another API instance.
        self.control=WorkbenchBatch(self.database)
        self.config=dict(advertiser_id=self.platform.account,product_ids=['99112001','99112002'],
                         account_ids=['first','second'],budget='300',roi='7.99',pause_when_empty=False)

    def stored_config(self,batch):
        with self.database() as db:
            return db.execute('SELECT config FROM qc_workbench_batches WHERE batch=?',(batch,)).fetchone()[0]

    def worker(self,fn,signal,release):
        result=[]
        errors=[]
        def run():
            try:result.append(fn())
            except BaseException as error:errors.append(error)
        thread=threading.Thread(target=run)
        thread.start()
        self.assertTrue(signal.wait(8),'worker did not reach the intended boundary')
        def finish():
            release.set()
            thread.join(10)
            self.assertFalse(thread.is_alive(),'worker did not release its batch')
            if errors:raise errors[0]
            return result[0]
        self.addCleanup(lambda:(release.set(),thread.join(10)))
        return finish

    def test_one_hundred_pause_after_fifty_other_owner_and_handle_batch_then_resume(self):
        products=[str(99110000+i) for i in range(100)]
        first=self.queue.preview({**self.config,'product_ids':products})
        batch=first['batch_id']
        original_config=self.stored_config(batch)
        signal,release=threading.Event(),threading.Event()
        original=self.platform.prepare
        @contextmanager
        def prepare(request):
            with original(request) as (proof,submit):
                def send():
                    submit()
                    if len(self.platform.submitted)==50:
                        signal.set()
                        self.assertTrue(release.wait(8))
                yield proof,send
        self.queue.prepare=prepare
        finish=self.worker(lambda:self.queue.publish(batch),signal,release)
        archived=self.control.archive(batch,self.platform.account,title='冬款第一批')
        self.assertTrue(archived['archived'] and archived['pause_requested'])
        self.assertFalse(archived['paused'])
        self.assertIsNotNone(archived['activity'])
        self.assertFalse(any(archived[k] for k in ('can_publish','can_resume','can_retry_failed',
                                                   'can_publish_remaining','can_resolve_conflicts')))
        with self.assertRaisesRegex(ValueError,'结束当前'):
            self.control.restore(batch,self.platform.account)
        stopped=finish()
        self.assertEqual(stopped['counts'],{'published':50,'ready':50})
        self.assertTrue(stopped['archived'] and stopped['paused'])
        self.assertFalse(stopped['pause_requested'])
        self.assertIsNone(stopped['activity'])
        old_ids=[r['plan_id'] for r in stopped['rows'][:50]]
        self.assertEqual(len(set(old_ids)),50)
        self.assertEqual(self.control.status(owner=self.platform.account)['batch_id'],'')
        self.assertEqual(self.stored_config(batch),original_config)

        other=FakePlatform();other.account='99999999'
        other_queue=WorkbenchBatch(self.database,other.prepare,other.view)
        other_state=other_queue.preview({**self.config,'advertiser_id':other.account,'account_ids':['third'],
                                         'budget':'150','roi':'4.2','product_ids':products[:3]})
        other_queue.publish(other_state['batch_id'])
        same_owner=self.control.preview({**self.config,'account_ids':['fourth'],'product_ids':products[:2]})
        self.assertEqual(self.control.status(owner=self.platform.account)['batch_id'],same_owner['batch_id'])
        listing=self.control.archives()['archives']
        by_id={s['batch_id']:s for s in listing}
        self.assertEqual(by_id[batch]['account_ids'],['first','second'])
        self.assertEqual((by_id[batch]['total'],by_id[batch]['published_count'],by_id[batch]['remaining_count']),(100,50,50))
        self.assertEqual(by_id[batch]['remaining_daily_budget_total'],'15000')
        self.assertEqual(by_id[other_state['batch_id']]['account_ids'],['third'])
        self.assertEqual({s['account_id'] for s in self.control.archives(other.account)['archives']},{other.account})

        reopened=WorkbenchBatch(self.database,self.platform.prepare,self.platform.view)
        self.assertEqual(reopened.status(batch)['title'],'冬款第一批')
        restored=reopened.restore(batch,self.platform.account)
        self.assertFalse(restored['archived'])
        self.assertEqual(len(self.platform.submitted),50)
        self.assertEqual(self.stored_config(batch),original_config)
        remainder=[r['item_id'] for r in restored['rows'] if r['status']=='ready']
        complete=reopened.publish(batch,resume=True,owner=self.platform.account,expected_items=remainder)
        self.assertEqual(complete['counts'],{'published':100})
        self.assertEqual(self.platform.submitted,products)
        self.assertEqual([r['plan_id'] for r in complete['rows'][:50]],old_ids)
        self.assertEqual(self.control.status(other_state['batch_id'])['counts'],{'published':3})
        self.assertEqual(self.control.status(same_owner['batch_id'])['counts'],{'ready':2})

    def test_pause_while_preparing_exits_owned_form_without_sending(self):
        state=self.queue.preview(self.config);batch=state['batch_id']
        signal,release=threading.Event(),threading.Event()
        closed=[]
        original=self.platform.prepare
        @contextmanager
        def prepare(request):
            try:
                with original(request) as result:
                    signal.set()
                    self.assertTrue(release.wait(8))
                    yield result
            finally:closed.append(request['product_id'])
        self.queue.prepare=prepare
        finish=self.worker(lambda:self.queue.publish(batch),signal,release)
        self.control.archive(batch,self.platform.account)
        result=finish()
        self.assertEqual(self.platform.submitted,[])
        self.assertEqual(closed,[self.config['product_ids'][0]])
        self.assertEqual(result['counts'],{'ready':2})
        self.assertEqual(result['submission_evidence_count'],0)

    def test_pause_during_last_plan_check_is_rechecked_in_the_claim_transaction(self):
        state=self.queue.preview(self.config);batch=state['batch_id']
        signal,release=threading.Event(),threading.Event()
        def final(owner,products,handles):
            signal.set()
            self.assertTrue(release.wait(8))
            return {p:'new' for p in products}
        self.queue.final_plans=final
        finish=self.worker(lambda:self.queue.publish(batch),signal,release)
        self.control.archive(batch,self.platform.account)
        result=finish()
        self.assertEqual(result['counts'],{'ready':2})
        self.assertEqual(result['submission_evidence_count'],0)
        self.assertEqual(self.platform.submitted,[])

    def test_unknown_submitted_item_survives_archive_and_is_not_in_the_resumed_queue(self):
        state=self.queue.preview(self.config);batch=state['batch_id']
        original=self.platform.prepare
        self.platform.visible=False
        @contextmanager
        def prepare(request):
            with original(request) as (proof,submit):
                def send():
                    submit()
                    self.control.archive(batch,self.platform.account)
                    raise TimeoutError('提交已发出但回执暂时未返回')
                yield proof,send
        self.queue.prepare=prepare
        with patch('qianchuan_workbench_batch.time.sleep'):
            result=self.queue.publish(batch)
        self.assertEqual(result['counts'],{'submitted':1,'ready':1})
        self.assertTrue(result['archived'])
        self.assertEqual(result['receipt_pending_count'],1)
        restored=self.control.restore(batch,self.platform.account)
        self.queue.prepare=original
        with patch('qianchuan_workbench_batch.time.sleep'):
            self.queue.publish(batch,resume=True,owner=self.platform.account,
                               expected_items=[restored['rows'][1]['item_id']],scope='remaining')
        self.assertEqual(self.platform.submitted,self.config['product_ids'])
        self.assertEqual(self.platform.submitted.count(self.config['product_ids'][0]),1)

    def test_archive_does_not_start_a_new_empty_video_pause_or_write_during_reconcile(self):
        state=self.queue.preview({**self.config,'pause_when_empty':True});batch=state['batch_id']
        original=self.platform.prepare
        @contextmanager
        def prepare(request):
            with original(request) as (proof,submit):
                def send():
                    submit()
                    self.control.archive(batch,self.platform.account)
                yield proof,send
        self.queue.prepare=prepare
        with patch('qianchuan_workbench_batch.time.sleep'):
            result=self.queue.publish(batch)
        self.assertEqual(result['counts'],{'published_pause_pending':1,'ready':1})
        self.assertTrue(result['can_reconcile'])
        self.assertEqual(self.platform.paused,[])
        after=self.queue.reconcile(batch,owner=self.platform.account)
        self.assertEqual(after['counts'],result['counts'])
        self.assertEqual(self.platform.paused,[])
        self.assertEqual(len(self.platform.submitted),1)

    def test_pause_during_retry_wait_prevents_the_next_round(self):
        state=self.queue.preview(self.config);batch=state['batch_id']
        original=self.platform.prepare
        seen=[]
        @contextmanager
        def prepare(request):
            seen.append(request['product_id'])
            if request['product_id']==self.config['product_ids'][0]:
                raise SessionError('该页未读全',code='author_picker_unverified',kind='qianchuan')
            with original(request) as prepared:yield prepared
        self.queue.prepare=prepare
        def sleep(seconds):
            self.assertEqual(seconds,8)
            self.control.archive(batch,self.platform.account)
        with patch('qianchuan_workbench_batch.time.sleep',side_effect=sleep):
            result=self.queue.publish(batch)
        self.assertEqual(seen,self.config['product_ids'])
        self.assertEqual(result['counts'],{'needs_draft':1,'published':1})
        self.assertTrue(result['archived'])

    def test_exact_owner_validation_and_metadata_never_changes_batch_configuration(self):
        state=self.queue.preview(self.config);batch=state['batch_id']
        before=self.stored_config(batch)
        for action in (lambda:self.control.archive(batch,'12345678'),
                       lambda:self.control.restore(batch,'12345678'),
                       lambda:self.control.rename_archive(batch,'12345678','其他批次')):
            with self.assertRaises(ValueError):action()
        for bad in ('',None,'x\ny','x'*101):
            with self.assertRaises(ValueError):self.control.rename_archive(batch,self.platform.account,bad)
        self.control.archive(batch,self.platform.account,title='第一份')
        self.assertEqual(self.control.rename_archive(batch,self.platform.account,'第二份')['title'],'第二份')
        frozen=self.control.status(batch)
        self.assertFalse(any(frozen[k] for k in ('can_publish','can_resume','can_retry_failed','can_publish_remaining','can_resolve_conflicts')))
        self.assertEqual(self.queue.publish(batch),frozen)
        self.assertEqual(self.stored_config(batch),before)

    def test_stale_worker_marker_after_process_exit_keeps_archive_and_can_be_restored(self):
        state=self.queue.preview(self.config);batch=state['batch_id']
        with self.database() as db:
            archive.write(db,batch,self.platform.account,dict(archived=True,pause_requested=True,
                run_token='old-worker',run_pid=123456,run_stamp=1,title='重开恢复',last_run={'scope':'queue'}))
        with patch('qianchuan_batch_archive._process',return_value=(False,None)):
            reopened=self.control.status(batch)
            self.assertTrue(reopened['archived'] and reopened['paused'])
            self.assertFalse(reopened['pause_requested'])
            self.assertIsNone(reopened['activity'])
            restored=self.control.restore(batch,self.platform.account)
        self.assertFalse(restored['archived'])
        self.assertEqual(restored['title'],'重开恢复')
        self.assertEqual(self.platform.submitted,[])
        with self.database() as db:
            saved=archive.read(db,batch,self.platform.account)
        self.assertNotIn('run_token',saved)
        self.assertEqual(saved['last_run'],{'scope':'queue'})


class ArchiveBridgeTests(unittest.TestCase):
    def test_archive_actions_and_cross_owner_list_never_acquire_merchant_worker(self):
        with tempfile.TemporaryDirectory() as temporary:
            app=AppApi(data_root=Path(temporary))
            data=dict(advertiser_id='1800000000000001',product_ids=['99112233'],account_ids=['demo002'],budget=300,roi=7.99)
            batch=app.qianchuan_workbench_batch('preview',data)['data']['batch_id']
            payload=dict(advertiser_id=data['advertiser_id'],batch_id=batch)
            with patch.object(app,'_workbench_access',side_effect=AssertionError('archive is local')):
                self.assertTrue(app.qianchuan_workbench_batch('archive',payload)['data']['archived'])
                listed=app.qianchuan_workbench_batch('archives',{})['data']['archives']
                self.assertEqual([r['batch_id'] for r in listed],[batch])
                renamed=app.qianchuan_workbench_batch('rename_archive',{**payload,'title':'独立存档'})['data']
                self.assertEqual(renamed['title'],'独立存档')
                self.assertTrue(app.qianchuan_workbench_batch('publish',payload)['data']['archived'])
                self.assertFalse(app.qianchuan_workbench_batch('restore',payload)['data']['archived'])
                self.assertFalse(app.qianchuan_workbench_batch('archive',{'batch_id':batch})['ok'])
                self.assertFalse(app.qianchuan_workbench_batch('restore',{**payload,'advertiser_id':'1900000000000001'})['ok'])

