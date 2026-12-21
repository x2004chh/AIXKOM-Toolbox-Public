"""Dedicated merchant login, hidden official-page readers and isolated UIA workspaces.

The app stores one advertiser number and verification times. Only WebView2
itself owns its private profile; no login storage is transferred or inspected.
"""
import json
import os
import re
import threading
import time
from concurrent.futures import Future
from contextlib import contextmanager
from pathlib import Path
from urllib.parse import parse_qs,urlsplit

from qianchuan_webview2 import PageTransition,ProfileInUse,SessionError,WebViewHost


QC='https://qianchuan.jinritemai.com'
SHOP='https://fxg.jinritemai.com'
PRODUCT='/create-ad/overall-product'
PLANS='/overall-prom'
CATALOG='/ffa/g/list'
ID=re.compile(r'[1-9][0-9]{5,19}')
KINDS=('catalog','qianchuan')
VERIFY_SECONDS=8
REPROBE_SECONDS=1.3


def _gate(url):
    parts=urlsplit(url)
    return (parts.scheme=='https' and
            (parts.hostname in ('sso.douyin.com','sso.jinritemai.com','sso.oceanengine.com','passport.oceanengine.com') or
             re.search(r'/(?:login|passport|sso)(?:/|$)',parts.path,re.I) and
             any(trusted(url,kind) for kind in KINDS)))


def kind_name(kind):
    if kind=='shop':return 'catalog'
    if kind not in KINDS:raise ValueError('请选择抖店商品管理或千川广告账户登录。')
    return kind


def trusted(url,kind):
    origin=SHOP if kind=='catalog' else QC
    parsed=urlsplit(str(url))
    return parsed.scheme+'://'+parsed.netloc==origin and not parsed.fragment.startswith('javascript:')


def owner(url):
    if not trusted(url,'qianchuan'):return ''
    ids=parse_qs(urlsplit(url).query).get('aavid',[])
    return ids[0] if len(ids)==1 and ID.fullmatch(ids[0]) else ''


def _qc(route,account=''):
    return QC+route+('?aavid='+account if account else '')


_EVIDENCE=r"""kind=>{
 const visible=e=>e.getClientRects().length&&getComputedStyle(e).visibility!=='hidden';
 const controls=[...document.querySelectorAll('a,button,[role=tab],[role=button],input')].filter(visible);
 const names=controls.map(e=>(e.innerText||e.getAttribute('aria-label')||'').trim());
 const body=(document.body?.innerText||'').slice(0,24000);
 const login=names.some(s=>['扫码登录','验证码登录','登录抖店','获取验证码','登录/注册'].includes(s))
    ||controls.some(e=>e.tagName==='INPUT' && e.type==='password');
 const denied=/暂无权限访问当前|您暂无该页面访问权限|无权访问该页面|当前账号无访问权限/.test(body);
 const accounts=[...new Set(controls.filter(e=>e.tagName==='A').map(e=>{
   try {const u=new URL(e.href);return u.origin==='https://qianchuan.jinritemai.com'&&
     ['/overall-prom','/create-ad/overall-product'].includes(u.pathname)?u.searchParams.get('aavid'):null}catch{return null}
 }).filter(x=>x&&/^[1-9]\d{5,19}$/.test(x)))];
 const sell=controls.some(e=>/^(?:rc-tabs-\d+-tab-onSale)$/.test(e.id) ||
      /^(售卖中|出售中)(?:(?:[（(][\d,]+[）)])|[\d,]+)?$/.test((e.innerText||e.getAttribute('aria-label')||'').replace(/\s/g,'')));
 const search=controls.some(e=>e.tagName==='INPUT'&&/商品名称|商品\s*ID/i.test(e.placeholder||''));
 const shop=sell&&(search||body.includes('商品管理'));
 const chooseShop=!shop&&(/请选择(?:您要进入的|要进入的|当前)?店铺|请先选择店铺|选择店铺登录/.test(body)||
     (names.includes('选择店铺')&&names.includes('进入店铺')));
 const chooseAccount=!body.includes('商品视图')&&(/请选择(?:要进入的|推广|广告)?账户|选择广告账户/.test(body));
 const dashboard=body.includes('千川乘方')&&body.includes('千川可用余额')&&body.includes('千川日预算')&&
      /(?:^|\n)直播(?:\n|$)/.test(body)&&/(?:^|\n)商品(?:\n|$)/.test(body)&&/新建乘方(?:直播|商品)/.test(body);
 const qc=dashboard||(body.includes('商品视图')&&body.includes('计划视图'))||
      (body.includes('选择要投放的商品')&&body.includes('商品乘方'));
 return {login,denied,chooseShop,chooseAccount,accounts,business:kind==='catalog'?shop:qc}
}"""


