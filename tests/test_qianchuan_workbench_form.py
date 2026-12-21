import sys
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1] / 'source'))
from qianchuan_workbench_form import (DraftWindow, _account_row, _creator_authorization_scope, _fresh_page, _setting,
                                      _validate_accounts, _wanted, prepare_draft)
from qianchuan_workbench_video import NativeVideoPicker, ids_in, read_all, row_info


PID = '2000000000000004012'
BASE = 'https://qianchuan.jinritemai.com'
URL = BASE + '/create-ad/overall-product?aavid=2000000000000857'
SHOP = dict(id='demo002',name='示例账号乙',eligible=True,mall=True,selected=False)
PARTNER = dict(id='samplealpha1',name='示例账号甲',eligible=True,mall=False,selected=False)
BAD = dict(id='samplebeta3',name='示例账号丙',eligible=False,mall=False,selected=False)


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


class Fixture(DraftWindow):
    def __init__(self, results=None):
        self.results = results
        self.owner = '2000000000000857'
        self.kind = 'accounts'
        self.checks = []
        self.creator_scope='unknown'
        self.confirmed = False
        self.data = {'budget':'150','roi':'5.20','plan_name':'草稿校验'}
    def _guard(self): pass
    def _main(self,pid):
        if pid != PID: raise ValueError('商品不一致')
        return object()
    def _account_picker(self,pid):
        self._main(pid)
        return [(dict(r), object()) for r in [SHOP,PARTNER,BAD]],True
    def _select_accounts(self,pid,ids):
        entries,complete = self._account_picker(pid)
        return _validate_accounts([r for r,e in entries],ids)
    def _toggle(self,key,wanted): self.checks.append((key,wanted))
    def _fields(self,*args): return self.data
    def _read_fields(self): return dict(self.data)
    def _settings(self):
        switches=dict(self.checks)
        return {'auto_budget':False,'auto_accounts':switches.get('联盟合作达人自动投',False),
                'auto_authorization_scope':self.creator_scope,'smart_assets_required':True,
                'timing':'long','commission':switches.get('含达人佣金出价',False)}
    def _videos(self,pid,authors,add,inspect):
        self.inspect = inspect
        return self.results if self.results is not None else [
            dict(account_id=a['id'],count=0 if inspect else None,added=0,status='eligible_empty' if inspect else 'not_requested')
            for a in authors]
    def _confirm_authors(self,pid,ids): return True
    def _total_materials(self,pid): return 0
    def _words(self): return ['选择要投放的商品']


def payload(**values):
    options = dict(phase='apply',product_id=PID,account_ids=[SHOP['id']],budget=150,
                   roi=5.2,plan_name='草稿校验',include_videos=True)
    options.update(values)
    return options


class GuardTests(unittest.TestCase):
    def test_exact_new_product_route_only(self):
        self.assertTrue(_fresh_page(URL))
        for url in [BASE+'/create',BASE+'/create-ad/overall',BASE+'/overall-prom',
                    URL+'&ad_id=10', URL+'&aavid=11', URL+'#detail',URL.replace('https:','http:'),
                    URL.replace('qianchuan.jinritemai.com','qianchuan.jinritemai.com.example.org'),
                    URL.replace('aavid=2000000000000857','aavid='),'']:
            with self.subTest(url=url): self.assertFalse(_fresh_page(url))
    def test_settings_are_validated(self):
        for val in [0,'NaN',float('inf'),'2.001','-5',True,'1e7']:
            with self.assertRaises(ValueError): _setting(val,'预算')
        self.assertEqual(_setting('100.00','预算'),'100.00')
    def test_phase_and_handle_validation(self):
        with self.assertRaises(ValueError): prepare_draft({'phase':'publish','product_id':PID})
        for ids in [[],[None],['foo','foo'],'abc',['x y'],['x']*31]:
            with self.assertRaises(ValueError): _wanted(ids)
    def test_actual_account_cells(self):
        a = _account_row(['示例账号乙','ID: demo002','自运营','联盟合作','授权生效','可投商城'],False,True)
        self.assertEqual(a,SHOP)
        self.assertFalse(_account_row(['A','ID: abc','无权限','可申请'],False,True)['eligible'])
        self.assertFalse(_account_row(['A','ID: abc','授权生效'],False,False)['eligible'])
        self.assertIsNone(_account_row(['ID: abc'],False,True))
        self.assertIsNone(_account_row(['A','ID: abc','ID: def'],False,True))
    def test_author_ids_and_mall_verified_together(self):
        rows=[SHOP,PARTNER,BAD]
        self.assertEqual(_validate_accounts(rows,[SHOP['id'],PARTNER['id']]),[SHOP,PARTNER])
        self.assertEqual(_validate_accounts(rows,[PARTNER['id']]),[PARTNER])
        for ids in [[SHOP['id'],BAD['id']],['missing']]:
            with self.assertRaises(ValueError): _validate_accounts(rows,ids)

    def test_only_requested_unique_accounts_need_active_authorization_in_a_complete_picker(self):
        extra=dict(id='unselected',eligible=None,reason='托管仅在投放时生效。')
        roster=[SHOP,PARTNER,extra]
        self.assertEqual(_validate_accounts(roster,[SHOP['id'],PARTNER['id']]),[SHOP,PARTNER])
        with self.assertRaisesRegex(ValueError,'unselected.*托管'):
            _validate_accounts(roster,[SHOP['id'],'unselected'])
        with self.assertRaisesRegex(ValueError,'不唯一'):
            _validate_accounts([*roster,dict(SHOP)],[SHOP['id']])
        self.assertEqual(_validate_accounts([*roster,dict(SHOP)],[PARTNER['id']]),[PARTNER])


