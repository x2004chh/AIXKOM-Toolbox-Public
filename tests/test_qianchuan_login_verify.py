"""Offline login/redirect/profile verification. These hosts never visit a merchant."""
import json
import os
import tempfile
import threading
import time
import unittest
from pathlib import Path
from types import SimpleNamespace
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
from unittest.mock import Mock,patch
import sys

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from qianchuan_dedicated import CATALOG,PLANS,QC,SHOP,DedicatedSession,Page
from qianchuan_webview2 import PageTransition,SessionError,WebViewHost


OWNER='1387654321'
SHOP_URL=SHOP+CATALOG
QC_URL=QC+PLANS+'?aavid='+OWNER
AUTH='https://sso.douyin.com/login'
CALLBACK='https://sso.douyin.com/callback'
BUSINESS={'business':True,'login':False,'denied':False,'accounts':[]}


class Host:
    def __init__(self,root,close):
        self.on_close=close
        self.urls={}
        self.responses={}
        self.visible=''
        self.outcomes={}
        self.ops=[]
        self.pause=None
    def call(self,op,*args):
        self.ops.append((op,*args))
        if op=='show':self.visible=args[0]
        elif op=='hide':
            if self.visible==args[0]:self.visible=''
        elif op=='url':return self.urls.get(args[0],'about:blank')
        elif op=='navigate':
            slot,url=args
            self.urls[slot]=url
            if slot.startswith('verify-'):
                steps=self.outcomes.get(slot) or [(QC_URL if slot=='verify-qianchuan' else SHOP_URL,BUSINESS)]
                address,data=steps[0] if len(steps)==1 else steps.pop(0)
                self.urls[slot]=address;self.responses[slot]=data
                if self.pause and slot=='verify-catalog':
                    started,release=self.pause
                    started.set();release.wait(2)
        elif op=='evaluate':
            return self.responses.get(args[0],{})
    def close(self):pass


class VerificationTests(unittest.TestCase):
    def setUp(self):
        self.folder=tempfile.TemporaryDirectory()
        self.s=DedicatedSession(self.folder.name,host_factory=Host)
        self.h=self.s._browser()
        self.t1=patch('qianchuan_dedicated.VERIFY_SECONDS',.08)
        self.t2=patch('qianchuan_dedicated.REPROBE_SECONDS',0)
        self.t1.start();self.t2.start()
    def tearDown(self):
        self.s.close();self.t1.stop();self.t2.stop();self.folder.cleanup()

    def test_authenticated_profile_at_sso_callback_uses_dedicated_catalog_not_visible_url(self):
        self.s.open_login('shop')
        self.h.urls['login-catalog']=CALLBACK
        state=self.s.finish_login('shop')
        self.assertTrue(state['ready']['catalog'])
        self.assertFalse(state['login_open'])
        self.assertEqual(self.h.urls['login-catalog'],CALLBACK)
        self.assertNotIn('login-catalog',[a[1] for a in self.h.ops if a[0]=='evaluate'])
        self.assertIn(('navigate','verify-catalog',SHOP_URL),self.h.ops)

    def test_no_login_window_and_incomplete_old_identity_file_can_recover(self):
        self.s.close()
        (Path(self.folder.name)/'verified.json').write_text('{"verified_at":null,"account_id":{}}',encoding='utf-8')
        self.s=DedicatedSession(self.folder.name,host_factory=Host);self.h=self.s._browser()
        result=self.s.finish_login('shop')
        self.assertTrue(result['available'])
        self.assertFalse(any(op[0]=='show' for op in self.h.ops))
        self.assertNotIn('login-catalog',self.h.urls)

    def test_probe_can_complete_during_redirect_without_reloading_login_form(self):
        self.s.open_login('catalog')
        self.h.outcomes['verify-catalog']=[(AUTH,{}),(SHOP_URL,BUSINESS)]
        self.assertTrue(self.s.finish_login('catalog')['available'])
        self.assertEqual(self.h.ops.count(('navigate','verify-catalog',SHOP_URL)),2)
        self.assertEqual(self.h.ops.count(('navigate','login-catalog',SHOP_URL)),1)

    def test_shared_profile_without_account_id_uses_current_official_advertiser(self):
        self.assertTrue(self.s.finish_login('qianchuan')['available'])
        self.assertEqual(self.s.status()['account_id'],OWNER)
        self.assertFalse(any(op[0]=='show' for op in self.h.ops))

    def test_identity_site_alone_is_not_a_login_and_reasons_are_scoped(self):
        self.s.finish_login('qianchuan')
        self.s.finish_login('catalog')
        states=[
            ('shop_selection',SHOP+'/select-shop',{'chooseShop':True},False),
            ('permission_required',SHOP_URL,{'denied':True},False),
            ('page_loading',SHOP_URL,{'business':False},False),
            ('login_verification','https://untrusted.example.invalid/done',{},False),
            ('login_required',AUTH,{},True)]
        for code,url,result,expired in states:
            with self.subTest(code=code):
                self.h.outcomes['verify-catalog']=[(url,result)]
                with self.assertRaises(SessionError) as cm:self.s.finish_login('catalog')
                self.assertEqual((cm.exception.code,cm.exception.kind),(code,'catalog'))
                status=self.s.status('catalog')
                self.assertEqual(status['verification']['catalog']['code'],code)
                self.assertIs(status['expired']['catalog'],expired)
                self.assertFalse(status['available'])
                self.assertTrue(self.s.status('qianchuan')['available'])
                self.assertEqual(self.s.status('qianchuan')['reason'],'')

    def test_reopen_original_login_page_and_finish_other_area_leave_active_window_alone(self):
        self.s.open_login('catalog')
        self.h.urls['login-catalog']=CALLBACK
        self.s.open_login('qianchuan')
        self.h.urls['login-qianchuan']=QC_URL
        self.s.view_login('catalog')
        self.assertEqual(self.h.urls['login-catalog'],CALLBACK)
        self.assertEqual(self.h.urls['login-qianchuan'],QC_URL)
        self.assertEqual(self.h.ops.count(('navigate','login-catalog',SHOP_URL)),1)
        self.s.finish_login('qianchuan')
        self.assertEqual(self.h.visible,'login-catalog')
        self.assertEqual(self.s.status('catalog')['login_kind'],'catalog')

    def test_closing_one_window_and_explicit_finish_join_same_check(self):
        self.s.open_login('catalog')
        started,release=threading.Event(),threading.Event()
        self.h.pause=(started,release)
        self.h.on_close('catalog')
        self.assertTrue(started.wait(1))
        self.assertTrue(self.s.status('catalog')['verification']['catalog']['pending'])
        done=[]
        t=threading.Thread(target=lambda:done.append(self.s.finish_login('catalog')))
        t.start()
        self.s.view_login('catalog')
        self.s.open_login('qianchuan')
        self.assertEqual(self.h.visible,'login-qianchuan')
        release.set();t.join(2)
        self.assertEqual(self.h.ops.count(('navigate','verify-catalog',SHOP_URL)),1)
        self.assertTrue(done[0]['ready']['catalog'])
        self.assertEqual(self.h.visible,'login-qianchuan')
        self.assertFalse(self.s.status('catalog')['verification']['catalog']['pending'])