class Page:
    def __init__(self,session,slot):self.session,self.slot=session,slot
    def url(self):return self.session._browser().call('url',self.slot)
    def handle(self):return self.session._browser().call('handle',self.slot)
    def navigate(self,url):return self.session._browser().call('navigate',self.slot,url)
    def evaluate(self,js_function,args=None):return self.session._browser().call('evaluate',self.slot,js_function,args)

    def evaluate_readonly(self,js_function,args=None,timeout=3):
        """Replay a pure DOM observation only while its merchant route still matches."""
        def scope(address):
            parts=urlsplit(address)
            query=parse_qs(parts.query,keep_blank_values=True)
            fragment=parse_qs(parts.fragment.lstrip('?'),keep_blank_values=True)
            identity=tuple((bag.get(key) or []) for bag in (query,fragment) for key in
                           ('aavid','advertiser_id','adId','ad_id','planId','plan_id','promotion_id','shop_id','shopId','merchant_id'))
            return parts.scheme,parts.netloc,parts.path.rstrip('/'),identity
        original=scope(self.url())
        end=time.monotonic()+timeout
        while True:
            if scope(self.url())!=original:
                raise PageTransition('读取前业务页面或账户已切换。',executed=False)
            try:
                result=self.evaluate(js_function,args)
                if scope(self.url())!=original:raise PageTransition('读取完成后业务页面或账户已切换。',executed=True)
                return result
            except PageTransition:
                if scope(self.url())!=original or time.monotonic()>=end:raise
                time.sleep(.15)


