import copy
import sys
import tempfile
import time
import unittest
from contextlib import contextmanager
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1] / 'source'))
from qianchuan_account_lookup import accounts, compare
from qianchuan_existing_edit import ExistingEditor
from qianchuan_plan_repair import ExistingPlanRepairs, _NoSeparateList
from qianchuan_service import QianchuanService


PRODUCT='2000000000000004789'
PLAN='1870000000000001'
ADVERTISER='1890000000000001'
ONE,TWO='demo002','samplealpha1'
VIDEOS=['7733000000000000001','7733000000000000002']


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


class Platform:
    def __init__(self,source=ONE,target=TWO,videos=VIDEOS):
        self.req=dict(advertiser_id=ADVERTISER,product_id=PRODUCT,plan_id=PLAN,source_account_id=source,target_account_id=target)
        self.saved={'state':'paused','settings':{'roi':'6.0','budget':'200','auto_accounts':False},
                    'products':{PRODUCT:{source:{'videos':['7711000000000000001'],'images':[],'posts':[],'titles':['保留标题']}}}}
        self.draft=None
        self.available=list(videos)
        self.saves=0
        self.scans=0
        self.timed_out=False
        self.cross_plan=False
        self.session=ExistingEditor(self.native)

    def read(self,req):
        self.scans+=1
        roster=[{'handle':h} for h in self.saved['products'][PRODUCT]]
        plan={'plan_id':PLAN,'advertiser_id':ADVERTISER,'status':'paused','products_complete':True,'accounts_complete':True,
              'relations_complete':True,'products':[PRODUCT],'accounts':roster,
              'relations':[{'product_id':PRODUCT,'account':a} for a in roster]}
        plans=[plan]
        if self.cross_plan:
            other=self.req['target_account_id']
            plans.append(dict(plan,plan_id='2000000000001002',accounts=[{'handle':other}],
                              relations=[{'product_id':PRODUCT,'account':{'handle':other}}]))
        return {'source':'workbench_current_plans','advertiser_id':ADVERTISER,'plans':plans,
                'complete':True,'scope_verified':True,'captured_at':time.time(),'lookup':'plan_index',
                'read_count':len(plans),'total':len(plans)}

    @contextmanager
    def context(self,req):
        yield self.session

    def native(self,req,mode):
        if mode=='current' and self.draft is None:
            raise ValueError('未打开编辑页')
        if mode=='fresh_read' and self.draft is not None:
            raise ValueError('请先回到正式计划列表')
        if self.draft is None:
            self.draft=copy.deepcopy(self.saved)
        return self

    def signature(self):
        return [121,22,33]

    def clean_origin(self):
        return self.draft==self.saved

    def _main(self,pid):
        return self.draft['products'][pid]

    def snapshot(self):
        return copy.deepcopy(self.draft)

    def append_author(self,pid,target,previous):
        self.draft['products'][pid][target]={'videos':[],'images':[],'posts':[],'titles':[]}

    def target_library(self,pid,target):
        return self.available.copy()

    def append_videos(self,pid,target,available,expected):
        self.draft['products'][pid][target]['videos']=list(expected)

    def save_button(self):
        return '保存修改'

    def save(self,button):
        if button!='保存修改':
            raise AssertionError(button)
        self.saves+=1
        self.saved=copy.deepcopy(self.draft)
        self.draft=None
        if self.timed_out:
            raise TimeoutError()