class PageTests(unittest.TestCase):
    def test_pure_observation_retries_history_filter_update_no_mutation_replay(self):
        page=object.__new__(Page)
        page.url=lambda:QC_URL
        page.evaluate=Mock(side_effect=[PageTransition('跳转',executed=None),{'total':3}])
        with patch('qianchuan_dedicated.time.sleep'):
            self.assertEqual(page.evaluate_readonly('()=>document.title'),{'total':3})
        self.assertEqual(page.evaluate.call_count,2)
        page.evaluate=Mock(side_effect=PageTransition('回执不明',executed=None))
        with self.assertRaises(PageTransition) as cm:page.evaluate('()=>button.click()')
        self.assertIsNone(cm.exception.executed)
        self.assertEqual(page.evaluate.call_count,1)

    def test_account_switch_never_replays_observation_in_other_advertiser(self):
        page=object.__new__(Page)
        page.url=Mock(side_effect=[QC_URL,QC_URL,QC_URL.replace(OWNER,'9999999999')])
        page.evaluate=Mock(side_effect=PageTransition('切换',executed=False))
        with self.assertRaises(PageTransition):page.evaluate_readonly('()=>document.title')
        page.evaluate.assert_called_once()

    def test_correlates_navigation_completion_to_own_start_event(self):
        class Event:
            def __init__(self):self.handlers=[]
            def __iadd__(self,fn):self.handlers.append(fn);return self
            def __isub__(self,fn):self.handlers.remove(fn);return self
            def fire(self,**kw):
                for h in self.handlers:h(None,SimpleNamespace(**kw))
        core=SimpleNamespace(NavigationStarting=Event(),NavigationCompleted=Event())
        def navigate(url):
            core.NavigationCompleted.fire(NavigationId=2,IsSuccess=False)
            core.NavigationStarting.fire(NavigationId=10,Uri=url)
            core.NavigationCompleted.fire(NavigationId=2,IsSuccess=True)
            core.NavigationCompleted.fire(NavigationId=10,IsSuccess=False)
        core.Navigate=navigate
        host=object.__new__(WebViewHost);host.policy=SimpleNamespace(allowed=lambda url:True)
        host._surface=lambda slot:dict(core=core)
        def until(pred,*args,code=''):
            self.assertEqual(code,'navigation_timeout')
            self.assertTrue(pred())
        host._until=until
        with self.assertRaisesRegex(SessionError,'加载失败') as raised:host._navigate('verify-catalog',SHOP_URL)
        self.assertEqual(raised.exception.code,'navigation_failed')
        self.assertIsNone(raised.exception.executed)

    def test_auth_popup_is_assigned_to_child_in_same_environment(self):
        childform=Mock()
        root=Mock(Visible=True)
        core=SimpleNamespace(Environment=object())
        host=object.__new__(WebViewHost)
        host._popup_count=0;host.surfaces={'login-catalog':dict(form=root,core=core)}
        child_core=object()
        host._surface=Mock(return_value=dict(form=childform,core=child_core))
        request=SimpleNamespace(NewWindow=None)
        deferral=Mock()
        host._attach_popup('login-catalog','login-catalog',request,deferral)
        self.assertIs(request.NewWindow,child_core)
        host._surface.assert_called_once_with('auth-popup-1',core.Environment,'login-catalog')
        self.assertIs(childform.Owner,root)
        childform.Show.assert_called_once()
        deferral.Complete.assert_called_once()


