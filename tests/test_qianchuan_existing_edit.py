import copy
import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from qianchuan_existing_edit import ExistingEditor, _changes, _edit_url, _editor_labels, _identity, _NativeEditor
from types import SimpleNamespace


P='2000000000000002738'
OTHER='2000000000000004012'
V='2000000000000004801'
W='2000000000000004902'
X='2000000000000005003'
SRC='demo002'
DST='samplealpha1'
REQ=dict(advertiser_id='2000000000000857',plan_id='2000000000001273',product_id=P,
         source_account_id=SRC,target_account_id=DST)


def assets(*videos):
    return dict(videos=sorted(videos),images=[],posts=[],titles=[])


def state():
    return dict(state='paused',settings=dict(budget='300',roi='12.06',timing='range',
        dates=['2026-11-01','2026-12-15'],switches={'联盟合作达人自动投':True,'含达人佣金出价':False},
        plan_name='例衣',sections={'素材创意':['智能优选素材'],'增值权益':['智能优惠券']}),
        products={P:{SRC:dict(videos=[X],images=['1234567'],posts=['2234567'],titles=['原有标题'])},
                  OTHER:{SRC:assets(X),DST:assets(W)}})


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


class Workbench:
    def __init__(self):
        self.persistent=state()
        self.draft=None
        self.form_id=[10,20,30]
        self.library=[V,W]
        self.calls=[]
        self.saved=0
        self.dirty=False
        self.auto_change=False
        self.lost_response=False
        self.stays_open=False

    def open(self,ident,mode):
        if ident!=REQ:
            raise ValueError('计划身份不一致')
        self.calls.append(mode)
        if mode=='current' and self.draft is None:
            raise ValueError('未打开原编辑页')
        if mode=='fresh_read' and self.draft is not None:
            raise ValueError('原编辑仍打开')
        if self.draft is None:
            self.draft=copy.deepcopy(self.persistent)
        return self
    def _main(self,pid):
        return object() if pid in self.draft['products'] else None
    def clean_origin(self): return not self.dirty
    def signature(self): return list(self.form_id)
    def snapshot(self): return copy.deepcopy(self.draft)
    def append_author(self,pid,target,previous):
        actors=self.draft['products'][pid]
        if set(actors)!=previous or target in actors: raise ValueError('名单变化')
        actors[target]=assets()
        if self.auto_change: self.draft['settings']['roi']='11'
    def target_library(self,pid,target): return list(self.library)
    def append_videos(self,pid,target,available,expected):
        assert pid==P and target==DST
        self.draft['products'][pid][target]['videos']=sorted(set(
            self.draft['products'][pid][target]['videos']).union(available))
    def save_button(self): return 'save-existing-only'
    def save(self,control):
        if control!='save-existing-only': raise ValueError()
        self.calls.append('save')
        self.saved+=1
        self.persistent=copy.deepcopy(self.draft)
        if not self.stays_open: self.draft=None
        if self.lost_response: raise OSError('submit response lost')