class DedicatedSession:
    def __init__(self,profile_root,*,host_factory=WebViewHost):
        self.root=Path(profile_root)
        self.factory=host_factory
        self._lock=threading.RLock()
        self._worker=threading.Lock()
        self._native_locks={}
        self._host=None
        self._closed=False
        self._login=''
        self._epochs={k:0 for k in KINDS}
        self._verify_io={k:threading.Lock() for k in KINDS}
        self._checks={}
        self._resumed={}
        self._previous_account=''
        self._shown=set()
        self._visible_lock=threading.RLock()
        self._active_jobs=0
        self._verdicts={k:{'code':'','message':''} for k in KINDS}
        self._profile_busy=False
        self._file=self.root/'verified.json'
        self._load_saved()

    def _load_saved(self):
        try:
            data=json.loads(self._file.read_text(encoding='utf-8'))
            if not isinstance(data,dict):data={}
        except (OSError,ValueError):data={}
        self._account=str(data.get('account_id',''))
        if not ID.fullmatch(self._account):self._account=''
        self._times={k:float(v) if type(v) in (float,int) and v>0 else 0 for k in KINDS
                     for v in [(data.get('verified_at') or {}).get(k) if isinstance(data.get('verified_at'),dict) else 0]}
        self._expired={k:bool((data.get('expired') or {}).get(k)) if isinstance(data.get('expired'),dict) else False for k in KINDS}
        self._needs={k:bool(data['needs_check'].get(k)) if isinstance(data.get('needs_check'),dict) else False for k in KINDS}

    def _browser(self):
        with self._lock:
            if self._closed:raise SessionError('工具箱的专用浏览器已关闭。')
            if not self._host:
                try:
                    self._host=self.factory(self.root,self._manual_close)
                except ProfileInUse as exc:
                    self._profile_busy=True
                    for kind in KINDS:
                        self._verdicts[kind]=dict(code=exc.code,message=str(exc),profile_busy=True)
                    raise
                # Read the latest advertiser only after acquiring the profile. Another
                # window may have changed it since this instance read its startup status.
                self._load_saved()
                if self._profile_busy:
                    self._profile_busy=False
                    for kind in KINDS:
                        self._needs[kind]=True
                        self._verdicts[kind]=dict(code='',message='')
                        self._resumed.pop(kind,None)
            return self._host

    def _save(self):
        if self._host is None:return
        self.root.mkdir(parents=True,exist_ok=True)
        tmp=self._file.with_suffix('.new')
        tmp.write_text(json.dumps(dict(account_id=self._account,verified_at=self._times,expired=self._expired,needs_check=self._needs)),encoding='utf-8')
        os.replace(tmp,self._file)

    def status(self,kind='qianchuan'):
        kind=kind_name(kind)
        with self._lock:
            configured={k:bool(self._times[k]) for k in KINDS}
            verdict={k:dict(self._verdicts[k],pending=k in self._checks) for k in KINDS}
            ready={k:bool(configured[k] and not self._profile_busy and not self._needs[k] and not self._expired[k] and
                          (k!='qianchuan' or self._account)) for k in KINDS}
            available=ready[kind] and not self._login and kind not in self._checks
            reasons={}
            for k in KINDS:
                label='抖店' if k=='catalog' else '千川'
                previous=configured[k] or (self.root/'webview').is_dir()
                initial=f'请验证已有{label}会话，或打开专用窗口登录。' if previous else f'请先在工具箱完成{label}专用登录。'
                if not ready[k] and not verdict[k]['code']:
                    verdict[k]['code']='login_verification' if previous else 'login_required'
                reasons[k]=(f'正在验证专用{label}页面。' if verdict[k]['pending'] else
                            verdict[k]['message'] or ('请完成当前官方登录后验证。' if self._login==k else
                            '' if ready[k] else initial))
            return dict(kind='dedicated',login_open=bool(self._login),login_kind=self._login,account_id=self._account,
                        expected_account_id=self._account,configured=configured,ready=ready,verified_at=dict(self._times),
                        expired=dict(self._expired),available=bool(available),reason=reasons[kind],
                        reasons=reasons,verification=verdict)

    def resume(self,account_hint=''):
        """Reopen only hidden business pages; confirmed identities come from the live page."""
        with self._lock:
            if isinstance(account_hint,str) and ID.fullmatch(account_hint):
                self._previous_account=account_hint
            has_profile=(self.root/'webview').is_dir()
            now=time.monotonic()
            for kind in KINDS:
                if self._closed or self._login or self._active_jobs or kind in self._checks:
                    continue
                if not (has_profile or self._times[kind] or self._needs[kind]):
                    continue
                if kind in self._resumed:
                    code=self._verdicts[kind]['code']
                    interval=5 if self._profile_busy else 60
                    if code not in ('session_busy','login_verification','page_loading') or now-self._resumed[kind]<interval:
                        continue
                self._resumed[kind]=now
                epoch=self._epochs[kind]
                future,start=self._reserve_check(kind,epoch)
                if start:
                    threading.Thread(target=self._verify,args=(kind,epoch,future),daemon=True,
                                     name='Restore merchant session '+kind).start()
            return self.status()

    def open_login(self,kind='qianchuan'):
        return self.view_login(kind)

    def view_login(self,kind='qianchuan'):
        kind=kind_name(kind)
        slot='login-'+kind
        with self._visible_lock:
            with self._lock:
                if self._active_jobs:
                    raise SessionError('专用后台正在读取或核对，请等当前任务结束后再切换登录。',code='session_busy',kind=kind)
                browser=self._browser()
                previous=self._login
                if previous!=kind and kind not in self._checks:
                    self._epochs[kind]+=1
                    self._verdicts[kind]=dict(code='',message='')
                    if self._times[kind]:
                        self._needs[kind]=True
                        self._save()
                self._login=kind
                opened=kind in self._shown
            try:
                if previous and previous!=kind:browser.call('hide','login-'+previous)
                browser.call('show',slot)
                if not opened:
                    Page(self,slot).navigate(SHOP+CATALOG if kind=='catalog' else _qc(PLANS))
                    with self._lock:self._shown.add(kind)
            except Exception:
                with self._lock:
                    if self._login==kind:self._login=''
                browser.call('hide',slot)
                raise
        return self.status(kind)

    def _evidence(self,page,kind):
        if not trusted(page.url(),kind):return None
        return page.evaluate_readonly(_EVIDENCE,kind) or {}

    def _account_hint(self):
        with self._lock:
            if 'qianchuan' not in self._shown:return self._account or self._previous_account
        visible=Page(self,'login-qianchuan')
        address=visible.url()
        if not trusted(address,'qianchuan') or _gate(address):return ''
        if owner(address):return owner(address)
        try: observed=self._evidence(visible,'qianchuan') or {}
        except SessionError:return ''
        ids=[s for s in observed.get('accounts',[]) if isinstance(s,str) and ID.fullmatch(s)]
        return ids[0] if len(ids)==1 and not observed.get('login') else ''

    def _validate_login(self,kind,epoch):
        # This profile-only probe is also used after app restarts and when the
        # visible login ends on a portal, popup, callback or account-choice page.
        self._browser()
        page=Page(self,'verify-'+kind)
        account=self._account_hint() if kind=='qianchuan' else ''
        route=CATALOG if kind=='catalog' else PLANS
        def check_generation():
            with self._lock:
                if self._epochs[kind]!=epoch or self._closed:
                    raise SessionError('商家登录窗口已切换，请再验证当前会话。',code='session_busy',kind=kind)
        def navigate():
            check_generation()
            page.navigate(SHOP+CATALOG if kind=='catalog' else _qc(PLANS,account))
        navigate()
        start=time.monotonic()
        deadline=start+VERIFY_SECONDS
        probed_again=False
        last_code='login_verification'
        while True:
            check_generation()
            url=page.url()
            trusted_page=trusted(url,kind)
            at_gate=_gate(url)
            data={}
            if trusted_page and not at_gate:
                try:
                    data=self._evidence(page,kind) or {}
                except SessionError:
                    # React/SSO may replace the document between Source and the
                    # renderer read. Only a fresh, stable document may succeed.
                    data={}
            observed=owner(url) if kind=='qianchuan' else ''
            if data.get('denied'):
                raise SessionError('已收到官方页面的访问权限提示，请核对当前店铺或广告账户的业务权限。',code='permission_required',kind=kind)
            if data.get('chooseShop'):
                last_code='shop_selection'
            elif data.get('chooseAccount'):
                last_code='account_selection'
            elif at_gate or data.get('login'):
                last_code='login_required'
            elif trusted_page and urlsplit(url).path.rstrip('/')==route:
                if data.get('business'):
                    if kind=='catalog' or observed and (not account or observed==account):
                        if page.url()!=url:continue
                        return observed
                    if account and observed and observed!=account:
                        raise SessionError('验证页显示的广告账户与所选账户不一致，请在千川登录窗口核对。',code='account_mismatch',kind=kind)
                last_code='account_selection' if kind=='qianchuan' and not observed else 'page_loading'
            else:
                last_code='login_verification'
            # A bare Qianchuan portal may provide one unambiguous account link.
            if kind=='qianchuan' and not account and data and not data.get('login'):
                links=[s for s in data.get('accounts',[]) if isinstance(s,str) and ID.fullmatch(s)]
                discovered=observed or (links[0] if len(links)==1 else '')
                if discovered:
                    account=discovered
                    navigate()
                    continue
            now=time.monotonic()
            if now>=deadline:break
            if not probed_again and now-start>=REPROBE_SECONDS and last_code in ('login_required','login_verification'):
                probed_again=True
                navigate()
                continue
            time.sleep(min(.2,deadline-now))
        messages={
            'login_required':'专用业务页仍返回官方登录或验证码页面，请在专用登录窗完成认证后再次验证。',
            'shop_selection':'官方页面要求先选择店铺，请在抖店登录窗进入目标店铺后再次验证。',
            'account_selection':'官方页面尚未确认唯一广告账户，请在千川登录窗选择目标广告账户后再次验证。',
            'page_loading':('已到达官方商品管理页，尚未读到商品查询和售卖中标签，请稍后再次验证。' if kind=='catalog' else
                            '已到达千川账户页，尚未读到乘方商品或计划视图，请稍后再次验证。'),
            'login_verification':'已重新打开官方业务入口，仍未取得可验证的业务页面。请查看保留的专用登录窗，并核对网络或页面提示。'}
        raise SessionError(messages[last_code],code=last_code,kind=kind)

    def _reserve_check(self,kind,epoch):
        old=self._checks.get(kind)
        if old and old[0]==epoch:return old[1],False
        future=Future()
        self._checks[kind]=(epoch,future)
        return future,True

    def _verify(self,kind,epoch,future):
        failure=None
        try:
            with self._verify_io[kind]:
                account=self._validate_login(kind,epoch)
            with self._lock:
                if self._epochs[kind]!=epoch or self._closed:
                    raise SessionError('商家登录窗口已切换，请再验证当前会话。',code='session_busy',kind=kind)
                if kind=='qianchuan':self._account=account
                self._times[kind]=time.time()
                self._expired[kind]=self._needs[kind]=False
                self._resumed[kind]=time.monotonic()
                self._verdicts[kind]=dict(code='',message='')
                self._save()
        except Exception as exc:
            if not isinstance(exc,SessionError) or not exc.code:
                exc=SessionError('未能从专用业务页完成验证，请检查网络和系统 WebView2 后重试。',code='login_verification',kind=kind)
            with self._lock:
                if self._epochs[kind]==epoch and not self._closed and not isinstance(exc,ProfileInUse):
                    self._needs[kind]=True
                    if exc.code=='login_required':self._expired[kind]=bool(self._times[kind])
                    self._verdicts[kind]=dict(code=exc.code,message=str(exc))
                    if exc.code!='session_busy':
                        try:self._save()
                        except OSError:pass
            failure=exc
        finally:
            with self._lock:
                if self._checks.get(kind)==(epoch,future):self._checks.pop(kind)
            if failure is None:future.set_result(True)
            else:future.set_exception(failure)

    def _manual_close(self,kind=None):
        # FormClosing runs on the WebView STA. Publish state now and verify on
        # a worker; never block the browser event waiting on its own command queue.
        with self._lock:
            kind=kind or self._login
            if not kind or self._login!=kind or self._closed:return
            self._login=''
            epoch=self._epochs[kind]
            future,start=self._reserve_check(kind,epoch)
        if start:
            threading.Thread(target=self._verify,args=(kind,epoch,future),daemon=True,name='Verify closed merchant login').start()

    def finish_login(self,kind=None):
        with self._lock:
            current=self._login
            requested=kind_name(kind) if kind else current or 'qianchuan'
            if self._active_jobs:
                raise SessionError('专用后台有任务正在运行，请结束后验证登录。',code='session_busy',kind=requested)
            epoch=self._epochs[requested]
            future,start=self._reserve_check(requested,epoch)
        if start:self._verify(requested,epoch,future)
        future.result()
        with self._visible_lock:
            with self._lock:
                hide=self._login==requested and self._epochs[requested]==epoch
                if hide:self._login=''
            if hide:self._browser().call('hide','login-'+requested)
        return self.status(requested)

    def _expire(self,kind,message,code='login_required'):
        with self._lock:
            if code=='login_required':self._expired[kind]=bool(self._times[kind])
            self._needs[kind]=True
            self._verdicts[kind]=dict(code=code,message=message)
            self._save()
        raise SessionError(message,code=code,kind=kind)

    def _check(self,kind,expected):
        with self._lock:
            if self._login or kind in self._checks:raise SessionError('商家登录或验证正在进行，请等待验证完成。',code='session_busy',kind=kind)
            state=self.status(kind)
            if not state['ready'][kind]:
                fallback='login_verification' if self._times[kind] or (self.root/'webview').is_dir() else 'login_required'
                raise SessionError(state['reason'],code=self._verdicts[kind]['code'] or fallback,kind=kind)
            if expected and str(expected)!=self._account:raise SessionError('专用窗口的广告账户与本次指定账户不符。',code='account_mismatch',kind=kind)
            return self._account

    def require_ready(self,kind):
        return self._check(kind_name(kind),None)

    def _origin(self,page,kind,expected,route=None):
        url=page.url()
        if _gate(url):
            self._expire(kind,'专用会话已返回官方认证页面，请在工具箱验证或重新登录。')
        if not trusted(url,kind):
            self._expire(kind,'业务页面仍在跳转或未抵达所选入口，请重新验证专用会话。','login_verification')
        observed=owner(url) if kind=='qianchuan' else ''
        if kind=='qianchuan' and observed!=expected:
            self._expire(kind,'专用会话的广告账户已变更或未返回完整广告账户 ID，请重新验证。','account_mismatch' if observed else 'account_selection')
        if route and urlsplit(url).path.rstrip('/')!=route:
            data=self._evidence(page,kind)
            if data and data.get('denied'):raise SessionError('当前登录账号无权访问所需的商家页面。')
            raise SessionError('官方业务页面未进入预期路径，请核对专用账号权限或登录。')

    def _read_origin(self,page,kind,account,route=None):
        deadline=time.monotonic()+3
        while True:
            address=page.url()
            if (trusted(address,kind) and not _gate(address)
                    and (not route or urlsplit(address).path.rstrip('/')==route)
                    and (kind!='qianchuan' or owner(address)==account)):
                return
            if time.monotonic()>=deadline:
                self._origin(page,kind,account,route)
                return
            time.sleep(.15)

    def _read_evidence(self,page,kind,account,route):
        deadline=time.monotonic()+4
        while True:
            self._read_origin(page,kind,account,route)
            try:
                data=self._evidence(page,kind)
                if data is not None:return data
            except PageTransition:
                pass
            if time.monotonic()>=deadline:
                raise SessionError('官方业务页在加载时连续切换，稍后可重新读取。',code='page_loading',kind=kind)
            time.sleep(.15)

    @contextmanager
    def _job(self,kind,expected,lock):
        if not lock.acquire(blocking=False):raise SessionError('同一专用工作区正处理另一项任务，稍后可继续。')
        try:
            with self._lock:
                account=self._check(kind,expected)
                self._active_jobs+=1
            try:yield account
            finally:
                with self._lock:self._active_jobs-=1
        finally:lock.release()

    @contextmanager
    def page(self,kind,route,expected_account_id=None):
        kind=kind_name(kind)
        if (kind,route) not in {('catalog',CATALOG),('qianchuan',PLANS),('qianchuan',PRODUCT)}:
            raise ValueError('未知的专用后台业务页面。')
        with self._job(kind,expected_account_id,self._worker) as account:
            page=Page(self,'worker-catalog' if kind=='catalog' else 'worker')
            page.navigate(SHOP+CATALOG if kind=='catalog' else _qc(route,account))
            info=self._read_evidence(page,kind,account,route)
            if info and info.get('login'):self._expire(kind,'专用页面正在等待官方登录，请重新登录。')
            if info and info.get('denied'):raise SessionError('已登录的商家账号暂无此页面权限。')
            try:
                yield page,account
                self._read_origin(page,kind,account)
            finally:
                # This never-shown surface belongs solely to a single reader.
                # Drop its local selection form between SKUs without touching
                # any interactive or native edit slot.
                page.navigate('about:blank')

    @contextmanager
    def workbench_window(self,kind,expected_account_id=None,product_id=None):
        if kind not in ('draft','batch_draft','existing','plans','roi','receipt'):raise ValueError('未知的专用核对工作区。')
        if product_id is not None and not ID.fullmatch(str(product_id)):raise ValueError('专用草稿须使用完整商品 ID。')
        with self._lock:lock=self._native_locks.setdefault(kind,threading.Lock())
        with self._job('qianchuan',expected_account_id,lock) as account:
            # Each advertiser gets independent in-memory form slots, so changing
            # accounts never replaces another advertiser's unsaved page.
            slot='native-'+kind+'-'+account
            if kind=='draft' and product_id is not None:slot+='-'+str(product_id)
            page=Page(self,slot)
            if kind=='batch_draft' or page.url() in ('','about:blank'):
                page.navigate(_qc(PRODUCT if kind in ('draft','batch_draft') else PLANS,account))
            self._origin(page,'qianchuan',account)
            url=urlsplit(page.url())
            if url.path.rstrip('/') not in (PRODUCT,PLANS,'/edit-ad/overall-product','/overall-product/edit'):
                raise SessionError('该专用工作区未在官方商品乘方页面。')
            target=self._browser().call('handle',slot)
            yield dict(target,account_id=account,url=_qc(url.path,account),page=page)
            self._origin(page,'qianchuan',account)

    def close(self):
        with self._lock:
            self._closed=True
            host,self._host=self._host,None
            self._login=''
        if host:host.close()


