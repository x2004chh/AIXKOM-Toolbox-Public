import shutil
import unittest
from pathlib import Path
from unittest.mock import patch

from test_qianchuan_web_plans import CHROME, PLAYWRIGHT, fixture
from qianchuan_web_materials import ProductMaterials, assets_from
from qianchuan_errors import ProductDraftIssue
from qianchuan_web_draft import Draft


PRODUCT='3911111111111111111'
AUTHORS=[dict(id='demo002',name='示例账号乙'),dict(id='samplealpha1',name='示例账号甲')]
NATIVE_TABS=r"""() => {
 const panel=()=>{
   const d=document.createElement('div');
   d.className='ovui-drawer ovui-drawer--right';
   d.style='position:fixed;left:100vw;top:0;width:1100px;height:830px';
   d.innerHTML='<div class="oc-drawer-header"><span class="title">添加自选素材</span></div><div class="tablist"></div>'+
     '<span class="bold">素材</span><div>已添加：0</div><p>视频 (0)</p><p>图片 (0)</p><p>图文 (0)</p>'+
     '<button>添加视频</button><p>标题</p><p>已添加：0/30</p><p>素材预览</p><p>全部商品共添加：0/3000</p>'+
     '<footer><button>取消</button><button>确定</button></footer>';
   for(const n of ['示例账号乙','示例账号甲']){
     const t=document.createElement('div');t.className='ovui-tabs__tab';
     t.innerHTML='<div class="ovui-tabs__tab-btn"><div class="row"><div class="tab-content-item"><div>'+n+'</div></div></div></div>';
     t.onclick=()=>{for(const other of d.querySelectorAll('.ovui-tabs__tab')){
       other.classList.toggle('ovui-tabs__tab--active',other===t);other.querySelector('.row').classList.toggle('tab--active',other===t);
     }};
     d.querySelector('.tablist').append(t);
   }
   d.querySelector('.ovui-tabs__tab').click();return d;
 };
 window.wrong=0;window.dismissed=0;
 const closed=panel();
 closed.querySelectorAll('button').forEach(b=>b.onclick=()=>{window.wrong++});
 document.body.append(closed);
 const other=document.createElement('div');other.setAttribute('role','dialog');
 other.innerHTML='<button>取消</button><button>确定</button>';other.style='display:block';
 other.querySelectorAll('button').forEach(b=>b.onclick=()=>{window.wrong++});document.body.append(other);
 document.querySelector('table tr').cells[1].querySelector('button').onclick=()=>{
   const current=panel();current.id='opened-material';document.body.append(current);
   current.querySelector('footer button').onclick=()=>{window.dismissed++;current.remove()};
 };
 return true
}"""


