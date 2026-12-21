import os
import sys
import tempfile
import threading
import unittest
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from qianchuan_dedicated import QC,PLANS
from qianchuan_web_materials import assets_from
from qianchuan_web_repair import DOMEditor, existing_editor
from qianchuan_webview2 import WebViewHost

ACCOUNT='1234567890'
PLAN='2234567890'
PID='3234567890'
VID='4234567890'
REQUEST=dict(advertiser_id=ACCOUNT,plan_id=PLAN,product_id=PID,source_account_id='original',target_account_id='target')

LIST="""<!doctype html><meta charset="utf-8"><title>投放管理</title><button role="tab" aria-selected="true">商品</button><button role="tab" aria-selected="true">计划视图</button>
<table><tr><td>合成计划<div>ID：2234567890</div></td><td>投放中</td><td><button onclick="location.href='/edit-ad/overall-product?aavid=1234567890&adId=2234567890'">编辑</button><button>日志</button><button>删除</button></td></tr></table>"""
EDIT="""<!doctype html><meta charset="utf-8"><title>编辑商品乘方</title>
<h1>编辑商品乘方</h1><p>计划ID：2234567890</p><p>投放状态：投放中</p>
<input aria-label="投放日预算" value="150"><input aria-label="综合营销ROI目标" value="5.20"><input aria-label="计划名称" value="合成计划">
<input type="checkbox" aria-label="联盟合作达人自动投"><input type="checkbox" aria-label="含达人佣金出价"><input type="checkbox" aria-label="开启智能防停投">
<input type="radio" aria-label="从今日起长期投放" checked><input type="radio" aria-label="设置开始和结束日期">
<section aria-label="增值权益"><h2>增值权益</h2>智能优惠券</section><section aria-label="素材创意"><h2>素材创意</h2>智能优选素材</section>
<h2>选择要投放的商品</h2><p>已添加：1/30</p><table><tr><td>合成商品 ID：3234567890</td>
<td><span id="totals">共 0 条自选素材 0 条标题</span><button onclick="openMaterial()">添加自选素材</button></td>
<td><button onclick="openActors()">管理抖音号</button></td></tr></table>
<button onclick="saveForm()">保存修改</button>
<div id="actors" hidden><h3>为商品添加抖音号</h3><input placeholder="请输入抖音号名称或ID搜索">
<table><tr><td><input type="checkbox" id="original"><div>原店铺号</div><div>ID: original</div></td><td>授权生效</td></tr>
<tr><td><input type="checkbox" id="target" onchange="counter()"><div>目标店铺号</div><div>ID: target</div></td><td>授权生效</td></tr></table>
<p>共 2 条记录</p><p id="activeCount"></p><button onclick="actors.hidden=true">取消</button><button onclick="model.target=target.checked;actors.hidden=true">确定</button></div>
<div id="material" hidden><h2>添加自选素材</h2><div id="tabs"></div><h3>素材</h3><p id="vcount"></p><p id="vtot"></p><p id="ids"></p><button onclick="openVideos()">添加视频</button>
<h3>标题</h3><p>已添加：0/30</p><h4>素材预览</h4><p>全部商品共添加：0</p><button onclick="material.hidden=true">取消</button>
<button onclick="commitMaterial()">确定</button></div>
<div id="library" hidden><h2>我的视频</h2><input placeholder="请选择" value="抖音号主页素材"><input placeholder="请选择">
<input placeholder="请输入抖音主页视频分享链接搜索"><input placeholder="请选择" value="全域投放/按创建时间从近到远">
<label><input type="checkbox" checked>过滤不良素材</label><label><input type="checkbox">只看双佣金生效素材</label>
<div id="card"><input type="checkbox" id="choose" onchange="selectCount()"><p>作品ID：4234567890</p><p>商品ID：3234567890</p><p>抖音号：target</p></div>
<p id="num">共 1 条记录</p><p id="chosen"></p><button onclick="library.hidden=true">取消</button>
<button onclick="localSelection=choose.checked;library.hidden=true;refresh()">确定</button></div>
<script>
const model=JSON.parse(localStorage.getItem('fixturePlan')||'{"target":false,"videos":false}');
let who='original',localSelection=false;
function totalsNow(){totals.textContent='共 '+Number(model.videos)+' 条自选素材 0 条标题'}
function openActors(){original.checked=true;target.checked=model.target;counter();actors.hidden=false}
function counter(){activeCount.textContent='当前商品已选：'+(1+Number(target.checked))+'/30'}
function openMaterial(){who='original';localSelection=false;material.hidden=false;refresh()}
function tab(which){who=which;localSelection=who==='target'&&model.videos;refresh()}
function refresh(){tabs.innerHTML=['original',...(model.target?['target']:[])].map(id=>'<button role="tab" aria-selected="'+(id===who)+'" onclick="tab(\\''+id+'\\')"><span>'+(id==='target'?'目标店铺号':'原店铺号')+'</span></button>').join('');
 vcount.textContent='视频('+Number(localSelection)+')';vtot.textContent='已添加：'+Number(localSelection);ids.textContent=localSelection?'作品ID：4234567890':''}
function selectCount(){chosen.textContent='已选择 '+Number(choose.checked)+'：'}
function openVideos(){choose.checked=localSelection;selectCount();library.hidden=false}
function commitMaterial(){if(who==='target')model.videos=localSelection;totalsNow();material.hidden=true}
function saveForm(){localStorage.setItem('fixturePlan',JSON.stringify(model));localStorage.setItem('fixtureSaveCount',String(Number(localStorage.getItem('fixtureSaveCount')||0)+1));location.href='/overall-prom?aavid=1234567890'}
totalsNow()
</script>"""