@unittest.skipUnless(os.name=='nt' and os.environ.get('AIXKOM_DEDICATED_WEBVIEW_QA')=='1','local hidden WebView2 login fixture')
class WebViewLoginIntegration(unittest.TestCase):
    def test_popup_posts_to_original_window_and_separate_catalog_recovers_profile(self):
        pages={
            '/start':"""<a id="start" href="/callback" target="_blank" rel="opener">登录模拟店铺</a>
                <script>addEventListener('message',e=>{if(e.origin===location.origin&&e.data==='fixture-success')
                  document.body.dataset.finished='yes'})</script>""",
            '/callback':"""<script>localStorage.setItem('fixture-business','ready');
                if(window.opener){window.opener.postMessage('fixture-success',location.origin);window.close()}</script>""",
            CATALOG:"""<main id="content"></main><script>
                if(localStorage.getItem('fixture-business')==='ready'){content.innerHTML=
                 '<h2>商品管理</h2><button role="tab" id="rc-tabs-12-tab-onSale">售卖中 12</button><input placeholder="商品名称／商品ID">'}
                else content.innerHTML='<button>登录抖店</button>'</script>"""}
        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(200);self.send_header('Content-Type','text/html; charset=utf-8');self.end_headers()
                self.wfile.write(('<!doctype html><meta charset=utf-8>'+pages.get(self.path,'')).encode())
            def log_message(self,*args):pass
        http=ThreadingHTTPServer(('127.0.0.1',0),Handler)
        threading.Thread(target=http.serve_forever,daemon=True).start()
        origin='http://127.0.0.1:'+str(http.server_address[1])
        class Loopback:
            def allowed(self,url):return url=='about:blank' or url.startswith(origin+'/')
            def dom(self,url):return url.startswith(origin+'/')
        class HiddenHost(WebViewHost):
            # Simulate a user-opened login window, keeping all test HWNDs off
            # screen. Deferral/Environment/NewWindow/postMessage are real.
            def _login_visible(self,slot):return slot in self.surfaces
            def _show_popup(self,form,parent):pass
            def _attach_popup(self,*args):
                try:super()._attach_popup(*args)
                except Exception as exc:self.fixture_popup_error=str(exc)
        class Mapped:
            def __init__(self,root,closed):self.host=HiddenHost(root,closed,Loopback())
            def call(self,op,*args):
                if op=='navigate':return self.host.call(op,args[0],args[1].replace(SHOP,origin))
                result=self.host.call(op,*args)
                return result.replace(origin,SHOP) if op=='url' else result
            def close(self):self.host.close()
        try:
            with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as folder:
                session=DedicatedSession(folder,host_factory=Mapped)
                try:
                    host=session._browser().host
                    host.call('navigate','login-catalog',origin+'/start')
                    host.call('evaluate','login-catalog',"()=>{document.querySelector('#start').click();return true}",None)
                    deadline=time.monotonic()+8
                    while host.call('evaluate','login-catalog','()=>document.body.dataset.finished',None)!='yes':
                        if time.monotonic()>=deadline:
                            self.fail('local callback missing; '+str((host._popup_count,list(host.surfaces),getattr(host,'fixture_popup_error',''))))
                        time.sleep(.10)
                    self.assertEqual(host.call('url','login-catalog'),origin+'/start')
                    result=session.finish_login('catalog')
                    self.assertTrue(result['available'])
                    self.assertFalse(host.call('visible'))
                    self.assertEqual(host.call('url','login-catalog'),origin+'/start')
                    with session.page('catalog',CATALOG) as (catalog,_):
                        size=catalog.evaluate_readonly('()=>[innerWidth,innerHeight,document.hidden]')
                        self.assertGreater(size[0],700)
                        self.assertGreaterEqual(size[1],4000,size)
                        self.assertTrue(size[2])
                        self.assertLess(host.call('evaluate','login-catalog','()=>innerHeight',None),2000)
                finally:session.close()
        finally:http.shutdown();http.server_close()

