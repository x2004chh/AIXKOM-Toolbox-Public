import json
import os
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from qianchuan_dedicated import DedicatedSession,DedicatedReader,Page,QC,SHOP,PRODUCT,PLANS,CATALOG
from qianchuan_web_accounts import read_accounts
from qianchuan_webview2 import WebViewHost,SessionError,ProfileInUse,NavigationPolicy

ACCOUNT='1234567890'
PRODUCT_ID='9876543210'


class FakeHost:
    def __init__(self,root,closed):
        self.notify_close=closed
        self.urls={}
        self.visible=False
        self.actions=[]
        self.revoked=False
        self.ended=False
    def call(self,method,*args):
        self.actions.append((method,*args))
        if method=='url': return self.urls.get(args[0],'about:blank')
        if method=='show': self.visible=True
        if method=='hide': self.visible=False
        if method=='navigate':
            slot,url=args
            if url==QC+PLANS:url+='?aavid='+ACCOUNT
            self.urls[slot]='https://sso.douyin.com/login' if self.revoked and url!='about:blank' else url
        if method=='evaluate':return {'business':True,'denied':False,'login':False}
        if method=='visible':return self.visible
        if method=='handle':return {'hwnd':123,'view_hwnd':456,'pid':1}
    def close(self):self.ended=True


class SessionTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory()
        self.session=DedicatedSession(self.tmp.name,host_factory=FakeHost)
    def tearDown(self):
        self.session.close()
        self.tmp.cleanup()
    def login(self,kind):
        self.session.open_login(kind)
        self.session.finish_login(kind)
    def test_status_and_unconfigured_read_never_create_a_visible_window(self):
        self.session.resume(ACCOUNT)
        self.assertFalse(self.session.status()['available'])
        with self.assertRaisesRegex(SessionError,'登录'):
            with self.session.page('catalog',CATALOG):pass
        self.assertIsNone(self.session._host)

    def test_restart_checks_both_business_pages_silently_and_reuses_verified_advertiser(self):
        for kind in ('catalog','qianchuan'):self.login(kind)
        self.session.close()
        restarted=DedicatedSession(self.tmp.name,host_factory=FakeHost)
        self.addCleanup(restarted.close)
        restarted.resume('999999999')
        for _ in range(100):
            result=restarted.status()
            if not any(x['pending'] for x in result['verification'].values()):break
            time.sleep(.01)
        self.assertEqual(result['ready'], {'catalog':True,'qianchuan':True})
        self.assertEqual(result['account_id'],ACCOUNT)
        actions=list(restarted._host.actions)
        self.assertIn(('navigate','verify-qianchuan',QC+PLANS+'?aavid='+ACCOUNT),actions)
        self.assertIn(('navigate','verify-catalog',SHOP+CATALOG),actions)
        self.assertFalse(any(a[0]=='show' for a in actions))
        restarted.resume()
        self.assertEqual(actions,restarted._host.actions)

    def test_restart_hint_must_match_real_business_page_and_busy_profile_doesnt_erase_login(self):
        self.login('catalog')
        self.session.close()
        before=(Path(self.tmp.name)/'verified.json').read_bytes()
        def busy(*args):raise SessionError('另一份工具箱在使用该会话',code='session_busy')
        restarted=DedicatedSession(self.tmp.name,host_factory=busy)
        self.addCleanup(restarted.close)
        restarted.resume(ACCOUNT)
        for _ in range(100):
            state=restarted.status('catalog')
            if not state['verification']['catalog']['pending']:break
            time.sleep(.01)
        self.assertEqual(state['verification']['catalog']['code'],'session_busy')
        self.assertFalse(state['expired']['catalog'])
        self.assertEqual((Path(self.tmp.name)/'verified.json').read_bytes(),before)
        self.assertFalse(state['ready']['qianchuan'])

    def test_busy_window_preserves_both_logins_and_recovers_the_latest_advertiser_on_release(self):
        for kind in ('catalog','qianchuan'):self.login(kind)
        self.session.close()
        path=Path(self.tmp.name)/'verified.json'
        original=path.read_bytes()
        occupied=True
        def factory(root,closed):
            if occupied:raise ProfileInUse()
            return FakeHost(root,closed)
        successor=DedicatedSession(self.tmp.name,host_factory=factory)
        self.addCleanup(successor.close)
        for start in [lambda:successor.open_login('catalog'),lambda:successor.finish_login('qianchuan')]:
            with self.assertRaises(ProfileInUse):start()
            state=successor.status()
            self.assertFalse(state['login_open'])
            self.assertEqual(state['configured'],{'catalog':True,'qianchuan':True})
            self.assertFalse(any(state['ready'].values()) or any(state['expired'].values()))
            self.assertTrue(all(v['profile_busy'] and v['code']=='session_busy' for v in state['verification'].values()))
            self.assertEqual(path.read_bytes(),original)
        changed=json.loads(original)
        changed['account_id']='7777777777'
        path.write_text(json.dumps(changed),encoding='utf-8')
        occupied=False
        state=successor.finish_login('qianchuan')
        self.assertTrue(state['ready']['qianchuan'])
        self.assertFalse(state['ready']['catalog'])
        self.assertEqual(state['account_id'],changed['account_id'])
        self.assertEqual(successor._host.urls['verify-qianchuan'],QC+PLANS+'?aavid='+changed['account_id'])
        self.assertTrue(successor.finish_login('shop')['available'])
        self.assertFalse(any(a[0]=='show' for a in successor._host.actions))

    def test_shared_profile_recovery_poll_is_local_until_the_former_owner_exits(self):
        for kind in ('catalog','qianchuan'):self.login(kind)
        self.session.close()
        occupied=True
        tries=[]
        def factory(root,closed):
            tries.append(1)
            if occupied:raise ProfileInUse()
            return FakeHost(root,closed)
        successor=DedicatedSession(self.tmp.name,host_factory=factory)
        self.addCleanup(successor.close)
        def settled():
            for _ in range(100):
                state=successor.status()
                if not any(v['pending'] for v in state['verification'].values()):return state
                time.sleep(.01)
            self.fail('the verification did not finish')
        successor.resume()
        self.assertTrue(settled()['verification']['qianchuan']['profile_busy'])
        count=len(tries)
        successor.resume()
        self.assertEqual(len(tries),count)
        self.assertIsNone(successor._host)
        occupied=False
        for kind in ('catalog','qianchuan'):successor._resumed[kind]-=6
        successor.resume()
        self.assertTrue(all(settled()['ready'].values()))
        self.assertEqual(len(tries),count+1)
        self.assertFalse(any(a[0]=='show' for a in successor._host.actions))

    @unittest.skipUnless(os.name=='nt','requires Windows kernel file locking')
    def test_real_profile_lock_is_bound_to_the_active_process_and_an_old_file_doesnt_block(self):
        lockfile=Path(self.tmp.name)/'session.lock'
        def lock_once():
            import msvcrt
            with lockfile.open('a+b') as file:
                file.seek(0)
                msvcrt.locking(file.fileno(),msvcrt.LK_NBLCK,1)
        holder="import sys,msvcrt;file=open(sys.argv[1],'a+b');file.seek(0);msvcrt.locking(file.fileno(),msvcrt.LK_NBLCK,1);print('locked',flush=True);input()"
        with subprocess.Popen([sys.executable,'-c',holder,str(lockfile)],stdin=subprocess.PIPE,stdout=subprocess.PIPE,
                              text=True,creationflags=subprocess.CREATE_NO_WINDOW) as child:
            try:
                self.assertEqual(child.stdout.readline().strip(),'locked')
                with self.assertRaises(ProfileInUse):WebViewHost(self.tmp.name,lambda:None)
            finally:
                child.communicate('\n',timeout=5)
        self.assertTrue(lockfile.exists())
        lock_once()

    def test_operator_logs_in_once_then_two_business_areas_are_independent(self):
        self.login('qianchuan')
        self.assertEqual(self.session.status()['ready'],dict(catalog=False,qianchuan=True))
        self.login('shop')
        host=self.session._host
        shows_before=sum(c[0]=='show' for c in host.actions)
        for _ in range(2):
            with self.session.page('qianchuan',PLANS,ACCOUNT) as (page,account):
                self.assertEqual(page.url(),QC+PLANS+'?aavid='+ACCOUNT)
                self.assertEqual(account,ACCOUNT)
        self.assertFalse(host.visible)
        self.assertEqual(shows_before,sum(c[0]=='show' for c in host.actions))
        self.assertEqual(host.urls['worker'],'about:blank')
        self.session.close()
        fresh=DedicatedSession(self.tmp.name,host_factory=FakeHost)
        self.assertTrue(fresh.status('catalog')['available'])
        self.assertEqual(fresh.status()['account_id'],ACCOUNT)
        fresh.close()
        self.assertTrue(host.ended)
    def test_native_draft_is_separate_from_reads_and_exact_account_is_required(self):
        self.login('qianchuan')
        with self.session.workbench_window('draft',ACCOUNT) as frame:
            self.assertEqual(frame['hwnd'],123)
            self.assertIn(PRODUCT,frame['url'])
            with self.session.page('qianchuan',PLANS,ACCOUNT) as (page,_):self.assertIn(PLANS,page.url())
            with self.assertRaisesRegex(SessionError,'任务'):
                self.session.open_login('catalog')
        self.assertIn(PRODUCT,self.session._host.urls['native-draft-'+ACCOUNT])
        with self.assertRaisesRegex(SessionError,'账户'):
            with self.session.workbench_window('draft','123456'):pass
    def test_expired_profile_cannot_fall_back_to_user_browser(self):
        self.login('qianchuan')
        self.session._host.revoked=True
        with self.assertRaisesRegex(SessionError,'登录'):
            with self.session.page('qianchuan',PLANS,ACCOUNT):pass
        self.assertTrue(self.session.status()['expired']['qianchuan'])
        self.assertFalse(self.session.status()['available'])
    def test_manual_close_immediately_clears_login_open(self):
        self.session.open_login('catalog')
        host=self.session._host
        host.visible=False
        host.notify_close()
        self.assertFalse(self.session.status()['login_open'])
        end=time.monotonic()+2
        while not self.session.status('catalog')['available'] and time.monotonic()<end: time.sleep(.02)
        self.assertTrue(self.session.status('catalog')['available'])
    def test_untrusted_pages_and_protocols(self):
        policy=NavigationPolicy()
        for url in ('http://fxg.jinritemai.com/x','file:///c:/secret','ms-settings:abc',
                    'https://qianchuan.jinritemai.com.evil.example','https://x@y.jinritemai.com','https://qianchuan.jinritemai.com:8012'):
            self.assertFalse(policy.allowed(url))
        self.assertTrue(policy.allowed('https://sso.douyin.com/login'))
        self.assertFalse(policy.dom('https://sso.douyin.com/login'))


