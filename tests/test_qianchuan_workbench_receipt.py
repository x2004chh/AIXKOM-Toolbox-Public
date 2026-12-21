import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1] / 'source'))
from qianchuan_service import QianchuanService
from qianchuan_workbench_receipt import OfficialPlanView, WorkbenchReceipts, draft_name
from qianchuan_webview2 import SessionError


class PlanView:
    account = '1010101'

    def __init__(self, name, known_empty=False):
        self.names = {name:'52525252'}
        self.empty = known_empty
        self.state = 'active'
        self.calls = 0
        self.delayed = False

    def find(self, rec):
        if plan := self.names.get(rec['name']):
            return {'id':plan,'state':self.state}

    def unchanged_empty(self, rec, observed):
        return self.empty

    def can_pause(self, rec, observed):
        return True

    def pause(self, rec, plan, confirmed):
        self.calls += 1
        if not self.delayed:
            self.state = 'paused'


class ReceiptTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.service = WorkbenchReceipts(QianchuanService(Path(directory.name)).database)
        self.name = draft_name('11112222')
        self.req = {'product_id':'11112222','pause_when_empty':True,'account_ids':['u1','u2'],
                    'plan_name':self.name}
        self.proof = {'account_id':'1010101','product_id':'11112222','author_ids':['u2','u1'],
                      'staged':True,'all_videos_verified':True,'plan_name':self.name,
                      'video_results':[{'account_id':'u1','count':0},{'account_id':'u2','count':0}]}
        self.view = PlanView(self.name)

    def test_register_requires_exact_product_authors_name_and_numeric_zero(self):
        for key, val in [('account_id',''),('product_id','44444444'),('author_ids',['u1']),('staged',False),
                         ('all_videos_verified',False),('plan_name','manual')]:
            with self.subTest(key=key):
                self.assertFalse(self.service.record(self.req,{**self.proof,key:val}))
        for val in (False,None,1,'0'):
            rows=[self.proof['video_results'][0],{'account_id':'u2','count':val}]
            self.assertFalse(self.service.record(self.req,{**self.proof,'video_results':rows}))
        self.assertFalse(self.service.record({**self.req,'pause_when_empty':False},self.proof))
        self.assertFalse(self.service.has_pending())
        for _ in range(2):
            self.assertTrue(self.service.record(self.req,self.proof))
        self.assertEqual(len(self.service.status()['rows']),1)
        self.assertEqual(self.service.status()['rows'][0]['author_ids'],['u1','u2'])

    def test_unidentifiable_plan_and_other_accounts_are_untouched(self):
        self.service.record(self.req,self.proof)
        self.view.account='2020202'
        self.assertEqual(self.service.reconcile(self.view)['rows'][0]['status'],'waiting')
        self.view.account='1010101'
        self.view.names={}
        self.assertEqual(self.service.reconcile(self.view)['rows'][0]['plan_id'],'')
        self.assertEqual(self.view.calls,0)

    def test_after_manual_edit_only_exact_confirmation_can_close(self):
        self.service.record(self.req,self.proof)
        row=self.service.reconcile(self.view)['rows'][0]
        self.assertEqual((row['status'],self.view.calls),('needs_confirmation',0))
        with self.assertRaises(ValueError):
            self.service.reconcile(self.view,{**row,'plan_id':'88888888'})
        self.view.names[self.name]='77777777'
        self.service.reconcile(self.view,row)
        self.assertEqual(self.view.calls,0)
        self.view.names[self.name]=row['plan_id']
        done=self.service.reconcile(self.view,row)['rows'][0]
        self.assertEqual((done['status'],self.view.calls),('paused',1))
        self.assertFalse(self.service.has_pending())

    def test_uncertain_pause_survives_restart_without_toggling_again(self):
        self.service.record(self.req,self.proof)
        self.view.empty=True
        self.view.delayed=True
        first=self.service.reconcile(self.view,read_only=False)['rows'][0]
        self.assertEqual(first['status'],'pause_requested')
        second_service=WorkbenchReceipts(self.service.database)
        for state in ('unknown','active','paused'):
            self.view.state=state
            row=second_service.reconcile(self.view)['rows'][0]
            self.assertEqual(row['status'],'paused' if state=='paused' else 'pause_requested')
        self.assertEqual(self.view.calls,1)

    def test_second_receipt_lookup_propagates_fatal_session_errors_without_erasing_receipt(self):
        self.service.record(self.req,self.proof)
        for code in ('login_required','login_verification','account_mismatch','permission_required','browser_closed',''):
            error=SessionError('核对暂停前登录失效或账户发生变化。',code=code,kind='qianchuan')
            # The batch has already observed the exact active plan before entering
            # WorkbenchReceipts, whose additional lookup must keep the same identity.
            with self.subTest(code=code),patch.object(self.view,'find',side_effect=[{'id':'52525252','state':'active'},error]):
                self.assertEqual(self.view.find({'name':self.name})['id'],'52525252')
                with self.assertRaises(SessionError) as caught:
                    self.service.reconcile(self.view,read_only=False,propagate_session_error=True)
            self.assertIs(caught.exception,error)
            row=self.service.status()['rows'][0]
            self.assertEqual(row['status'],'waiting')
            self.assertIn('账户',row['message'])
            self.assertEqual(self.view.calls,0)

    def test_fatal_error_after_pause_claim_preserves_claim_and_cannot_toggle_twice(self):
        self.service.record(self.req,self.proof)
        self.view.empty=True
        error=SessionError('暂停响应时官方登录失效。',code='login_required',kind='qianchuan')
        def fail_pause(*args):
            self.view.calls+=1
            raise error
        with patch.object(self.view,'pause',side_effect=fail_pause),self.assertRaises(SessionError) as caught:
            self.service.reconcile(self.view,read_only=False,propagate_session_error=True)
        self.assertIs(caught.exception,error)
        row=self.service.status()['rows'][0]
        self.assertEqual((row['status'],row['plan_id'],self.view.calls),('pause_requested','52525252',1))
        restarted=WorkbenchReceipts(self.service.database)
        restarted.reconcile(self.view,read_only=False,propagate_session_error=True)
        self.assertEqual((restarted.status()['rows'][0]['status'],self.view.calls),('pause_requested',1))
        self.view.state='paused'
        self.assertEqual(restarted.reconcile(self.view,propagate_session_error=True)['rows'][0]['status'],'paused')
        self.assertEqual(self.view.calls,1)

    def test_just_created_pause_forwards_session_error_policy_and_preserves_its_claim(self):
        self.service.record(self.req,self.proof)
        row=self.service.reconcile(self.view)['rows'][0]
        self.assertEqual(row['status'],'needs_confirmation')
        error=SessionError('暂停时账号不再匹配。',code='account_mismatch',kind='qianchuan')
        def fail_pause(*args):
            self.view.calls+=1
            raise error
        with patch.object(self.view,'pause',side_effect=fail_pause),self.assertRaises(SessionError) as caught:
            self.service.pause_just_created(self.view,self.name,row['plan_id'],propagate_session_error=True)
        self.assertIs(caught.exception,error)
        self.assertEqual(self.service.status()['rows'][0]['status'],'pause_requested')
        self.service.pause_just_created(self.view,self.name,row['plan_id'],propagate_session_error=True)
        self.assertEqual(self.view.calls,1)

    def test_legacy_call_and_transient_read_errors_remain_observational(self):
        self.service.record(self.req,self.proof)
        for code,propagate in (('account_mismatch',False),('browser_timeout',True),('page_loading',True)):
            error=SessionError('回执页面尚未恢复。',code=code,kind='qianchuan')
            with self.subTest(code=code,propagate=propagate),patch.object(self.view,'find',side_effect=error):
                row=self.service.reconcile(self.view,propagate_session_error=propagate)['rows'][0]
            self.assertEqual(row['status'],'waiting')
            self.assertEqual(self.view.calls,0)

    def test_verified_empty_or_already_paused(self):
        self.service.record(self.req,self.proof)
        self.view.state='paused'
        self.assertEqual(self.service.reconcile(self.view)['rows'][0]['status'],'paused')
        self.assertEqual(self.view.calls,0)

    def test_checking_saved_receipt_leaves_eligible_active_empty_plan_running(self):
        self.service.record(self.req,self.proof)
        self.view.empty=True
        row=self.service.reconcile(self.view)['rows'][0]
        self.assertEqual(row['status'],'needs_confirmation')
        self.assertEqual(self.view.calls,0)
        confirmed=self.service.reconcile(self.view,row)['rows'][0]
        self.assertEqual(confirmed['status'],'paused')
        self.assertEqual(self.view.calls,1)

    def test_native_readback_requires_both_labels_on_plan_row(self):
        native=object.__new__(OfficialPlanView)
        rec={'authors':'["u1", "u2"]'}
        row={'row':object()}
        for words, wanted in [(['0','u1','u2'],False),
                              (['已选主页视频：0 条','所选抖音号 ID：u1'],False),
                              (['已选主页视频：1 条','所选抖音号 ID：u2、u1'],False),
                              (['已选主页视频：0 条','所选抖音号 ID：u2、u1'],True)]:
            with patch.object(native,'_names',return_value=words):
                self.assertEqual(native.unchanged_empty(rec,row),wanted)

    def test_restricts_account_origin_and_draft_name(self):
        official='https://qianchuan.jinritemai.com/overall-prom?aavid=1010101'
        self.assertEqual(OfficialPlanView.owner(official),'1010101')
        for bad in (official.replace('https','http'),official.replace('.com/','.com.test/'),
                    official+'&aavid=123456',official.replace('overall-prom','detail')):
            self.assertFalse(OfficialPlanView.owner(bad))
        with self.assertRaises(ValueError):
            draft_name('1e15')
        self.assertNotEqual(self.name,draft_name('11112222'))
