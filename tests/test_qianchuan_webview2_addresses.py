import json
import shutil
import subprocess
import sys
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from qianchuan_web_plans import DOM
from qianchuan_webview2 import (WebViewHost,SessionError,PageTransition,_ADDRESS_MATCH_JS,_DRAFT_FRAME_CLOCK,_plan_address,
                                _plan_probe_for,_same_navigation_address)


BASE='https://qianchuan.jinritemai.com/overall-prom?aavid=1234567890'
HASH='#?overallPromViewTab=plan&page=1&searchValue=a%2Cb&sortType=2&sortType=1'


class Event:
    def __init__(self):self.handlers=[]
    def __iadd__(self,callback):self.handlers.append(callback);return self
    def __isub__(self,callback):self.handlers.remove(callback);return self
    def fire(self,**args):
        for cb in list(self.handlers):cb(None,SimpleNamespace(**args))


class AddressTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which('node'),'requires locally installed Node')
    def test_hidden_creation_frame_clock_delivers_once_and_honors_cancellation(self):
        script=r"""
        const assert=require('node:assert/strict'),vm=require('node:vm');
        const source=require('fs').readFileSync(0,'utf8');
        const frames=new Map(),timers=new Map(),seen=[];
        let next=0;
        const view={requestAnimationFrame:fn=>{frames.set(++next,fn);return next},cancelAnimationFrame:id=>frames.delete(id)};
        view.top=view;
        const original=view.requestAnimationFrame;
        const scope={window:view,document:{hidden:true},location:new URL('https://qianchuan.jinritemai.com/overall-prom'),
          performance:{now:()=>5},setTimeout:fn=>{timers.set(++next,fn);return next},clearTimeout:id=>timers.delete(id)};
        vm.runInNewContext(source,scope);assert.equal(view.requestAnimationFrame,original);
        scope.location.pathname='/create-ad/overall-product';vm.runInNewContext(source,scope);
        const first=view.requestAnimationFrame(t=>seen.push(t)),late=frames.get(first);
        [...timers.values()][0]();late(9);assert.deepEqual(seen,[5]);assert.equal(timers.size+frames.size,0);
        const second=view.requestAnimationFrame(t=>seen.push(t));frames.get(second)(10);
        const cancelled=view.requestAnimationFrame(t=>seen.push(t));view.cancelAnimationFrame(cancelled);
        assert.deepEqual(seen,[5,10]);assert.equal(timers.size+frames.size,0);
        scope.document.hidden=false;view.requestAnimationFrame(t=>seen.push(t));assert.equal(timers.size,0);
        """
        subprocess.run(['node','-e',script],input=_DRAFT_FRAME_CLOCK,capture_output=True,text=True,check=True)

    @unittest.skipUnless(shutil.which('node'),'requires locally installed Node')
    def test_renderer_and_native_agree_on_every_ordered_field_and_only_one_encoding_layer(self):
        a=BASE+HASH
        variants=[
            (a.replace('a%2Cb','a,b'),True),
            (a.replace('a%2Cb','a%2cb'),True),
            (a.replace('a%2Cb','a%252Cb'),False),
            (a.replace('a%2Cb','a%26b'),False),
            (a.replace('sortType=2&sortType=1','sortType=1&sortType=2'),False),
            (a.replace('sortType=2&',''),False),
            (a.replace('page=1','page=2'),False),
            (a.replace('aavid=1234567890','aavid=1987654321'),False),
            (a.replace('/overall-prom','/create-ad/overall-product'),False),
            (a.replace('#?','#'),False),
        ]
        observations=[]
        for other,expected in variants:
            self.assertIs(_same_navigation_address(a,other),expected,(a,other))
            observations.append((a,other,_plan_address(a)[1],expected))
        for base in (a+'&unknownMode=one',a.replace('a%2Cb','a%GG'),a.replace('/overall-prom','/edit-ad/overall-product')):
            other=base.replace('%2C',',') if '%2C' in base else base.replace('%GG','GG')
            self.assertIsNone(_plan_address(base))
            self.assertFalse(_same_navigation_address(other,base))
            observations.append((base,other,None,False))
        # A write helper gets no semantic hash matcher, even on a similar-looking URL.
        observations.append((a,variants[0][0],None,False))
        script='const eq='+_ADDRESS_MATCH_JS+';const cases=JSON.parse(require("fs").readFileSync(0,"utf8"));'+\
               'process.stdout.write(JSON.stringify(cases.map(([a,b,proof])=>eq(a,b,proof))))'
        run=subprocess.run(['node','-e',script],input=json.dumps(observations),capture_output=True,text=True,check=True)
        self.assertEqual(json.loads(run.stdout),[r[-1] for r in observations])
        self.assertTrue(_plan_probe_for(DOM,{'op':'page','lookup':True}))
        for fn,args in [(DOM,{'op':'set_filter','lookup':True}),(DOM,{'op':'save','lookup':True}),
                        (DOM,{'op':'page','lookup':False}),('()=>true',{'op':'page','lookup':True})]:
            self.assertFalse(_plan_probe_for(fn,args))

    def test_fragment_noop_requires_renderer_ack_or_own_navigation_id(self):
        def setup(source,renderer):
            result=SimpleNamespace(IsCompleted=True,GetAwaiter=lambda:SimpleNamespace(GetResult=lambda:renderer))
            core=SimpleNamespace(Source=source,ExecuteScriptAsync=Mock(return_value=result),Navigate=Mock(),
                                 NavigationStarting=Event(),NavigationCompleted=Event(),SourceChanged=Event())
            host=object.__new__(WebViewHost)
            host._surface=lambda _:dict(core=core)
            host.policy=SimpleNamespace(allowed=lambda _:True)
            def until(predicate,_,message,*,code='browser_timeout'):
                if not predicate():raise SessionError(message,code=code)
            host._until=until
            return host,core
        a=BASE+HASH;b=a.replace('%2C',',')
        host,core=setup(a,'true')
        host._navigate('worker',b)
        core.Navigate.assert_not_called()
        for same_document,renderer,accepted in [(True,'true',True),(True,'false',False),(False,'true',False)]:
            host,core=setup(a,renderer)
            target=a.replace('page=1','page=3')
            def move(url):
                core.Source=url
                core.SourceChanged.fire(IsNewDocument=not same_document)
                core.NavigationCompleted.fire(NavigationId=7,IsSuccess=True)
            core.Navigate=move
            if accepted:
                host._navigate('worker',target)
            else:
                with self.assertRaises(SessionError):host._navigate('worker',target)
        host,core=setup(BASE,'false')
        def failed(url):
            core.NavigationStarting.fire(Uri=a,NavigationId=11)
            core.NavigationCompleted.fire(NavigationId=12,IsSuccess=True)
            core.NavigationCompleted.fire(NavigationId=11,IsSuccess=False)
        core.Navigate=failed
        with self.assertRaisesRegex(SessionError,'加载失败'):host._navigate('worker',b)