class ExistingFlowTests(unittest.TestCase):
    def setUp(self):
        temp=tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.database=QianchuanService(Path(temp.name)).database
        self.platform=Platform()

    def service(self):
        p=self.platform
        return ExistingPlanRepairs(self.database,p.read,p.context,p.session.inspect_saved)

    def test_end_to_end_only_appends_on_the_confirmed_plan(self):
        for src,dst,videos in [(ONE,TWO,VIDEOS),(TWO,ONE,[])]:
            with self.subTest(src=src):
                self.platform=p=Platform(src,dst,videos)
                svc=self.service()
                before=copy.deepcopy(p.saved)
                r=svc.prepare(p.req)
                self.assertEqual((r['status'],r['video_count'],r['added_video_ids']),('prepared',len(videos),videos))
                self.assertEqual(p.saved,before)
                self.assertEqual(p.saves,0)
                restored=self.service()
                self.assertEqual(restored.status()['ticket_id'],r['ticket_id'])
                result=restored.confirm(r['ticket_id'])
                self.assertEqual(result['status'],'updated')
                self.assertEqual(p.saved['products'][PRODUCT][dst]['videos'],videos)
                self.assertEqual(p.saved['products'][PRODUCT][src],before['products'][PRODUCT][src])
                self.assertEqual((p.saved['settings'],p.saved['state']),(before['settings'],'paused'))
                self.assertEqual(restored.confirm(r['ticket_id']),result)
                self.assertEqual(p.saves,1)

    def test_edit_after_preview_cannot_be_saved(self):
        p=self.platform
        svc=self.service()
        ticket=svc.prepare(p.req)['ticket_id']
        p.draft['settings']['budget']='1000'
        self.assertEqual(svc.confirm(ticket)['status'],'review')
        self.assertEqual(p.saves,0)

    def test_uncertain_commit_on_restart_is_read_only(self):
        p=self.platform
        svc=self.service()
        ticket=svc.prepare(p.req)['ticket_id']
        p.timed_out=True
        self.assertEqual(svc.confirm(ticket)['status'],'unknown')
        other=self.service()
        self.assertEqual(other.prepare({**p.req,'plan_id':'2000000000001199'})['ticket_id'],ticket)
        self.assertEqual(other.confirm(ticket)['status'],'unknown')
        self.assertEqual(other.reconcile(ticket)['status'],'updated')
        self.assertEqual(p.saves,1)

    def test_explicit_scope_and_original_offer_required_for_open_editor(self):
        p=self.platform
        svc=self.service()
        with self.assertRaises(ValueError):
            svc.prepare({**p.req,'advertiser_id':'1888000000000000'})
        self.assertIsNone(p.draft)
        snapshot=p.read(p.req)
        checked=compare({PRODUCT:'示例'},accounts(),snapshot)
        svc.remember(checked,snapshot['captured_at'])
        p.draft=copy.deepcopy(p.saved)
        with patch.object(svc,'reader',side_effect=AssertionError('不应切换当前编辑页')):
            self.assertEqual(svc.prepare(p.req)['status'],'prepared')
        svc.remember(checked,time.time()-200)
        p.draft=None
        calls=p.scans
        svc.prepare(p.req)
        self.assertEqual(p.scans,calls+1)

    def test_reopening_preview_and_manual_save_receipt(self):
        p=self.platform
        svc=self.service()
        first=svc.prepare(p.req)
        self.assertEqual(svc.prepare(p.req),first)
        self.assertEqual(svc.reconcile(first['ticket_id'])['status'],'prepared')
        p.save('保存修改')
        self.assertEqual(svc.reconcile(first['ticket_id'])['status'],'updated')
        self.assertEqual(p.saves,1)

    def test_no_candidates_for_wrong_plan_new_target_or_bad_account(self):
        p=self.platform
        svc=self.service()
        for bad in [dict(plan_id='1870000000000008'),dict(product_id='2000000000000004681'),
                    dict(source_account_id=TWO),dict(target_account_id='unknown')]:
            with self.assertRaises(ValueError):
                svc.prepare({**p.req,**bad})
        p.saved['products'][PRODUCT][TWO]=copy.deepcopy(p.saved['products'][PRODUCT][ONE])
        with self.assertRaises(ValueError):
            svc.prepare(p.req)
        self.assertIsNone(p.draft)

    def test_spoofed_browser_proof_and_client_ids_are_discarded(self):
        from desktop import AppApi
        p=self.platform
        with tempfile.TemporaryDirectory() as temp:
            api=AppApi(data_root=Path(temp))
            api._existing_edits=self.service()
            with patch.object(api,'_workbench_access'):
                self.assertFalse(api.qianchuan_existing_plan('confirm',{'ticket_id':'invented','proof':p.req})['ok'])
                r=api.qianchuan_existing_plan('prepare',{**p.req,'video_count':0,'added_video_ids':[]})
                self.assertEqual(r['data']['added_video_ids'],VIDEOS)
                self.assertEqual(p.saves,0)

    def test_cross_plan_update_during_preview_blocks_confirm_before_save(self):
        p=self.platform
        svc=self.service()
        ticket=svc.prepare(p.req)['ticket_id']
        draft=copy.deepcopy(p.draft)
        p.cross_plan=True
        result=svc.confirm(ticket)
        self.assertEqual(result['status'],'review')
        self.assertIn('覆盖',result['message'])
        self.assertEqual(p.saves,0)
        self.assertEqual(p.draft,draft)
        self.assertNotIn(TWO,p.saved['products'][PRODUCT])

    def test_reusing_preview_and_new_candidate_rechecks_other_plans(self):
        p=self.platform
        svc=self.service()
        ticket=svc.prepare(p.req)['ticket_id']
        p.cross_plan=True
        with self.assertRaises(ValueError): svc.prepare(p.req)
        self.assertEqual(svc.status(ticket)['status'],'review')
        self.assertEqual(p.saves,0)

    def test_unknown_receipt_cannot_be_resent_when_other_plan_now_covers(self):
        p=self.platform
        svc=self.service()
        ticket=svc.prepare(p.req)['ticket_id']
        p.timed_out=True
        self.assertEqual(svc.confirm(ticket)['status'],'unknown')
        p.cross_plan=True
        snap=p.read(p.req)
        svc.remember(compare({PRODUCT:'示例'},accounts(),snap),snap['captured_at'])
        p.scans=0
        self.assertEqual(svc.prepare(p.req)['status'],'unknown')
        self.assertEqual(svc.confirm(ticket)['status'],'unknown')
        self.assertEqual((p.scans,p.saves),(0,1))

    def test_newer_query_revokes_old_ticket_and_older_positive_cannot_restore(self):
        p=self.platform
        svc=self.service()
        ticket=svc.prepare(p.req)['ticket_id']
        earlier=p.read(p.req)
        p.cross_plan=True
        later=p.read(p.req)
        # A one-handle query still supplies positive evidence for the other handle.
        latest=compare({PRODUCT:'示例'},[a for a in accounts() if a['id']==ONE],later)
        svc.remember(latest,later['captured_at'])
        svc.remember(compare({PRODUCT:'示例'},accounts(),earlier),earlier['captured_at'])
        other=self.service()
        other.independent_reader=lambda *args: (_ for _ in ()).throw(_NoSeparateList())
        result=other.confirm(ticket)
        self.assertEqual(result['status'],'review')
        self.assertEqual(p.saves,0)

    def test_single_window_recent_proof_survives_restart_expired_proof_preserves_draft(self):
        p=self.platform
        svc=self.service()
        start=time.time()
        with patch('time.time',return_value=start):
            ticket=svc.prepare(p.req)['ticket_id']
        other=self.service()
        def no_other_window(*args): raise _NoSeparateList()
        other.independent_reader=no_other_window
        draft=copy.deepcopy(p.draft)
        with patch('time.time',return_value=start+121):
            result=other.confirm(ticket)
            self.assertEqual(result['status'],'prepared')
            self.assertIn('已过期',result['message'])
            self.assertIs(result.get('save_not_attempted'),True)
            self.assertNotIn('save_not_attempted',other.status(ticket))
            self.assertEqual((p.draft,p.saves),(draft,0))
        with patch('time.time',return_value=start+125):
            snap=p.read(p.req)
            other.remember(compare({PRODUCT:'示例'},accounts(),snap),snap['captured_at'])
        with patch('time.time',return_value=start+126):
            self.assertEqual(other.confirm(ticket)['status'],'updated')
        self.assertEqual(p.saves,1)

    def test_newer_incomplete_relation_holds_preview_until_full_refresh(self):
        p=self.platform
        svc=self.service()
        ticket=svc.prepare(p.req)['ticket_id']
        draft=copy.deepcopy(p.draft)
        def incomplete(req,handle):
            snapshot=p.read(req)
            return dict(snapshot,complete=False)
        svc.independent_reader=incomplete
        held=svc.confirm(ticket)
        self.assertEqual((held['status'],held['save_not_attempted']),('prepared',True))
        self.assertEqual((p.saves,p.draft),(0,draft))
        svc.independent_reader=lambda req,handle:p.read(req)
        self.assertEqual(svc.confirm(ticket)['status'],'updated')

    def test_confirmed_save_supersedes_older_missing_relationship_snapshot(self):
        p=self.platform
        svc=self.service()
        earlier=p.read(p.req)
        ticket=svc.prepare(p.req)['ticket_id']
        self.assertEqual(svc.confirm(ticket)['status'],'updated')
        svc.remember(compare({PRODUCT:'示例'},accounts(),earlier),earlier['captured_at'])
        with svc.database() as db:
            with self.assertRaisesRegex(ValueError,'覆盖'):
                svc._current_evidence(db,p.req,time.time())

    def test_different_advertiser_does_not_revoke_current_preview(self):
        p=self.platform
        svc=self.service()
        ticket=svc.prepare(p.req)['ticket_id']
        p.cross_plan=True
        snap=p.read(p.req)
        other='1880000000000001'
        snap['advertiser_id']=other
        for plan in snap['plans']: plan['advertiser_id']=other
        svc.remember(compare({PRODUCT:'示例'},accounts(),snap),snap['captured_at'])
        self.assertEqual(svc.status(ticket)['status'],'prepared')

    def test_newer_coverage_arrives_between_final_form_read_and_save(self):
        p=self.platform
        svc=self.service()
        ticket=svc.prepare(p.req)['ticket_id']
        def on_button():
            p.cross_plan=True
            snap=p.read(p.req)
            svc.remember(compare({PRODUCT:'示例'},accounts(),snap),snap['captured_at'])
            return '保存修改'
        with patch.object(p,'save_button',side_effect=on_button):
            self.assertEqual(svc.confirm(ticket)['status'],'review')
        self.assertEqual(p.saves,0)