class StageTests(unittest.TestCase):
    def test_accounts_stage_has_partiality_and_no_apply(self):
        f=Fixture()
        r=f.run({},PID,'accounts')
        self.assertEqual((r['stage'],r['staged'],r['accounts_complete']),('accounts',False,True))
        self.assertEqual(len(r['accounts']),3)
        self.assertEqual(f.checks,[])
    def test_empty_homepage_material_does_not_publish_or_pause(self):
        f=Fixture()
        r=f.run(payload(),PID,'apply')
        self.assertTrue(r['staged'])
        self.assertEqual(r['video_results'],[dict(account_id=SHOP['id'],count=0,added=0,status='eligible_empty')])
        self.assertEqual(r['budget'],'150')
        self.assertEqual(r['roi'],'5.20')
        self.assertEqual(r['author_ids'],[SHOP['id']])
        self.assertIn(('联盟合作达人自动投',False),f.checks)
    def test_pause_only_reads_and_no_added_material(self):
        f=Fixture()
        r=f.run(payload(include_videos=False,pause_when_empty=True),PID,'apply')
        self.assertTrue(f.inspect)
        self.assertTrue(r['all_videos_verified'])
        self.assertFalse(r['include_videos'])
        r=f.run(payload(include_videos=False,pause_when_empty=False),PID,'apply')
        self.assertFalse(f.inspect)
        self.assertFalse(r['all_videos_verified'])
        self.assertTrue(r['staged'])
    def test_partner_only_can_prepare_without_adding_another_account(self):
        f=Fixture()
        r=f.run(payload(account_ids=[PARTNER['id']]),PID,'apply')
        self.assertTrue(r['staged'])
        self.assertEqual(r['author_ids'],[PARTNER['id']])
        self.assertEqual(r['mall_badged_author_ids'],[])
    def test_explicit_alliance_is_independent_of_commission(self):
        f=Fixture()
        f.creator_scope='existing_only'
        req=payload(auto_accounts=True,commission=False)
        r=f.run(req,PID,'apply')
        self.assertTrue(r['staged'])
        self.assertTrue(r['settings']['auto_accounts'])
        self.assertFalse(r['settings']['commission'])
        f.doc=object()
        button=SimpleNamespace(CurrentIsEnabled=True)
        f._nodes=lambda doc,k,n:[button]
        self.assertIs(f.observe_publish_ready(PID,req,r),button)
        with self.assertRaises(ValueError): f.observe_publish_ready(PID,dict(req,auto_accounts=False),r)
        f=Fixture()
        r=f.run(payload(auto_accounts='true',commission=True),PID,'apply')
        self.assertFalse(r['settings']['auto_accounts'])
        self.assertTrue(r['settings']['commission'])
    def test_requested_alliance_will_not_apply_for_new_authorization(self):
        actual=['系统根据商品自动拉取联盟挂车达人投放(未授权则向达人发起托管授权)，无需手动选择抖音号','自动申请托管授权并拉取']
        self.assertEqual(_creator_authorization_scope(actual),'may_request')
        self.assertEqual(_creator_authorization_scope([]),'unknown')
        self.assertEqual(_creator_authorization_scope(['仅拉取已授权达人','不会自动申请授权']),'existing_only')
        for scope in ['may_request','unknown']:
            f=Fixture()
            f.creator_scope=scope
            r=f.run(payload(auto_accounts=True),PID,'apply')
            self.assertEqual((r['stage'],r['staged']),('manual',False))
            self.assertNotIn(('联盟合作达人自动投',True),f.checks)
    def test_alliance_expanded_empty_scope_cannot_register_pause(self):
        f=Fixture()
        f.creator_scope='existing_only'
        req=payload(auto_accounts=True,pause_when_empty=True)
        r=f.run(req,PID,'apply')
        self.assertEqual(r['stage'],'manual')
        self.assertFalse(r['staged'])
        self.assertFalse(r['all_videos_verified'])
        with self.assertRaisesRegex(ValueError,'扩展账号'):
            f.observe_publish_ready(PID,req,dict(r,staged=True))
    def test_unknown_lost_id_or_mismatch_not_ready(self):
        f=Fixture([dict(account_id=SHOP['id'],count=None,added=None,status='unchecked',message='待核')])
        r=f.run(payload(),PID,'apply')
        self.assertFalse(r['staged'])
        self.assertEqual((r['stage'],r['message']),('manual','待核'))
        f=Fixture()
        f.data['roi']='4.63'
        self.assertFalse(f.run(payload(),PID,'apply')['roi_verified'])
        f.data['roi']='5.20'
        f.owner=''
        self.assertFalse(f.run(payload(),PID,'apply')['staged'])
    def test_wrong_name_never_enables_receipt(self):
        f=Fixture()
        self.assertFalse(f.run(payload(plan_name='其他草稿'),PID,'apply')['staged'])
        with self.assertRaises(ValueError): f.run(payload(plan_name='a'*51),PID,'apply')
    def test_wrong_expected_advertiser_rejected_before_selection(self):
        f=Fixture()
        with self.assertRaisesRegex(ValueError,'预期账户'):
            f.run(payload(expected_account_id='111111'),PID,'accounts')
        self.assertEqual(f.checks,[])
    def test_ready_rechecks_fields_switches_and_video_without_invoking(self):
        f=Fixture()
        req=payload()
        proof=f.run(req,PID,'apply')
        button=SimpleNamespace(CurrentIsEnabled=True)
        f.doc=object()
        f._nodes=lambda doc,kind,name: [button] if (kind,name)==('Button','发布计划') else []
        self.assertIs(f.observe_publish_ready(PID,req,proof),button)
        with self.assertRaises(ValueError): f.observe_publish_ready(PID,dict(req,commission=True),proof)
        with self.assertRaises(ValueError): f.observe_publish_ready(PID,dict(req,budget=151),proof)
        f.results=[{'account_id':SHOP['id'],'count':None,'added':None,'status':'unchecked'}]
        with self.assertRaises(ValueError): f.observe_publish_ready(PID,req,proof)
    def test_multiple_material_records_and_indeterminate_limits_block(self):
        f=Fixture()
        req=payload()
        proof=f.run(req,PID,'apply')
        with self.assertRaises(ValueError): f.observe_publish_ready(PID,req,dict(proof,video_results=[]))
        with self.assertRaises(ValueError): f.observe_publish_ready(PID,req,dict(proof,all_videos_verified=False))
        f._total_materials=lambda pid:1
        self.assertFalse(f.run(req,PID,'apply')['staged'])
    def test_explicit_empty_requires_stable_correct_source_and_current_account(self):
        class Probe(DraftWindow):
            def __init__(self): self.actions=[]; self._active_verified=True
            def _video_scope(self): return True
            def _words(self): return ['暂无可选视频，可能原因：','已选择 0：']
            def _pick_button(self,name,prefix): self.actions.append((name,prefix))
        f=Probe()
        with patch('qianchuan_workbench_form.time.sleep'):
            self.assertEqual(f._video_probe(SHOP,True)['count'],0)
        self.assertEqual(f.actions,[('取消','已选择 0：')])
        f._video_scope=lambda:False
        with self.assertRaises(ValueError): f._video_probe(SHOP,False)


