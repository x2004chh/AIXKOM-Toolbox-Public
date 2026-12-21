"""A standalone WinForms STA for two toolbox-owned WebView2 surfaces.

No debug port, host objects, pywebview JS bridge, or access to browser secrets.
Only an explicit open_login call shows a window. All job page operations target
the second, never-shown Form on the same WebView2 profile.
"""
import ctypes
import errno
import json
import os
import queue
import re
import threading
import time
from concurrent.futures import Future, TimeoutError
from pathlib import Path
from urllib.parse import unquote_plus,urlsplit


class SessionError(RuntimeError):
    def __init__(self,message,*,code='',kind='',executed=None):
        super().__init__(message)
        self.code,self.kind=code,kind
        self.executed=executed


class ProfileInUse(SessionError):
    def __init__(self):
        super().__init__('另一份工具箱正在使用抖店和千川的登录。可切回已打开的工具箱继续，或在它退出后点「重新核对状态」。',
                         code='session_busy')


class PageTransition(SessionError):
    def __init__(self,message,*,executed,code='page_loading'):
        super().__init__(message,code=code)
        self.executed=executed


# Public plan-list routing fields. An unrecognized fragment retains byte-for-byte matching.
_PLAN_FILTER_KEYS=frozenset('''marGoal uniVideoTab overallPromViewTab smartBidType dataUpdateTime page pageSize
    sortType sortField searchOption searchValue costItemsOption adStatusFilterType costStatus customFilterType
    bpPage bpPageSize bpSortType adDetailTimeGranularity adDrawerTimeGranularity adDetailTab
    adDetailEffectDiagnosesCompetitive adDetailBreadcrumb adDetailCustomCreativePage adDetailCustomCreativePageSize
    adDetailCustomCreativeSortType adDetailCustomCreativeStatusFilterType adDrawerCustomCreativePage
    adDrawerCustomCreativePageSize adDrawerCustomCreativeSortType adDrawerCustomCreativeStatusFilterType
    adDrawerDetailTab adDrawerMaterialHavingCost adDrawerMaterialPage adDrawerMaterialPageSize
    adDrawerMaterialSearchData adDrawerMaterialSortField adDrawerMaterialSortType'''.split())
_PLAN_READ_OPS={'page','filter','filter_option','detail'}

# A hidden WebView can pause both frames of Vue's enter/leave transition indefinitely.
# Only the toolbox's disposable creation form needs a clock while no frames are painted.
_DRAFT_FRAME_CLOCK="""(() => {
    if (window !== window.top || location.origin !== 'https://qianchuan.jinritemai.com' ||
        location.pathname.replace(/\\/$/, '') !== '/create-ad/overall-product') return;
    const request = window.requestAnimationFrame.bind(window);
    const cancel = window.cancelAnimationFrame.bind(window);
    const pending = new Map();
    window.requestAnimationFrame = callback => {
        if (!document.hidden || typeof callback !== 'function') return request(callback);
        const id = request(time => finish(time));
        const timer = setTimeout(() => finish(performance.now()), 50);
        pending.set(id, timer);
        function finish(time) {
            if (!pending.delete(id)) return;
            clearTimeout(timer);
            cancel(id);
            callback.call(window, time);
        }
        return id;
    };
    window.cancelAnimationFrame = id => {
        if (pending.has(id)) {
            clearTimeout(pending.get(id));
            pending.delete(id);
        }
        cancel(id);
    };
})()"""

def _ordered_parameters(raw):
    if re.search(r'%(?![\da-fA-F]{2})',raw):
        return None
    parts=[]
    try:
        for part in raw.split('&'):
            key,sep,value=part.partition('=')
            if not sep or not key:return None
            parts.append((unquote_plus(key,errors='strict'),unquote_plus(value,errors='strict')))
    except UnicodeDecodeError:
        return None
    return parts