FIXTURE=r"""<!doctype html><meta charset="utf-8"><title>模拟商家独立后台</title>
<h1>商品乘方</h1><h2>选择要投放的商品</h2><p id="count">已添加：0/30</p>
<button onclick="goods.hidden=false">添加商品</button><section id="goods" hidden>
<input placeholder="请输入商品名称/ID搜索" oninput="result.hidden=this.value!=='9876543210'">
<div id="result" hidden><table><tr><td><input type="checkbox" id="check" onchange="n.textContent=this.checked?'已选 1/30：':'已选 0/30：'"></td><td>合成商品 ID：9876543210</td></tr></table><p>共 1 条记录</p></div>
<span id="n">已选 0/30：</span><button onclick="goods.hidden=true;count.textContent='已添加：1/30';selected.hidden=false;people.hidden=false">下一步</button></section>
<table id="selected" hidden><tr><td>合成商品 ID：9876543210</td><td><button>添加自选素材</button></td></tr></table>
<section id="people" role="dialog" hidden><h3>为商品添加抖音号</h3><input placeholder="请输入抖音号名称或ID搜索">
<table><tr><th>抖音号</th><th>授权</th></tr><tr><td><input type="checkbox"><div>合成店铺</div><div id="handle">ID: shop_1</div></td><td><div>授权生效</div><div>可投商城</div></td></tr></table>
<p>当前商品已选：0/30</p><p>共 2 条记录</p><button title="下一页" onclick="handle.textContent='ID: shop_2';this.disabled=true">下一页</button>
<button onclick="window.__forbidden=true">确定</button></section><button onclick="window.__forbidden=true">发布计划</button>"""