class ExistingEditTests(unittest.TestCase):
    def setUp(self):
        self.work=Workbench()
        self.ui=ExistingEditor(self.work.open)
    def proof(self): return json.loads(json.dumps(self.ui.prepare(REQ),ensure_ascii=False))
    def test_route_requires_official_edit_or_identified_drawer_and_matching_ids(self):
        url='https://qianchuan.jinritemai.com/edit-ad/overall-product?aavid='+REQ['advertiser_id']+'&adId='+REQ['plan_id']
        self.assertTrue(_edit_url(url,REQ))
        self.assertTrue(_edit_url(url.replace('/edit-ad/overall-product','/overall-prom'),REQ))
        self.assertTrue(_edit_url(url.replace('edit-ad','create-ad'),REQ))
        for bad in [url.replace('edit-ad','create-ad')+'&copyId=100',url+'&mode=clone',url+'&draft_id=123',
                    url.replace('qianchuan.jinritemai.com','example.com'),
                    url.replace('&adId=','&adIdu='),url+'&ad_id=9',url.replace('https:','http:'),
                    url+'#?aavid='+REQ['advertiser_id']]:
            self.assertFalse(_edit_url(bad,REQ))
        for invalid in [dict(REQ,source_account_id=DST),dict(REQ,plan_id='abc'),dict(REQ,target_account_id='x y')]:
            with self.assertRaises(ValueError): _identity(invalid)
    def test_shared_edit_route_requires_edit_title_bound_full_plan_and_only_edit_save(self):
        pid=REQ['plan_id']
        self.assertTrue(_editor_labels('商品乘方',['编辑商品乘方计划','计划 ID：',pid],['保存修改'],pid))
        for title,words,btns in [('商品乘方',['计划ID：'+pid],['保存修改']),
                                 ('编辑商品乘方计划',['ID：'+pid],['保存修改']),
                                 ('编辑商品乘方计划',['计划ID：'+pid],['发布计划','保存修改']),
                                 ('编辑商品乘方计划',['计划ID：'+pid,'恢复上次草稿'],['保存修改']),
                                 ('编辑商品乘方计划',['计划ID：'+pid,'计划ID：123456'],['保存修改'])]:
            self.assertFalse(_editor_labels(title,words,btns,pid))
    def test_row_not_on_page_uses_official_plan_id_search_only(self):
        ui=_NativeEditor.__new__(_NativeEditor)
        ui.ident=REQ
        queried=[]
        field=object()
        listing=SimpleNamespace(doc=object(),_search_field=lambda:field,_value=lambda f:'原条件',
                                _row=lambda:'精确计划行',
                                _nodes=lambda doc,kind,n:[object()] if queried and n=='ID：'+REQ['plan_id'] else [])
        listing._search=lambda f,s:not queried.append(s)
        self.assertEqual(ui._listed_row(listing),'精确计划行')
        self.assertEqual(queried,[REQ['plan_id']])
        self.assertEqual(listing.search_before,'原条件')
    def test_prepare_checks_only_plan_and_does_not_save_or_pause(self):
        original=copy.deepcopy(self.work.persistent)
        self.assertFalse(self.ui.has_open_editor(REQ))
        p=self.proof()
        self.assertTrue(self.ui.has_open_editor(REQ))
        self.assertTrue(p['ready'])
        self.assertFalse(p['already_present'])
        self.assertEqual(p['added_video_ids'],[V,W])
        self.assertEqual(self.work.saved,0)
        self.assertEqual(original,self.work.persistent)
        self.assertEqual(p['after']['state'],'paused')
        self.assertEqual(p['after']['settings'],original['settings'])
        for key in [OTHER]: self.assertEqual(p['after']['products'][key],original['products'][key])
        self.assertEqual(p['after']['products'][P][SRC],original['products'][P][SRC])
        self.assertEqual(p['after']['products'][P][DST],assets(V,W))
    def test_zero_video_can_add_author_to_active_plan_without_pausing(self):
        self.work.persistent['state']='active'
        self.work.library=[]
        p=self.proof()
        self.assertTrue(p['ready'])
        self.assertEqual((p['added_video_ids'],p['video_count']),([],0))
        r=self.ui.confirm(REQ,p,lambda:self.work.calls.append('persist_intent'))
        self.assertTrue(r['confirmed'])
        self.assertEqual(self.work.calls[-4:],['current','persist_intent','save','fresh_read'])
        self.assertEqual(self.work.persistent['state'],'active')
        self.assertIn(DST,self.work.persistent['products'][P])
    def test_already_selected_author_adds_only_missing_not_stale_originals(self):
        self.work.persistent['products'][P][DST]=assets(V,X)
        p=self.proof()
        self.assertTrue(p['ready'])
        self.assertTrue(p['already_present'])
        self.assertEqual(p['added_video_ids'],[W])
        self.assertEqual(p['after']['products'][P][DST],assets(V,W,X))
    def test_no_changes_has_no_save(self):
        self.work.persistent['products'][P][DST]=assets(V,W)
        p=self.proof()
        self.assertFalse(p['ready'])
        self.assertTrue(p['no_changes'])
        self.work.draft=None
        r=self.ui.confirm(REQ,p,lambda:self.fail('不能保存无变化请求'))
        self.assertEqual(r['status'],'already_present')
        self.assertEqual(self.work.saved,0)
    def test_dirty_unknown_scope_or_side_effects_never_reach_save(self):
        self.work.dirty=True
        self.assertFalse(self.proof()['ready'])
        self.work.dirty=False
        self.work.auto_change=True
        self.assertFalse(self.proof()['ready'])
        self.assertEqual(self.work.saved,0)
        self.assertEqual(self.work.persistent['settings']['roi'],'12.06')
        self.work.draft=None
        self.work.persistent['state']='deleted'
        self.assertFalse(self.proof()['ready'])
    def test_changed_budget_authors_or_form_binding_blocks_before_intent(self):
        for change in ['budget','other_product','library','signature']:
            with self.subTest(change=change):
                self.setUp()
                p=self.proof()
                if change=='budget': self.work.draft['settings']['budget']='301'
                if change=='other_product': self.work.draft['products'][OTHER][DST]['videos']=[]
                if change=='library': self.work.library=[X]
                if change=='signature': self.work.form_id=[10,20,31]
                r=self.ui.confirm(REQ,p,lambda:self.fail('不应该标记发送'))
                self.assertEqual(r['status'],'changed')
                self.assertFalse(r['confirmed'])
                self.assertEqual(self.work.saved,0)
    def test_reject_foreign_request_and_forged_deltas(self):
        p=self.proof()
        r=self.ui.confirm(dict(REQ,advertiser_id='12345678'),p,lambda:self.fail())
        self.assertFalse(r['confirmed'])
        p['after']['settings']['roi']='2'
        self.assertFalse(self.ui.confirm(REQ,p,lambda:self.fail())['confirmed'])
        self.assertEqual(self.work.saved,0)
    def test_confirm_never_opens_new_editor_after_loss(self):
        p=self.proof()
        self.work.draft=None
        r=self.ui.confirm(REQ,p,lambda:self.fail())
        self.assertFalse(r['confirmed'])
        self.assertEqual(self.work.calls[-1],'current')
    def test_same_preview_checks_instance_and_identity_without_opening_or_reading_assets(self):
        p=self.proof()
        self.work.snapshot=lambda:self.fail('不应重复遍历已选素材')
        self.assertTrue(self.ui.is_same_preview(REQ,p))
        self.assertFalse(self.ui.is_same_preview(dict(REQ,target_account_id='other'),p))
        self.work.form_id=[1,2,3]
        self.assertFalse(self.ui.is_same_preview(REQ,p))
        self.work.draft=None
        self.assertFalse(self.ui.is_same_preview(REQ,p))
        self.assertIsNone(self.work.draft)
    def test_persistence_failure_does_not_attempt_save(self):
        p=self.proof()
        def fail(): raise OSError('模拟本地标记失败')
        with self.assertRaises(OSError): self.ui.confirm(REQ,p,fail)
        self.assertEqual(self.work.saved,0)
    def test_lost_response_recovery_only_reads_persisted_data(self):
        p=self.proof()
        self.work.lost_response=True
        r=self.ui.confirm(REQ,p,lambda:None)
        self.assertEqual((r['status'],self.work.saved),('review',1))
        self.assertTrue(self.ui.inspect_saved(REQ,p)['confirmed'])
        self.assertEqual(self.work.saved,1)
    def test_stale_open_draft_never_confirms_success(self):
        p=self.proof()
        self.assertFalse(self.ui.inspect_saved(REQ,p)['confirmed'])
        self.work.stays_open=True
        self.assertEqual(self.ui.confirm(REQ,p,lambda:None)['status'],'review')
        self.work.draft=None
        self.work.persistent['products'][P][DST]['videos']=[V,X]
        self.assertFalse(self.ui.inspect_saved(REQ,p)['confirmed'])
        self.assertEqual(self.work.saved,1)
    def test_duplicate_and_over_limit_old_plus_new_are_not_ready(self):
        self.work.library=[V,V]
        self.assertFalse(self.proof()['ready'])
        before=state()
        before['products'][P][DST]=assets(*[str(5000000+i) for i in range(500)])
        with self.assertRaises(ValueError): _changes(before,REQ,[V])


if __name__=='__main__':
    unittest.main()