def _plan_address(address):
    if not isinstance(address,str) or any(ord(c)<32 for c in address):return None
    try:
        uri=urlsplit(address)
    except ValueError:
        return None
    if (uri.scheme,uri.netloc,uri.path)!=('https','qianchuan.jinritemai.com','/overall-prom'):
        return None
    query=_ordered_parameters(uri.query)
    owners=[v for k,v in query or () if k=='aavid']
    if len(owners)!=1 or not re.fullmatch(r'[1-9][0-9]{5,19}',owners[0]):return None
    if not uri.fragment:
        return (query,[]) if '#' not in address else None
    if not uri.fragment.startswith('?'):return None
    pairs=_ordered_parameters(uri.fragment[1:])
    if not pairs or any(k not in _PLAN_FILTER_KEYS for k,_ in pairs):return None
    if [v for k,v in pairs if k=='overallPromViewTab'] not in (['plan'],['product']):return None
    return query,pairs


def _same_navigation_address(current,target):
    if current==target:return True
    target_plan=_plan_address(target)
    if target_plan is not None:return _plan_address(current)==target_plan
    # A bare HTTPS origin is rendered with a root slash by the browser.
    return current==target+'/' and bool(re.fullmatch(r'https://[^/?#]+',target))


def _plan_probe_for(function,args):
    if not isinstance(args,dict) or not isinstance(args.get('op'),str):
        return False
    op=args['op']
    if op in {'list','rowState','planTab','find','edit'}:
        from qianchuan_web_repair import _EDITOR
        return function==_EDITOR
    if args.get('lookup') is True and op in _PLAN_READ_OPS:
        from qianchuan_web_plans import DOM
        return function==DOM
    return False


# Match an ordered, single-decoded list. Splitting before decoding preserves encoded
# ampersands, equals signs, repeated fields and ordering. Unknown routes never get a proof.
_ADDRESS_MATCH_JS=r"""(expected,actual,known)=>{
    const want=new URL(expected),now=new URL(actual);
    if(now.origin!==want.origin||now.username!==want.username||now.password!==want.password||
       now.pathname!==want.pathname||now.searchParams.toString()!==want.searchParams.toString())return false;
    if(now.hash===want.hash)return true;
    if(!known||!now.hash.startsWith('#?'))return false;
    const decode=s=>decodeURIComponent(s.replace(/\+/g,' '));
    const pairs=raw=>raw.split('&').map(s=>{
      const i=s.indexOf('=');if(i<1)throw Error();
      return [decode(s.slice(0,i)),decode(s.slice(i+1))];
    });
    try{
      return JSON.stringify(pairs(now.search.slice(1)))===JSON.stringify(pairs(want.search.slice(1)))&&
             JSON.stringify(pairs(now.hash.slice(2)))===JSON.stringify(known);
    }catch{return false}
}"""


def _https(url, roots):
    try:
        parsed=urlsplit(str(url))
        host=(parsed.hostname or '').lower()
        return (parsed.scheme=='https' and parsed.port in (None,443) and parsed.username is None and
                parsed.password is None and any(host==base or host.endswith('.'+base) for base in roots))
    except ValueError:
        return False


class NavigationPolicy:
    # These are full hosts for reading merchant DOM. Login can redirect to an
    # official identity provider but no script is evaluated on its forms.
    sites={'fxg.jinritemai.com','qianchuan.jinritemai.com'}
    sign_in=('jinritemai.com','douyin.com','oceanengine.com','toutiao.com','bytedance.com')
    def allowed(self,url):
        return url=='about:blank' or _https(url,self.sign_in) or (
            _https(url,('www.shoppingads.cn',)) and urlsplit(url).hostname=='www.shoppingads.cn')
    def dom(self,url):
        parsed=urlsplit(str(url))
        return _https(url,self.sites) and parsed.hostname in self.sites