class Picker:
    def __init__(self,pages,total=None):
        self.pages=pages
        self.index=0
        self.total=sum(map(len,pages)) if total is None else total
        self.selected=set()
    def sample(self):
        return dict(total=self.total,previous=self.index>0,next=self.index+1<len(self.pages),
                    rows=[(v,match,enabled,v in self.selected) for v,match,enabled in self.pages[self.index]])
    def move(self,label,before):
        self.index+=1 if label=='下一页' else -1
    def choose(self,vid,expected):
        self.selected.add(vid)


class Panel(DraftWindow):
    """Model the two nested confirmations separately from an actual campaign."""
    def __init__(self,available,lose_on_commit=False):
        self.available=available
        self.draft={a:[] for a in available}
        self.lose_on_commit=lose_on_commit
        self.actions=[]
    def _material_account(self,pid,author,authors,library=True):
        self.active=author['id']
        self.overlay=list(self.draft[self.active])
        self.actions.append(('open_library' if library else 'reopen_parent',self.active))
        return list(self.overlay)
    def _video_probe(self,info,add,expected=None):
        ids=self.available[info['id']]
        if expected is not None and ids!=expected:
            raise ValueError('名单变化')
        if add:
            self.overlay=list(ids)
            self.actions.append(('confirm_child',self.active))
        return dict(account_id=info['id'],count=len(ids),added=0,video_ids=list(ids),
                    status='matched' if ids else 'eligible_empty')
    def _material_ids(self):
        return list(self.overlay)
    def _exit_materials(self,confirm=False):
        if confirm:
            self.draft[self.active]=[] if self.lose_on_commit else list(self.overlay)
        self.actions.append(('confirm_parent' if confirm else 'cancel_parent',self.active))
    def _cancel_materials(self):
        self.actions.append(('rollback',self.active))