class AssetTests(unittest.TestCase):
    def test_editor_ops_retry_only_proven_unexecuted_transitions(self):
        from unittest.mock import Mock
        from qianchuan_web_repair import _op
        from qianchuan_webview2 import PageTransition
        ident=dict(advertiser_id=ACCOUNT,plan_id=PLAN,product_id=PID)
        page=Mock()
        page.evaluate.side_effect=[PageTransition('before',executed=False),{'plan':True}]
        self.assertEqual(_op(page,'list',ident),{'plan':True})
        page.evaluate.side_effect=[PageTransition('before',executed=False),True]
        self.assertTrue(_op(page,'edit',ident))
        page.evaluate.side_effect=[PageTransition('unknown',executed=None),{'title':'x'}]
        self.assertEqual(_op(page,'identity',ident),{'title':'x'})
        page.evaluate.side_effect=[PageTransition('unknown',executed=None),True]
        with self.assertRaises(PageTransition):_op(page,'edit',ident)
        self.assertEqual(page.evaluate.call_count,7)

    def test_editor_navigation_waits_for_the_exact_route_without_replaying_edit(self):
        from unittest.mock import Mock, patch
        from qianchuan_webview2 import PageTransition

        for settle in (True,False):
            with self.subTest(settle=settle):
                page=Mock()
                listing=f'{QC}{PLANS}?aavid={ACCOUNT}'
                editor=f'{QC}/create-ad/overall-product?aavid={ACCOUNT}&adId={PLAN}&type=edit'
                page.url.return_value=listing
                commands=[]
                reads=0
                def evaluate(_script,args):
                    nonlocal reads
                    op=args['op']
                    commands.append(op)
                    if op=='list':
                        return {'plan':True,'row':True,'product':False}
                    if op=='rowState':
                        return ['投放中']
                    if op=='edit':
                        page.url.return_value=editor
                        raise PageTransition('切换进行中',executed=None)
                    self.assertEqual(op,'identity')
                    reads+=1
                    if reads==1 or not settle:
                        raise PageTransition('地址暂未同步',executed=False)
                    return dict(formal=True,words=['商品乘方'],buttons=['保存'],title='')
                page.evaluate.side_effect=evaluate
                clock=iter(range(30))
                ident=dict(advertiser_id=ACCOUNT,plan_id=PLAN,product_id=PID)
                with patch('qianchuan_web_repair.time.monotonic',side_effect=lambda:next(clock)), patch(
                        'qianchuan_web_repair.time.sleep'):
                    if settle:
                        self.assertTrue(DOMEditor(page,ident,'fresh_read').entered)
                    else:
                        with self.assertRaises(PageTransition) as caught:
                            DOMEditor(page,ident,'fresh_read')
                        self.assertEqual(caught.exception.code,'navigation_timeout')
                        self.assertIs(caught.exception.executed,True)
                self.assertEqual(commands.count('edit'),1)
                self.assertGreaterEqual(reads,2)

    def test_unchanged_pictures_posts_titles_require_all_ids(self):
        raw={'body':['视频(1)','视频ID：4234567890','图片(1)','图片ID：5555555555','图文(1)','图文ID：6666666666','已添加：3'],
             'titles':['已添加：1/30','标题文案：保留原文'],'links':[]}
        self.assertEqual(assets_from(raw),dict(videos=[VID],images=['5555555555'],posts=['6666666666'],titles=['保留原文']))
        raw['body']=raw['body'][:-2]+['已添加：3']
        with self.assertRaisesRegex(ValueError,'逐条'):assets_from(raw)

    def test_append_checks_original_accounts_across_pages_and_cancels_on_drift(self):
        for drift in (False,True):
            with self.subTest(drift=drift):
                pages=[['original','managed'],['original2','unknown'],['target']]
                saved={'original','original2'}
                checked=set(saved)
                submitted=[]
                index=0
                opened=False
                def interact(cmd,**data):
                    nonlocal index,opened
                    if cmd=='openRoster':
                        opened=True
                        return True
                    if cmd=='rosterOpen':
                        return opened
                    if cmd in ('firstAccounts','nextAccounts'):
                        index=0 if cmd=='firstAccounts' else index+1
                        return True
                    if cmd=='read':
                        return {'page':index+1,'next':index+1<len(pages),'selected':len(checked),'total':5,
                                'records':[{'id':who,'selected':who in checked,'eligible':None if who in ('managed','unknown') else True}
                                           for who in pages[index]]}
                    if cmd=='choose':
                        self.assertEqual((index,data['handle'],set(data['previous'])),(2,'target',saved))
                        checked.add('target')
                        if drift:
                            checked.discard('original2')
                            checked.add('managed')
                        return True
                    if cmd=='closeRoster':
                        submitted.append(data['confirm'])
                        opened=False
                        return True
                    self.fail(cmd)
                editor=object.__new__(DOMEditor)
                editor._act=interact
                editor.ident={'advertiser_id':ACCOUNT}
                if drift:
                    with self.assertRaisesRegex(ValueError,'完整名单'):
                        editor.append_author(PID,'target',saved)
                else:
                    editor.append_author(PID,'target',saved)
                self.assertEqual(submitted,[not drift])


