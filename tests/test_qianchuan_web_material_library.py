import sys
import shutil
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from qianchuan_errors import ProductDraftIssue
from qianchuan_web_materials import ProductMaterials
from qianchuan_webview2 import SessionError
from test_qianchuan_web_plans import CHROME,PLAYWRIGHT,fixture
from qianchuan_web_draft import Draft


PID='3911111111111111111'
ACTOR={'id':'store_actor','name':'店铺账号'}
EMPTY={'empty':True,'rows':[],'total':0,'selected':0,'previous':False,'next':False,'boundProduct':True}


class Clock:
    def __init__(self):
        self.value=0

    def monotonic(self):
        return self.value

    def sleep(self,seconds):
        self.value+=seconds


class MaterialPage:
    def __init__(self):
        self.material=False
        self.library=False
        self.closes=[]
        self.advances=[]
        self.read_page=lambda: EMPTY
        self.identity=lambda: {'owned':True,'shared_error':False,'seen':8}

    def url(self):
        return 'https://example.test/create?account_id=12345'

    def evaluate(self,script,args):
        op=args['op']
        if op=='status':return {'material':self.material,'library':self.library}
        if op=='open':
            self.material=True
            return True
        if op=='account':return {'owns':True}
        if op=='assets':return {'body':['已添加：0','视频 (0)','图片 (0)','图文 (0)'],'titles':['已添加：0/30'],'links':[]}
        if op=='openV':
            self.library=True
            return True
        if op=='page':return self.read_page()
        if op=='library_status':return self.identity()
        if op=='load_more':
            self.advances.append(self.identity().get('seen'))
            return True
        if op in ('closeM','closeV'):
            self.closes.append((op,args['confirm']))
            if op=='closeV':self.library=False
            else:self.material=False
            return True
        raise AssertionError('unexpected selector action '+op)


class VideoLibraryReadTests(unittest.TestCase):
    def setUp(self):
        self.clock=Clock()
        timing=patch('qianchuan_web_materials.time',self.clock)
        timing.start()
        self.addCleanup(timing.stop)
        self.page=MaterialPage()
        self.material=ProductMaterials(self.page,PID,ACTOR,[ACTOR],lambda:None)
        self.material._page_wait=.3

    def test_progress_extends_the_wait_until_last_chunk_and_only_scrolls_once_per_loaded_length(self):
        self.page.identity=lambda:{'owned':True,'shared_error':False,'seen':8+int(self.clock.value/.24)*8}
        self.page.read_page=lambda:EMPTY if self.clock.value>=.9 else None
        result=self.material.videos()
        self.assertEqual(result['status'],'eligible_empty')
        self.assertGreater(self.clock.value,.9)
        self.assertEqual(self.page.advances,[8,16,24,32])
        self.assertTrue(all(not confirmed for op,confirmed in self.page.closes))

    def test_unsettled_owned_library_expires_after_progress_stops_and_the_next_product_can_be_read(self):
        self.page.read_page=lambda:None
        with self.assertRaisesRegex(ProductDraftIssue,'store_actor.*主页素材.*尚未提交.*分页'):
            self.material.videos(add=True)
        self.assertEqual(self.page.advances,[8])
        self.assertEqual(self.page.closes,[('closeV',False),('closeM',False)])
        self.page.read_page=lambda:EMPTY
        second=ProductMaterials(self.page,'3911111111111111112',ACTOR,[ACTOR],lambda:None)
        self.assertEqual(second.videos(add=True)['video_ids'],[])
        self.assertEqual(self.page.advances,[8])

    def test_missing_metadata_and_incomplete_pagination_are_reported_for_the_current_actor(self):
        incomplete={'text':'视频 ID：790000000001','links':[],'enabled':True,'selected':False}
        for row,reason in (({**incomplete,'text':'作品没有唯一标识'},'作品 ID'),(incomplete,'后续素材页')):
            with self.subTest(reason=reason):
                self.page.closes.clear()
                self.page.read_page=lambda:{**EMPTY,'empty':False,'total':2,'rows':[row]}
                with self.assertRaisesRegex(ProductDraftIssue,'store_actor.*尚未提交.*'+reason):
                    self.material.videos(add=True)
                self.assertEqual(self.page.advances,[])
                self.assertEqual(self.page.closes,[('closeV',False),('closeM',False)])

    def test_unconfirmed_ownership_and_shared_errors_are_never_converted_to_product_failures(self):
        self.page.read_page=lambda:None
        for state in ({'owned':False,'shared_error':False},{'owned':True},
                      {'owned':True,'shared_error':True,'message':'千川要求重新登录'}):
            with self.subTest(state=state):
                self.page.identity=lambda:state
                with self.assertRaises((ValueError,RuntimeError)) as raised:
                    self.material.videos(add=True)
                self.assertNotIsInstance(raised.exception,ProductDraftIssue)
                if state.get('message'):self.assertEqual(str(raised.exception),state['message'])
                self.assertEqual(self.page.advances,[])
                self.assertEqual(self.page.closes,[])

    def test_shared_session_permission_and_foreign_dialog_exceptions_keep_original_identity(self):
        for error in (SessionError('登录过期',code='login_required'),SessionError('无投放权限',code='permission_required'),
                      ConnectionError('网络已断开'),RuntimeError('官方出现其他弹窗')):
            with self.subTest(error=error):
                def fail():
                    raise error
                self.page.read_page=fail
                with self.assertRaises(type(error)) as raised:self.material.videos()
                self.assertIs(raised.exception,error)
                self.assertEqual(self.page.advances,[])
                self.assertEqual(self.page.closes,[])


@unittest.skipUnless(CHROME.is_file() and PLAYWRIGHT.is_dir() and shutil.which('node'),'需要本地 Chromium。')
class OwnedPickerBrowserTests(unittest.TestCase):
    def test_identified_picker_cancels_only_unreadable_sku_while_network_error_stops_without_clicks(self):
        workflow=(Path(__file__).parent/'fixtures/qianchuan_unpublished_workflow.js').read_text(encoding='utf-8')
        authors=[dict(id='first',name='店铺0'),dict(id='second',name='店铺1')]
        for fault in ('missing-metadata','unsettled','network'):
            with self.subTest(fault=fault),fixture('native-settings',script='qianchuan_web_draft.cjs') as page:
                page.evaluate(workflow,{})
                page.evaluate("""fault=>{
                    const byId=id=>document.getElementById(id),entry=byId('open-videos'),open=entry.onclick;
                    window.libraryCancelled=0;
                    byId('video-cancel').addEventListener('click',()=>window.libraryCancelled++);
                    entry.onclick=()=>{open();if(fault==='missing-metadata')byId('video-card').querySelectorAll('p')[1].textContent='商品信息尚未返回';
                        if(fault==='unsettled')byId('video-total').textContent='正在同步素材';
                        if(fault==='network')byId('video-total').textContent='网络异常。';};
                    return true}""",fault)
                material=Draft(page,PID,'88888888')._materials(authors[0],authors)
                with patch.object(material,'_page_wait',.35):
                    if fault=='network':
                        with self.assertRaisesRegex(RuntimeError,'网络|服务'):material.videos(add=True)
                    else:
                        with self.assertRaisesRegex(ProductDraftIssue,'first.*尚未提交'):material.videos(add=True)
                self.assertEqual(page.evaluate('()=>window.libraryCancelled',None),0 if fault=='network' else 1)
                self.assertEqual(page.evaluate('()=>window.writeCount+window.submissions',None),0)