@unittest.skipUnless(os.name=='nt' and os.environ.get('AIXKOM_DEDICATED_WEBVIEW_QA')=='1','requires isolated local Windows WebView2 fixture')
class IsolatedNativeTests(unittest.TestCase):
    def test_hidden_render_persistent_profile_and_two_account_pages(self):
        class Server(BaseHTTPRequestHandler):
            def do_GET(self):
                data=FIXTURE.encode()
                self.send_response(200);self.send_header('Content-Type','text/html; charset=utf-8')
                self.send_header('Content-Length',str(len(data))); self.end_headers();self.wfile.write(data)
            def log_message(self,*args): pass
        s=ThreadingHTTPServer(('127.0.0.1',0),Server)
        thread=threading.Thread(target=s.serve_forever,daemon=True)
        thread.start()
        url='http://127.0.0.1:'+str(s.server_address[1])
        class OnlyFixture:
            def allowed(self,x):return x=='about:blank' or x.startswith(url+'/')
            def dom(self,x):return x.startswith(url+'/')
        with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as folder:
            h=WebViewHost(folder,lambda:None,OnlyFixture())
            try:
                import ctypes
                import workbench_quiet as quiet
                before=quiet.foreground_owner()
                window=h.call('handle','worker')
                focus=quiet.Lease(window['hwnd'],os.getpid())
                active=quiet.use(focus)
                active.__enter__()
                class OfficialFixture:
                    def url(self):return QC+PRODUCT+'?aavid='+ACCOUNT
                    def evaluate(self,fn,args=None):return h.call('evaluate','worker',fn,args)
                try:
                    h.call('navigate','worker',url+'/form')
                    response=read_accounts(OfficialFixture(),PRODUCT_ID,ACCOUNT)
                    focus.check()  # EVENT_SYSTEM_FOREGROUND stayed off this window for the entire read
                    self.assertFalse(focus.interrupted)
                    self.assertNotEqual(quiet.foreground_owner(),window['hwnd'])
                    self.assertEqual(quiet.foreground_owner(),before,'外部应用已切换前台，可重跑静默验证')
                finally:
                    active.__exit__(None,None,None)
                self.assertEqual([r['id'] for r in response['accounts']],['shop_1','shop_2'])
                self.assertTrue(all(r['eligible'] is True and r['mall'] for r in response['accounts']))
                self.assertTrue(response['accounts_complete'])
                self.assertIsNone(h.call('evaluate','worker','()=>window.__forbidden',None))
                self.assertFalse(h.call('visible'))
                handle=h.call('handle','worker')
                self.assertFalse(ctypes.windll.user32.IsWindowVisible(handle['hwnd']))
                h.call('evaluate','worker','()=>{localStorage.setItem("fixture-marker","ok")}',None)
            finally:
                h.close()
            h=WebViewHost(folder,lambda:None,OnlyFixture())
            try:
                h.call('navigate','worker',url+'/form')
                self.assertEqual(h.call('evaluate','worker','()=>localStorage.getItem("fixture-marker")',None),'ok')
            finally:
                h.close()
                s.shutdown()
                s.server_close()