class DedicatedReader:
    def __init__(self,session):self.session=session
    def catalog(self):
        from qianchuan_web_catalog import read_catalog
        with self.session.page('catalog',CATALOG) as (page,_):return read_catalog(page)
    def accounts(self,product_id,expected_account_id=None):
        from qianchuan_web_accounts import read_accounts
        with self.session.page('qianchuan',PRODUCT,expected_account_id) as (page,account):
            return read_accounts(page,product_id,account)
    def plan_relations(self,selectors=None,product_ids=None,expected_account_id=None,*,
                       prefer_product_filter=False,on_progress=None,single_product_only=False):
        from qianchuan_web_plans import IncompleteProductResult,UnverifiedPlanScope,read_plan_relations
        expected=expected_account_id
        for attempt in range(2):
            with self.session.page('qianchuan',PLANS,expected) as (page,account):
                if expected is not None and account!=expected:
                    raise SessionError('重新读取计划列表时投放户已变化。',code='account_mismatch',kind='qianchuan')
                expected=account
                try:
                    return read_plan_relations(page,selectors,product_ids,expected_account_id=account,
                                               prefer_product_filter=prefer_product_filter,on_progress=on_progress,
                                               single_product_only=single_product_only)
                except (UnverifiedPlanScope,IncompleteProductResult) as exc:
                    if isinstance(exc,IncompleteProductResult):
                        if exc.account_id!=account or list(product_ids or [])!=[exc.product_id]:
                            raise SessionError('计划视图回显的投放户或商品与本次查询不一致。',kind='qianchuan') from exc
                    if attempt or not single_product_only:
                        raise
    def product_view(self,products,expected_account_id=None):
        from qianchuan_web_plans import read_product_view
        with self.session.page('qianchuan',PLANS,expected_account_id) as (page,account):
            return read_product_view(page,products,expected_account_id=account)