@unittest.skipUnless(os.name=='nt' and os.environ.get('AIXKOM_DEDICATED_WEBVIEW_QA')=='1','isolated WebView2 merchant fixture')
class DOMRepairTests(unittest.TestCase):
    def test_formal_readback_reopens_list_after_additive_edit(self):
        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                html=LIST if urlsplit(self.path).path==PLANS else EDIT
                self.send_response(200);self.send_header('Content-Type','text/html; charset=utf-8');self.end_headers();self.wfile.write(html.encode())
            def log_message(self,*args):pass
        server=ThreadingHTTPServer(('127.0.0.1',0),Handler)
        threading.Thread(target=server.serve_forever,daemon=True).start()
        base='http://127.0.0.1:'+str(server.server_address[1])
        class Policy:
            def allowed(self,url):return url.startswith(base+'/') or url=='about:blank'
            def dom(self,url):return url.startswith(base+'/')
        with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as folder:
            host=WebViewHost(folder,lambda:None,Policy())
            try:
                class Mapped:
                    def __init__(self,slot):self.slot=slot;self.session=self
                    def url(self):return host.call('url',self.slot).replace(base,QC,1)
                    def evaluate(self,js,args=None):return host.call('evaluate',self.slot,js,args)
                    def handle(self):return host.call('handle',self.slot)
                    @contextmanager
                    def page(self,*args):
                        fresh=Mapped('worker')
                        host.call('navigate','worker',base+PLANS+'?aavid='+ACCOUNT)
                        yield fresh,ACCOUNT
                page=Mapped('native-existing')
                host.call('navigate',page.slot,base+PLANS+'?aavid='+ACCOUNT)
                editor=existing_editor(page)
                self.assertFalse(editor.has_open_editor(REQUEST))
                proof=editor.prepare(REQUEST)
                self.assertTrue(proof.get('ready'),proof)
                self.assertEqual(proof['added_video_ids'],[VID])
                self.assertEqual(proof['before']['products'][PID]['original']['videos'],[])
                self.assertEqual(proof['after']['products'][PID]['target']['videos'],[VID])
                self.assertIsNone(page.evaluate('()=>localStorage.getItem("fixtureSaveCount")'))
                self.assertNotEqual(editor.inspect_saved(REQUEST,proof)['status'],'saved')
                calls=[]
                reply=editor.confirm(REQUEST,proof,lambda:calls.append('armed'))
                self.assertEqual(calls,['armed'],reply)
                self.assertEqual(reply['status'],'saved',reply)
                self.assertEqual(page.evaluate('()=>localStorage.getItem("fixtureSaveCount")'),'1')
            finally:
                host.close();server.shutdown();server.server_close()