class VideoTests(unittest.TestCase):
    one='2000000000000004801'
    two='2000000000000004902'
    three='2000000000000005003'

    def test_explicit_id_and_scope_required(self):
        author=SHOP['id']
        text=f'作品 ID：{self.one} 商品ID：{PID} 抖音号：{author}'
        self.assertEqual(row_info(text,[],PID,author,False,False),(self.one,True))
        self.assertEqual(row_info(text,[],'123456',author,False,False),(self.one,False))
        self.assertEqual(row_info('标题',[f'https://www.douyin.com/video/{self.two}'],PID,author,True,True),(self.two,True))
        for desc in ['仅有标题','视频ID：'+self.one,'商品ID：'+PID+' 抖音号：'+author]:
            with self.assertRaises(ValueError): row_info(desc,[],PID,author,False,False)
        with self.assertRaises(ValueError): row_info(text,[],PID,PARTNER['id'],True,True)
        self.assertFalse(ids_in('视频ID：75606520…',['https://example.org/video/'+self.one]))
        self.assertFalse(ids_in('视频标题：这款的作品 ID：'+self.one))
        with self.assertRaises(ValueError): row_info(text,[f'https://www.douyin.com/video/{self.two}'],PID,author,False,False)

    def test_all_pages_rewound_and_every_selected_id_rechecked(self):
        pick=Picker([[(self.one,True,True),(self.three,False,True)],[(self.two,True,True)]])
        result=read_all(pick)
        self.assertEqual(result,[self.one,self.two])
        self.assertEqual((pick.index,pick.selected),(0,set()))
        self.assertEqual(read_all(pick,result,choose=True),result)
        self.assertEqual((pick.index,pick.selected),(0,set(result)))
        pick.pages[1]=[(self.three,True,True)]
        with self.assertRaises(ValueError): read_all(pick,result)

    def test_pagination_missing_duplicate_and_lost_identity(self):
        for p in [Picker([[(self.one,True,True)]],total=2),Picker([[(self.one,True,True)],[(self.one,True,True)]]),
                  Picker([[]],total=1)]:
            with self.assertRaises(ValueError): read_all(p)
        p=Picker([[(self.one,True,True)]])
        with self.assertRaises(ValueError): read_all(p,[self.two],choose=True)
        self.assertEqual(p.selected,set())

    def test_native_toggle_rechecks_the_same_id_after_input(self):
        state=SimpleNamespace(CurrentToggleState=0)
        class Form:
            def _pattern(self,node,kind): return state
        p=NativeVideoPicker(Form(),PID,SHOP['id'],True)
        changes=[]
        def page():
            v=self.one if not changes else self.two
            return 1,{v:(True,True,False,object())},{}
        p._page=page
        state.Toggle=lambda:changes.append(1)
        with self.assertRaisesRegex(ValueError,'身份'): p.choose(self.one,(self.one,))

    def test_native_row_resolves_exact_checkbox_metadata_and_total(self):
        kind=SimpleNamespace(UIA_CheckBoxControlTypeId=2,UIA_TextControlTypeId=20,
                             UIA_ButtonControlTypeId=0,UIA_ListItemControlTypeId=7,
                             UIA_DocumentControlTypeId=30)
        row=SimpleNamespace(CurrentName='',CurrentControlType=25)
        cb=SimpleNamespace(CurrentIsEnabled=True)
        toggle=SimpleNamespace(CurrentToggleState=0)
        toggle.Toggle=lambda:setattr(toggle,'CurrentToggleState',1)
        parent=SimpleNamespace(CurrentControlType=30)
        walker=SimpleNamespace(GetParentElement=lambda n:row if n is cb else parent)
        metadata=[f'作品 ID：{self.one}',f'商品ID：{PID}','抖音号：'+SHOP['id']]
        form=SimpleNamespace(u=kind,api=SimpleNamespace(RawViewWalker=walker,CompareElements=lambda a,b:a is b))
        form._guard=lambda:None
        form._main=lambda pid:row
        form._video_scope=lambda:True
        form._after=lambda text:[(2,'',cb),(20,'共 1 条记录',None),(20,'已选择 0：',None)]
        form._nodes=lambda el,k:[cb] if k=='CheckBox' and el is row else []
        form._names=lambda el,k:metadata if k=='Text' else []
        form._pattern=lambda el,k:toggle
        pick=NativeVideoPicker(form,PID,SHOP['id'],False)
        self.assertEqual(read_all(pick),[self.one])
        self.assertEqual(read_all(pick,[self.one],choose=True),[self.one])
        metadata.pop()
        with self.assertRaises(ValueError): read_all(pick)

    def test_mixed_two_accounts_confirm_positive_then_reopen(self):
        panel=Panel({SHOP['id']:[self.one,self.two],PARTNER['id']:[]})
        rows=panel._videos(PID,[SHOP,PARTNER],True,True)
        self.assertEqual([(r['count'],r['added'],r['selected_ids']) for r in rows],[(2,2,[self.one,self.two]),(0,0,[])])
        self.assertIn(('reopen_parent',SHOP['id']),panel.actions)
        self.assertNotIn(('confirm_parent',PARTNER['id']),panel.actions)
        self.assertEqual(panel.draft[SHOP['id']],[self.one,self.two])
        latest=panel._videos(PID,[SHOP,PARTNER],False,True)
        self.assertEqual(latest[0]['selected_ids'],[self.one,self.two])
        again=panel._videos(PID,[SHOP,PARTNER],True,True)
        self.assertEqual(again[0]['added'],2)
        self.assertEqual(panel.actions.count(('confirm_parent',SHOP['id'])),1)

    def test_capacity_and_duplicate_across_handles_stop_before_write(self):
        panel=Panel({SHOP['id']:[str(1000000+i) for i in range(501)]})
        self.assertIsNone(panel._videos(PID,[SHOP],True,True)[0]['count'])
        self.assertNotIn(('confirm_parent',SHOP['id']),panel.actions)
        panel=Panel({SHOP['id']:[self.one],PARTNER['id']:[self.one]})
        self.assertIsNone(panel._videos(PID,[SHOP,PARTNER],True,True)[1]['count'])
        self.assertEqual(panel.draft,{SHOP['id']:[],PARTNER['id']:[]})
        authors=[dict(id='a'+str(i)) for i in range(7)]
        panel=Panel({a['id']:[str(1000000+i*500+j) for j in range(500)] for i,a in enumerate(authors)})
        self.assertIsNone(panel._videos(PID,authors,True,True)[-1]['count'])
        self.assertFalse(any(action=='confirm_parent' for action,_ in panel.actions))

    def test_cancel_child_and_parent_on_lost_ids_or_parent_readback(self):
        panel=Panel({SHOP['id']:[self.one]})
        panel._material_ids=lambda:[self.two]
        row=panel._videos(PID,[SHOP],True,True)[0]
        self.assertIsNone(row['added'])
        self.assertEqual(panel.draft[SHOP['id']],[])
        self.assertIn(('rollback',SHOP['id']),panel.actions)
        panel=Panel({SHOP['id']:[self.one]},lose_on_commit=True)
        row=panel._videos(PID,[SHOP],True,True)[0]
        self.assertIsNone(row['added'])
        self.assertIn(('reopen_parent',SHOP['id']),panel.actions)

    def test_positive_checked_count_only_never_unlocks_publish(self):
        f=Fixture()
        prior=dict(account_id=SHOP['id'],count=1,added=1,video_ids=[self.one],selected_ids=[self.one],status='added')
        f.results=[prior]
        f._total_materials=lambda pid:1
        proof=f.run(payload(),PID,'apply')
        f.doc=object()
        b=SimpleNamespace(CurrentIsEnabled=True)
        f._nodes=lambda doc,kind,name:[b]
        self.assertIs(f.observe_publish_ready(PID,payload(),proof),b)
        f.results=[dict(prior,video_ids=[self.two],selected_ids=[self.two])]
        with self.assertRaises(ValueError): f.observe_publish_ready(PID,payload(),proof)
        f.results=[dict(account_id=SHOP['id'],count=1,added=1)]
        with self.assertRaises(ValueError): f.observe_publish_ready(PID,payload(),proof)


if __name__ == '__main__':
    unittest.main()