@unittest.skipUnless(PLAYWRIGHT.is_dir() and CHROME.is_file() and shutil.which('node'),'需要 Chromium 验证素材选择器。')
class NativeMaterialTests(unittest.TestCase):
    def test_same_product_reopen_waits_for_previous_owner_drawer_and_recovers_one_swallowed_click(self):
        workflow=(Path(__file__).parent/'fixtures/qianchuan_unpublished_workflow.js').read_text(encoding='utf-8')
        actors=[{'id':'first','name':'店铺0'},{'id':'second','name':'店铺1'}]
        for grace,expected in ((1.5,{'opened':2,'swallowed':0}),(.02,{'opened':2,'swallowed':1})):
            with self.subTest(exit_grace=grace),fixture('native-settings',script='qianchuan_web_draft.cjs') as page:
                page.evaluate(workflow,{'allEmpty':True})
                page.evaluate("""()=>{
                    const entry=document.querySelector('table tr').cells[1].querySelector('button'),show=entry.onclick;
                    const m=document.getElementById('fixture-material');m.classList.add('ovui-drawer');
                    let closing=false;window.openHistory={opened:0,swallowed:0};
                    entry.onclick=()=>{if(closing){window.openHistory.swallowed++;return}
                        window.openHistory.opened++;m.style='position:fixed;inset:10px';show();};
                    document.getElementById('material-cancel').onclick=()=>{
                        closing=true;m.classList.add('ovui-drawer-right-leave-from','ovui-drawer-right-leave-active');
                        m.style='position:fixed;left:100vw;top:0;width:1100px;height:830px';
                        setTimeout(()=>{closing=false;m.hidden=true;
                            m.classList.remove('ovui-drawer-right-leave-from','ovui-drawer-right-leave-active')},850);
                    };return true}""",None)
                draft=Draft(page,PRODUCT,'88888888')
                previous=draft._materials(actors[0],actors);previous._open();previous._close()
                current=draft._materials(actors[1],actors)
                with patch.object(current,'_exit_grace',grace):
                    current._open()
                self.assertEqual(current._op('account'),{'owns':True})
                self.assertEqual(page.evaluate('()=>window.openHistory',None),expected)
                self.assertEqual(page.evaluate('()=>window.writeCount+window.submissions',None),0)

    def test_failed_verified_sku_entry_skips_only_that_sku_and_foreign_dialog_still_stops(self):
        actors=[{'id':'first','name':'店铺0'},{'id':'second','name':'店铺1'}]
        for foreign in (False,True):
            with self.subTest(foreign=foreign),fixture(script='qianchuan_web_draft.cjs') as page:
                page.evaluate("""foreign=>{window.entryClicks=0;const b=document.querySelector('table tr').cells[1].querySelector('button');
                    b.onclick=()=>{window.entryClicks++;if(foreign){const d=document.createElement('div');d.setAttribute('role','dialog');
                        d.textContent='请先切换投放账户';document.body.append(d)}};return true}""",foreign)
                mat=Draft(page,PRODUCT,'88888888')._materials(actors[0],actors)
                with patch.object(mat,'_open_wait',.35):
                    with self.assertRaisesRegex(RuntimeError if foreign else ProductDraftIssue,
                                                '弹窗|其他|账号' if foreign else '本款.*素材面板'):
                        mat.videos()
                self.assertEqual(page.evaluate('()=>window.entryClicks',None),1)
                self.assertEqual(page.evaluate('()=>window.writeCount+window.submissions',None),0)

    def test_owned_offscreen_drawer_selects_exact_native_author_tab_and_cancels_only_its_footer(self):
        with fixture(script='qianchuan_web_draft.cjs') as page:
            page.evaluate(NATIVE_TABS,None)
            materials=ProductMaterials(page,PRODUCT,AUTHORS[1],AUTHORS,lambda:None)
            self.assertEqual(materials._op('status'),dict(material=False,library=False))
            materials._open()
            self.assertEqual(materials._op('account'),dict(owns=True))
            active=page.evaluate("()=>document.querySelector('#opened-material .ovui-tabs__tab--active').innerText",None)
            self.assertEqual(active,'示例账号甲')
            self.assertEqual(assets_from(materials._op('assets')),dict(videos=[],images=[],posts=[],titles=[]))
            page.evaluate("""()=>{const d=document.getElementById('opened-material');
                const extra=d.querySelector('.ovui-tabs__tab').cloneNode(true);extra.textContent='其他抖音号';
                d.querySelector('.tablist').append(extra);return true}""",None)
            self.assertIsNone(materials._op('account'))
            materials._cancel()
            self.assertEqual(page.evaluate('()=>[window.wrong,window.dismissed]',None),[0,1])
            self.assertFalse(materials._op('status')['material'])

    def test_official_empty_message_requires_settled_library_without_conflicting_records(self):
        with fixture(script='qianchuan_web_draft.cjs') as page:
            page.evaluate(NATIVE_TABS,None)
            materials=ProductMaterials(page,PRODUCT,AUTHORS[0],AUTHORS,lambda:None)
            materials._open()
            page.evaluate("""()=>{document.querySelector('#opened-material button').onclick=()=>{
                const v=document.createElement('div');v.id='video-library';v.setAttribute('role','dialog');
                v.innerHTML='<h2>我的视频</h2><input value="抖音号主页素材"><input><input placeholder="请输入抖音主页视频分享链接搜索">'+
                  '<input value="全域投放/按创建时间从近到远"><label><input type="checkbox" checked>过滤不良素材</label>'+
                  '<label><input type="checkbox">只看双佣金生效素材</label><div>暂无可选视频，可能原因：</div>'+
                  '<div>已选择 0：</div><div id="video-total">共 1 条记录</div><button>取消</button><button>确定</button>';
                document.body.append(v);
            };return true}""",None)
            self.assertTrue(materials._op('openV'))
            self.assertIsNone(materials._op('page'))
            page.evaluate("""()=>{document.getElementById('video-total').remove();
                document.getElementById('video-library').setAttribute('aria-busy','true');return true}""",None)
            self.assertIsNone(materials._op('page'))
            page.evaluate("()=>{document.getElementById('video-library').removeAttribute('aria-busy');return true}",None)
            self.assertTrue(materials._op('page')['empty'])