def _assemblies():
    import clr
    from webview.util import interop_dll_path
    clr.AddReference('System.Windows.Forms')
    clr.AddReference('System.Drawing')
    clr.AddReference(interop_dll_path('Microsoft.Web.WebView2.Core.dll'))
    clr.AddReference(interop_dll_path('Microsoft.Web.WebView2.WinForms.dll'))
    # Keep loader directory registered for the lifespan of the native process.
    import platform
    arch='win-arm64' if platform.machine().lower() in ('arm64','aarch64') else 'win-x64' if ctypes.sizeof(ctypes.c_void_p)==8 else 'win-x86'
    return os.add_dll_directory(interop_dll_path(arch))


class WebViewHost:
    def __init__(self, profile, manual_close, policy=None):
        self.profile=Path(profile)
        self.manual_close=manual_close
        self.policy=policy or NavigationPolicy()
        self.commands=queue.Queue()
        self.events=queue.Queue()
        self.started=Future()
        self.stopping=False
        self.surfaces={}
        self._popup_count=0
        self.thread=threading.Thread(target=self._run,daemon=True,name='Qianchuan dedicated browser STA')
        self.thread.start()
        try:
            self.started.result(18)
        except TimeoutError:
            self.stopping=True
            raise SessionError('启动专用浏览器超时，请核对 Windows WebView2 运行时。') from None

    def _run(self):
        ole=None
        profile_lock=None
        loader=None
        try:
            import msvcrt
            self.profile.mkdir(parents=True,exist_ok=True)
            profile_lock=(self.profile/'session.lock').open('a+b')
            profile_lock.seek(0)
            try:
                msvcrt.locking(profile_lock.fileno(),msvcrt.LK_NBLCK,1)
            except OSError as exc:
                if exc.errno not in (errno.EACCES,errno.EAGAIN,errno.EDEADLK):
                    raise
                raise ProfileInUse() from None
            ole=ctypes.windll.ole32
            hr=ole.CoInitializeEx(None,2)
            if hr not in (0,1): raise SessionError('未能初始化独立浏览器线程。')
            loader=_assemblies()
            from System.Windows.Forms import Application
            self.app=Application
            self.started.set_result(True)
            while not self.stopping:
                self.app.DoEvents()
                self._pump_events()
                try: future,method,args=self.commands.get(timeout=.012)
                except queue.Empty: continue
                if not future.set_running_or_notify_cancel(): continue
                try: future.set_result(getattr(self,'_'+method)(*args))
                except Exception as exc: future.set_exception(exc if isinstance(exc,SessionError) else SessionError('专用浏览器操作未完成：'+type(exc).__name__))
        except BaseException as exc:
            if not self.started.done():
                self.started.set_exception(exc if isinstance(exc,SessionError) else SessionError('WebView2 启动失败：'+type(exc).__name__))
        finally:
            self.stopping=True
            while not self.events.empty():
                method,args=self.events.get_nowait()
                if method=='attach_popup':
                    try:args[-1].Complete()
                    except Exception:pass
            exited=[]
            def browser_exit(*args): exited.append(True)
            if self.surfaces:
                try:
                    env=next(iter(self.surfaces.values()))['core'].Environment
                    env.BrowserProcessExited+=browser_exit
                except Exception: pass
            for s in list(self.surfaces.values()):
                try: s['view'].Dispose(); s['form'].Dispose()
                except Exception: pass
            if self.surfaces:
                self.surfaces.clear()
                deadline=time.monotonic()+2
                while not exited and time.monotonic()<deadline:
                    self.app.DoEvents()
                    time.sleep(.02)
            if loader: loader.close()
            if ole: ole.CoUninitialize()
            if profile_lock: profile_lock.close()
            while not self.commands.empty():
                future,_,_=self.commands.get_nowait()
                if not future.done(): future.set_exception(SessionError('专用浏览器已关闭。'))

    def call(self,method,*args,timeout=50):
        if self.stopping or not self.thread.is_alive():
            raise SessionError('专用浏览器已关闭。',code='browser_closed')
        future=Future()
        self.commands.put((future,method,args))
        try: return future.result(timeout)
        except TimeoutError:
            future.cancel()
            # Cancellation can fail after the STA has started the operation. Do not
            # report executed=False or allow a caller to replay a publication.
            raise SessionError('专用浏览器等待超时，请检查官方页面是否已加载。',code='browser_timeout') from None

    def close(self):
        self.stopping=True
        if self.thread is not threading.current_thread(): self.thread.join(6)

    def _until(self,predicate,seconds,message,*,code='browser_timeout'):
        deadline=time.monotonic()+seconds
        while not self.stopping and time.monotonic()<deadline:
            self.app.DoEvents()
            self._pump_events()
            if predicate(): return
            time.sleep(.01)
        if self.stopping:
            raise SessionError('专用浏览器已关闭。',code='browser_closed')
        raise SessionError(message,code=code)

    def _pump_events(self):
        # A synchronous page load may be waiting on its auth popup's deferral.
        # Run the deferred event after its callback unwinds, even while a script
        # or navigation is pending. Ordinary caller commands stay serialized.
        try:method,args=self.events.get_nowait()
        except queue.Empty:return
        try:getattr(self,'_'+method)(*args)
        except Exception:
            # _attach_popup releases the official deferral in finally. On an
            # unsupported provider the independent verifier still tests login.
            pass

    def _login_visible(self,slot):
        state=self.surfaces.get(slot)
        return bool(state and state['form'].Visible)

    def _show_popup(self,form,parent):
        form.Owner=parent
        form.Show()

    def _surface(self,slot,environment=None,login_root=None):
        if slot in self.surfaces: return self.surfaces[slot]
        from System.Windows.Forms import Form,DockStyle,FormStartPosition
        from System.Drawing import Size
        from Microsoft.Web.WebView2.WinForms import CoreWebView2CreationProperties,WebView2
        from Microsoft.Web.WebView2.Core import CoreWebView2PermissionState
        login_root=login_root or (slot if slot in ('login','login-catalog','login-qianchuan') else '')
        interactive=bool(login_root)
        form=Form()
        form.Text='AIXKOM 工具箱 · 商家官方登录'
        form.StartPosition=FormStartPosition.CenterScreen
        form.ClientSize=Size(1280,830)
        form.ShowInTaskbar=interactive and slot==login_root
        view=WebView2()
        props=CoreWebView2CreationProperties()
        props.UserDataFolder=str(self.profile/'webview')
        props.IsInPrivateModeEnabled=False
        view.CreationProperties=props
        if slot=='worker-catalog':
            # The catalog virtualizes native-size rows and throttles animation
            # frames while hidden. Let the entire ordinary page mount at once.
            # The independent child can exceed its parent window's screen size.
            view.Size=Size(1500,7200)
        else:
            view.Dock=DockStyle.Fill
        form.Controls.Add(view)
        # Materialize both HWNDs without Show/Activate. Even the login surface
        # starts hidden; only _show below can make it visible.
        _=form.Handle
        _=view.Handle
        try:
            creation=view.EnsureCoreWebView2Async(environment)
            self._until(lambda:creation.IsCompleted,18,'Microsoft Edge WebView2 初始化超时。')
            creation.GetAwaiter().GetResult()
            core=view.CoreWebView2
            if slot.startswith('native-batch_draft-'):
                clock=core.AddScriptToExecuteOnDocumentCreatedAsync(_DRAFT_FRAME_CLOCK)
                self._until(lambda:clock.IsCompleted,5,'后台草稿未能启动页面动画计时。')
                clock.GetAwaiter().GetResult()
            core.Settings.AreHostObjectsAllowed=False
            core.Settings.IsWebMessageEnabled=False
            core.Settings.AreDevToolsEnabled=False
            core.Settings.AreDefaultContextMenusEnabled=interactive
            core.Settings.AreDefaultScriptDialogsEnabled=interactive
            core.Settings.IsStatusBarEnabled=interactive
        except Exception:
            view.Dispose(); form.Dispose()
            raise SessionError('专用 WebView2 初始化失败，请确认系统 Microsoft Edge WebView2 Runtime 已安装。') from None

        def navigate(sender,event):
            if not self.policy.allowed(str(event.Uri)): event.Cancel=True
        def popup(sender,event):
            event.Handled=True
            uri=str(event.Uri or 'about:blank')
            if not self.policy.allowed(uri):return
            if interactive:
                if self._login_visible(slot):
                    # Return from the WebView2 event before initializing its child
                    # controller; auth callbacks depend on the real window.opener.
                    deferral=event.GetDeferral()
                    self.events.put(('attach_popup',(slot,login_root,event,deferral)))
            elif not slot.startswith('verify-') and uri!='about:blank':
                core.Navigate(uri)
        def no_download(sender,event): event.Cancel=True
        def external(sender,event): event.Cancel=True
        def no_credential_prompt(sender,event): event.Cancel=True
        def permission(sender,event):
            if not interactive or not form.Visible: event.State=CoreWebView2PermissionState.Deny
        def closing(sender,event):
            if self.stopping:return
            event.Cancel=True
            form.Hide()
            if slot==login_root:
                self._hide(login_root)
                self.manual_close(slot.removeprefix('login-') if slot!='login' else None)
            elif interactive:
                self.events.put(('dispose_popup',(slot,)))
        def requested_close(sender,event):
            if interactive:self.events.put(('close_from_page',(slot,)))
        core.NavigationStarting+=navigate
        core.NewWindowRequested+=popup
        core.DownloadStarting+=no_download
        if hasattr(core,'LaunchingExternalUriScheme'):core.LaunchingExternalUriScheme+=external
        if hasattr(core,'BasicAuthenticationRequested'):core.BasicAuthenticationRequested+=no_credential_prompt
        core.PermissionRequested+=permission
        core.WindowCloseRequested+=requested_close
        form.FormClosing+=closing
        state={'view':view,'core':core,'form':form,'root':login_root,'events':(navigate,popup,no_download,permission,closing,external,no_credential_prompt,requested_close)}
        self.surfaces[slot]=state
        return state

    def _attach_popup(self,parent,root,event,deferral):
        slot=''
        try:
            src=self.surfaces.get(parent)
            if not src or not self._login_visible(parent) or not self._login_visible(root):return
            self._popup_count+=1
            slot=f'auth-popup-{self._popup_count}'
            child=self._surface(slot,src['core'].Environment,root)
            if not self._login_visible(parent):return
            event.NewWindow=child['core']
            self._show_popup(child['form'],src['form'])
            slot=''
        finally:
            deferral.Complete()
            if slot:self._dispose_popup(slot)

    def _dispose_popup(self,slot):
        if not slot.startswith('auth-popup-'):return
        state=self.surfaces.pop(slot,None)
        if state:
            state['view'].Dispose()
            state['form'].Dispose()

    def _close_from_page(self,slot):
        state=self.surfaces.get(slot)
        if state:state['form'].Close()

    def _show(self,slot='login'):
        state=self._surface(slot)
        form=state['form']
        form.Show()
        children=[s['form'] for key,s in self.surfaces.items() if key!=slot and s['root']==slot]
        for child in children:child.Show()
        (children[-1] if children else form).Activate()

    def _hide(self,slot='login'):
        for s in self.surfaces.values():
            if s['root']==slot:s['form'].Hide()

    def _visible(self):
        return any(s['root'] and s['form'].Visible for s in self.surfaces.values())

    def _handle(self,slot):
        surface=self._surface(slot)
        return {'hwnd':int(surface['form'].Handle.ToInt64()),'pid':os.getpid(),'view_hwnd':int(surface['view'].Handle.ToInt64())}

    def _url(self,slot):
        return str(self._surface(slot)['core'].Source or '')

    def _navigate(self,slot,url):
        if not self.policy.allowed(url): raise SessionError('仅允许导航到商家官方页面。')
        core=self._surface(slot)['core']
        source=str(getattr(core,'Source','') or '')
        original,target=_plan_address(source),_plan_address(url)
        fragment_move=(original is not None and target is not None and original[0]==target[0] and
                       (original[1] or target[1]))
        def at_target():
            if not _same_navigation_address(str(core.Source or ''),url):return False
            code='document.readyState!=="loading"&&('+_ADDRESS_MATCH_JS+')('+json.dumps(url)+',location.href,'+json.dumps(target[1] or None)+')'
            task=core.ExecuteScriptAsync(code)
            self._until(lambda:task.IsCompleted,3,'同页导航尚未得到业务页面回显。',code='navigation_timeout')
            return str(task.GetAwaiter().GetResult())=='true' and _same_navigation_address(str(core.Source or ''),url)
        if fragment_move and _same_navigation_address(source,url) and at_target():
            return
        outcome=[]
        requested=[]
        same_document=False
        def starting(sender,event):
            if not requested and _same_navigation_address(str(event.Uri),url):
                requested.append(event.NavigationId)
        def completed(sender,event):
            if requested and event.NavigationId==requested[0]:outcome.append(bool(event.IsSuccess))
        def changed(sender,event):
            nonlocal same_document
            same_document=not event.IsNewDocument and _same_navigation_address(str(core.Source or ''),url)
        def finished():
            # Full navigations require their own NavigationCompleted. WebView2 can also
            # report only a same-document SourceChanged for a fragment transition.
            return bool(outcome) or (not requested and same_document and at_target())
        core.NavigationStarting+=starting
        core.NavigationCompleted+=completed
        listen=bool(fragment_move and hasattr(core,'SourceChanged'))
        if listen:core.SourceChanged+=changed
        try:
            core.Navigate(url)
            self._until(finished,25,'官方页面加载超时，请检查网络或重新打开专用登录。',code='navigation_timeout')
        finally:
            if listen:core.SourceChanged-=changed
            core.NavigationCompleted-=completed
            core.NavigationStarting-=starting
        if outcome and not outcome[-1]:
            raise SessionError('官方页面加载失败，请检查网络或专用登录状态。',code='navigation_failed')

    def _evaluate(self,slot,function,args):
        core=self._surface(slot)['core']
        address=str(core.Source or '')
        if not self.policy.dom(address): raise SessionError('页面不在已核实的商家业务站点，请在专用窗口完成官方登录。')
        # Check exact current document again in the renderer before executing
        # any helper, in case it navigated between the native and JS calls.
        # .NET and Chromium sometimes serialize equivalent percent escapes
        # differently. Compare their public URL components in the renderer.
        observed=_plan_address(address) if _plan_probe_for(function,args) else None
        pairs=observed[1] if observed else None
        prefix='''(()=>{if(!(%s)(%s,location.href,%s))return {before:true};
        try{return {v:(%s)(%s)}}catch(e){return {problem:String(e.message||e).slice(0,200)}}})()'''
        code=prefix%(_ADDRESS_MATCH_JS,json.dumps(address),json.dumps(pairs or None),
                    function,json.dumps(args,ensure_ascii=True,allow_nan=False))
        try:
            task=core.ExecuteScriptAsync(code)
            self._until(lambda:task.IsCompleted,7,'等待公开页面返回结果超时。')
            payload=json.loads(str(task.GetAwaiter().GetResult()) or 'null')
        except Exception as exc:
            if isinstance(exc,SessionError) and exc.code=='browser_closed':
                raise
            raise PageTransition('官方页面未返回本次操作的可核实结果。',executed=None) from None
        if not isinstance(payload,dict):
            raise PageTransition('官方页面已切换或没有返回可核实的结果。',executed=None)
        if payload.get('before'):
            raise PageTransition('官方页面地址已在操作前更新，本次尚未执行。',executed=False)
        if 'problem' in payload: raise SessionError('官方页面控件读取失败：'+payload['problem'])
        return payload.get('v')