class HostFailureTests(unittest.TestCase):
    def host(self):
        host=object.__new__(WebViewHost)
        host.stopping=False
        host.thread=SimpleNamespace(is_alive=lambda:True)
        host.commands=SimpleNamespace(put=Mock())
        host.app=SimpleNamespace(DoEvents=Mock())
        host._pump_events=Mock()
        return host

    def test_running_command_timeout_keeps_unknown_execution_and_structured_code(self):
        host=self.host()
        future=Mock()
        future.result.side_effect=TimeoutError('simulated command timeout')
        future.cancel.return_value=False
        with patch('qianchuan_webview2.Future',return_value=future), self.assertRaises(SessionError) as caught:
            host.call('evaluate','fake-slot','()=>true',None)
        self.assertEqual(caught.exception.code,'browser_timeout')
        self.assertIsNone(caught.exception.executed)
        future.cancel.assert_called_once_with()
        host.commands.put.assert_called_once()

    def test_navigation_timeout_and_failure_keep_their_own_codes(self):
        host=self.host()
        core=SimpleNamespace(Source='about:blank',Navigate=Mock(),NavigationStarting=Event(),NavigationCompleted=Event())
        host._surface=lambda _:dict(core=core)
        host.policy=SimpleNamespace(allowed=lambda _:True)
        with patch('qianchuan_webview2.time.monotonic',side_effect=[0,30]), self.assertRaises(SessionError) as timeout:
            host._navigate('worker',BASE)
        self.assertEqual(timeout.exception.code,'navigation_timeout')
        self.assertIsNone(timeout.exception.executed)
        self.assertEqual(len(core.NavigationCompleted.handlers)+len(core.NavigationStarting.handlers),0)
        def fail(url):
            core.NavigationStarting.fire(Uri=url,NavigationId=1)
            core.NavigationCompleted.fire(NavigationId=1,IsSuccess=False)
        core.Navigate=fail
        with self.assertRaises(SessionError) as failed:
            host._navigate('worker',BASE)
        self.assertEqual(failed.exception.code,'navigation_failed')
        self.assertIsNone(failed.exception.executed)

    def test_closed_host_is_not_changed_to_a_transient_page_error(self):
        host=self.host()
        host.stopping=True
        with self.assertRaises(SessionError) as closed:
            host.call('url','worker')
        self.assertEqual(closed.exception.code,'browser_closed')
        host.commands.put.assert_not_called()
        host.policy=SimpleNamespace(dom=lambda _:True)
        host._surface=lambda _:dict(core=SimpleNamespace(Source=BASE,ExecuteScriptAsync=lambda _:SimpleNamespace(IsCompleted=False)))
        with self.assertRaises(SessionError) as closed:
            host._evaluate('worker','()=>true',None)
        self.assertEqual(closed.exception.code,'browser_closed')
        self.assertNotIsInstance(closed.exception,PageTransition)

    def test_renderer_navigation_evidence_preserves_false_and_unknown_execution(self):
        host=self.host()
        host.policy=SimpleNamespace(dom=lambda _:True)
        for payload,executed in [('{"before":true}',False),('null',None)]:
            task=SimpleNamespace(IsCompleted=True,GetAwaiter=lambda:SimpleNamespace(GetResult=lambda:payload))
            host._surface=lambda _:dict(core=SimpleNamespace(Source=BASE,ExecuteScriptAsync=lambda _:task))
            with self.subTest(payload=payload), self.assertRaises(PageTransition) as caught:
                host._evaluate('worker','()=>true',None)
            self.assertIs(caught.exception.executed,executed)
            self.assertEqual(caught.exception.code,'page_loading')
