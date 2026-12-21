"""Operate one existing signed-in shop window using nonfocusing accessibility patterns.

The binding is process-local and only identifies an HWND/PID/account. No credentials
or merchant data are read from browser storage. A user taking the window interrupts
the operation, including any automatic cleanup.
"""
import ctypes
import re
import sys
import threading
from contextlib import contextmanager
from dataclasses import dataclass
from urllib.parse import parse_qs, urlsplit

import doudian_workbench as shop
import workbench_quiet as quiet
from qianchuan_workbench_form import DraftWindow, _AUTHOR_HEADER, _fresh_page, _one, _wait
from qianchuan_workbench_receipt import OfficialPlanView


class Unavailable(quiet.BackgroundUnavailable):
    pass


class NoSeparateWindow(Unavailable):
    """No independent plan list exists. A lost/interrupted lease is different."""


_KINDS = {'catalog', 'plans', 'product_view', 'accounts'}
_LOCK = threading.Lock()
_BIND_LOCK = threading.Lock()
_binding = None


@dataclass
class Surface:
    hwnd: int
    pid: int
    title: str
    account: str
    mode: str
    minimized: bool
    doc: object
    product: str = ''

    def public(self):
        return {'id': str(self.hwnd), 'title': self.title, 'account_id': self.account,
                'minimized': self.minimized,'view':self.mode,'current_product_id':self.product}


def _kind(kind):
    if kind not in _KINDS:
        raise ValueError('无法识别工作台读取类型。')
    return kind


@contextmanager
def _com():
    if sys.platform != 'win32':
        raise Unavailable('后台工作台读取需要 Windows。')
    import comtypes
    comtypes.CoInitialize()
    try:
        yield
    finally:
        comtypes.CoUninitialize()


class _Inventory(shop._UI):
    owner = staticmethod(OfficialPlanView.owner)
    _context = OfficialPlanView._context

    def __init__(self):
        self._init_automation(quiet_client=True)

    def url(self, doc):
        value = self._value(doc)
        if value:
            return value
        pattern = self._pattern(doc, 'LegacyIAccessible')
        return (pattern.CurrentValue if pattern else '') or ''

    def docs(self, hwnd):
        return self._nodes(self.api.ElementFromHandle(hwnd), 'Document')

    def _mode(self, doc, kind):
        address = self.url(doc)
        if kind == 'catalog':
            if doc.CurrentName == '商品管理' and shop._official(address):
                sell = [t for t in self._nodes(doc, 'TabItem', '售卖中') if
                        re.fullmatch(r'rc-tabs-\d+-tab-onSale', t.CurrentAutomationId or '')]
                if len(sell) == 1 and (pattern := self._pattern(sell[0], 'SelectionItem')) and pattern.CurrentIsSelected:
                    return ('', '售卖中')
            return None
        if (doc.CurrentName != '投放管理' or urlsplit(address).netloc!='qianchuan.jinritemai.com'
                or urlsplit(address).fragment or not self.owner(address)):
            return None
        for mode in ('商品视图', '计划视图'):
            account = self._context(doc, mode)
            if account:
                if set(self._names(doc,'Button')) & {'确认修改','保存修改','发布计划','取消','保存'}:
                    return None
                return (account, mode)
        return None

    def draft_product(self, doc, allow_empty=False):
        address=self.url(doc)
        owner=parse_qs(urlsplit(address).query).get('aavid',[])
        if doc.CurrentName!='商品乘方' or not _fresh_page(address) or len(owner)!=1:
            return None
        words=self._names(doc,'Text')
        if ('选择要投放的商品' not in words or
                any(s in words for s in ('我的视频','选择素材','确认离开','确定要关闭联盟合作达人自动投吗')) or
                self._nodes(doc,'Edit','请输入商品名称/ID搜索')):
            return None
        if allow_empty and words.count('已添加：0/30')==1 and '已添加：1/30' not in words:
            return owner[0],''
        if words.count('已添加：1/30')!=1:
            return None
        products=[]
        for el in self._nodes(doc,'DataItem'):
            matches=re.findall(r'\sID\s*[:：]\s*([1-9][0-9]{5,19})(?=\s|$)',el.CurrentName or '')
            if len(matches)!=1:
                continue
            row=self.api.ControlViewWalker.GetParentElement(el)
            cells=self._nodes(row,'DataItem') if row else []
            if cells and self.api.CompareElements(cells[0],el) and self._nodes(row,'Button','添加自选素材') and self._nodes(row,'Button','删除'):
                products.extend(matches)
        return (owner[0],products[0]) if len(products)==1 else None

    def surfaces(self, kind, expected, plan_id=None,inspect_all=False,exclude=None):
        foreground = quiet.foreground_owner()
        eligible, issues = [], []
        user = ctypes.windll.user32
        from qianchuan_owned_surface import owned_handle
        dedicated=owned_handle()
        for hwnd in shop._workbench_handles(include_minimized=True,inspect_all=inspect_all):
            if hwnd==exclude:
                continue
            if hwnd == foreground or quiet.window_group(hwnd)==foreground:
                if inspect_all:
                    if any(self._context(doc,'计划视图')==str(expected) for doc in self.docs(hwnd)):
                        raise Unavailable('独立的同账户计划列表正在前台使用，本次跨计划复核已停止。')
                issues.append('抖店窗口正在前台使用。切回工具箱或其他软件后可后台读取。')
                continue
            minimized = bool(user.IsIconic(hwnd))
            try:
                docs = self.docs(hwnd)
                detected = [(doc, mode) for doc in docs if (mode := self._mode(doc, kind))]
                drafts = [doc for doc in docs if kind!='catalog' and _fresh_page(self.url(doc))]
                if kind=='existing':
                    from qianchuan_existing_edit import _NativeEditor
                    inspector=object.__new__(_NativeEditor)
                    inspector.u,inspector.api,inspector.name_cache=self.u,self.api,self.name_cache
                    inspector.ident={'advertiser_id':str(expected),'plan_id':str(plan_id)}
                    editors=[doc for doc in docs if inspector._editor(doc)]
                    other_edits=any(self._nodes(doc,'Button','保存修改') for doc in docs)
                    if len(editors)==1:
                        detected=[(editors[0],(str(expected),'现有计划编辑'))]
                    elif drafts or other_edits:
                        detected=[]
                    else:
                        detected=[pair for pair in detected if pair[1][1]=='计划视图']
                # List and draft can be separately exposed by the same app.
                # Preserve all pre-existing documents before opening our own.
                product=''
                if kind=='draft' and len(drafts)==1 and (identity:=self.draft_product(drafts[0],allow_empty=True)):
                    doc,account,product,mode=drafts[0],identity[0],identity[1],'商品乘方草稿'
                elif len(detected)==1 and (kind!='draft' or not drafts and detected[0][1][1]=='商品视图'):
                    doc,(account,mode)=detected[0]
                elif not detected and len(drafts)==1 and kind=='accounts' and (identity:=self.draft_product(drafts[0])):
                    doc,account,product,mode=drafts[0],identity[0],identity[1],'已有草稿'
                else:
                    if drafts:
                        issues.append('工作台保留了未提交的商品乘方页。可保留草稿，另开「乘方 → 商品 → 商品视图」工作台窗口，然后返回工具箱。')
                        continue
                    issues.append('最小化窗口未公开可唯一识别的列表控件。' if minimized
                                  else '该工作台未显示所需官方列表，或正在查看详情、编辑或弹窗。')
                    continue
                if kind != 'catalog' and expected and account != str(expected):
                    issues.append('该后台窗口的广告账户与指定账户不符。')
                    continue
                buf=ctypes.create_unicode_buffer(512)
                user.GetWindowTextW(hwnd,buf,len(buf))
                eligible.append(Surface(hwnd,quiet.window_pid(hwnd),buf.value or '抖店工作台',account,mode,minimized,doc,product))
            except Exception as exc:
                if inspect_all:
                    raise Unavailable('独立后台工作台在核实身份时发生变化，请重新查询。') from exc
                issues.append('后台窗口未提供所需的辅助功能控件。' + (str(exc) if isinstance(exc,Unavailable) else ''))
        if dedicated and not eligible:
            raise Unavailable('工具箱专用页面未公开可识别的'+
                {'existing':'原计划编辑','draft':'商品乘方草稿','plans':'现有计划列表','accounts':'本款可选抖音号',
                 'product_view':'商品视图','catalog':'在售商品列表'}.get(kind,'商家业务')+
                '控件。请在工具箱核对专用登录和广告账户，然后重新读取。')
        return eligible, list(dict.fromkeys(issues))

    def list_doc(self, surface):
        matches = []
        for doc in self.docs(surface.hwnd):
            mode = self._mode(doc, 'plans')
            if mode and mode[0] == surface.account:
                matches.append((doc, mode[1]))
        return matches[0] if len(matches) == 1 else None

    def select(self, surface, target):
        quiet.current().check()
        pair = self.list_doc(surface)
        if not pair:
            raise Unavailable('当前窗口已离开原广告账户的普通商品列表，无法切换视图。')
        doc, mode = pair
        if mode != target:
            tabs = [t for t in self._nodes(doc,'TabItem')
                    if re.sub(r'^Tab\s+\d+\s+of\s+\d+\s+','',t.CurrentName or '') == target
                    and t.CurrentIsEnabled and self._pattern(t,'SelectionItem')]
            tab = _one(tabs, target)
            action = self._pattern(tab,'LegacyIAccessible')
            if action and action.CurrentDefaultAction in ('点击','按','单击'):
                action.DoDefaultAction()
            else:
                self._pattern(tab,'SelectionItem').Select()
            def selected():
                current = self.list_doc(surface)
                return current and current[1] == target and current[0]
            doc = _wait(selected,'官方列表未回读到所选视图。')
        return doc

    def fresh(self, surface, exclude=()):
        matches = []
        for doc in self.docs(surface.hwnd):
            url = self.url(doc)
            if (doc.CurrentName == '商品乘方' and _fresh_page(url) and not any(self.api.CompareElements(doc,old) for old in exclude)
                    and parse_qs(urlsplit(url).query).get('aavid') == [surface.account]):
                matches.append(doc)
        return matches[0] if len(matches) == 1 else None


def _selection(surfaces, issues, binding, product=None):
    choices = surfaces
    if binding:
        choices = [s for s in surfaces if s.hwnd == binding[0] and s.pid == binding[1]
                   and (not s.account or not binding[2] or s.account == binding[2])]
        if not choices:
            return None, '所绑定的工作台窗口已关闭、切换或暂不可用。' + ' '.join(issues)
    lists=[s for s in choices if not s.product]
    if lists:
        choices=lists
    elif product and choices:
        matches=[s for s in choices if s.product==product]
        if not matches:
            return None,'当前窗口保留的草稿属于其他商品。请保留草稿，另开工作台「乘方 → 商品 → 商品视图」窗口，再返回工具箱继续本批次。'
        choices=matches
    if len(choices) == 1:
        chosen=choices[0]
        return chosen, ('可读取草稿中的商品 '+chosen.product+'。查询其他商品时，可保留草稿并另开商品视图窗口。' if chosen.product else '')
    if len(choices) > 1:
        return None, '检测到多个可用后台工作台，请选择用于本次读取的窗口。'
    return None, ' '.join(issues) or '未找到已登录的后台抖店工作台。请先打开所需官方列表，再返回工具箱。'


def _get_binding():
    with _BIND_LOCK:
        return _binding


@contextmanager
def background_action(kind,expected_account_id=None,product_id=None,*,allow_open=False):
    if kind not in ('draft','existing'):
        raise Unavailable('此操作尚未接入静默后台工作台。')
    if not _LOCK.acquire(blocking=False):
        raise Unavailable('另一个后台操作正在使用工作台。')
    try:
        with _com():
            ui=_Inventory()
            if kind=='existing':
                if not all(re.fullmatch(r'[1-9][0-9]{5,19}',str(v)) for v in (expected_account_id,product_id)):
                    raise Unavailable('现有计划静默操作需要完整广告账户和计划 ID。')
                windows,issues=ui.surfaces(kind,expected_account_id,plan_id=product_id)
            else:
                windows,issues=ui.surfaces(kind,expected_account_id)
            binding=_get_binding()
            if binding:
                windows=[s for s in windows if (s.hwnd,s.pid)==binding[:2] and (not binding[2] or s.account==binding[2])]
            if kind=='existing':
                matching=[s for s in windows if s.mode=='现有计划编辑'] or [s for s in windows if s.mode=='计划视图']
                if len(matching)!=1:
                    raise Unavailable('请在后台工作台保留目标计划的编辑页，或在该广告账户打开普通「商品 → 计划视图」。'+' '.join(issues))
            else:
                matching=[s for s in windows if s.mode=='商品乘方草稿' and
                          (not s.product or not product_id or s.product==str(product_id))]
                if not matching and allow_open:
                    matching=[s for s in windows if s.mode=='商品视图']
            if len(matching)!=1:
                raise Unavailable('请在一个后台工作台打开目标商品的乘方草稿或空白草稿'
                                  +('，也可打开该账户的商品视图' if allow_open else '')
                                  +'，再返回工具箱。将保留其他商品的草稿。'+' '.join(issues))
            selected=matching[0]
            lease=quiet.Lease(selected.hwnd,selected.pid)
            if kind=='draft':
                lease.draft_source=selected
            with quiet.use(lease):
                yield selected
                lease.check()
    finally:
        _LOCK.release()


@contextmanager
def separate_background_list(advertiser_id, editor_handle):
    outer=quiet.current()
    if outer:
        outer.check()
    locked=False
    if not outer:
        locked=_LOCK.acquire(blocking=False)
        if not locked:
            raise Unavailable('工作台正被另一项后台操作使用。')
    try:
        with _com():
            ui=_Inventory()
            candidates,_=ui.surfaces('plans',str(advertiser_id),inspect_all=True,exclude=editor_handle)
            choices=[w for w in candidates if w.hwnd!=editor_handle and w.account==str(advertiser_id) and w.mode=='计划视图']
            if outer:
                outer.check()
            if not choices:
                raise NoSeparateWindow('没有唯一独立的同账户后台计划列表。')
            if len(choices)>1:
                raise Unavailable('检测到多个独立同账户计划列表，无法唯一确认复核窗口。')
            chosen=choices[0]
            lease=quiet.Lease(chosen.hwnd,chosen.pid)
            lease.parent=outer
            with quiet.use(lease):
                if outer:
                    outer.check()
                def document():
                    view=ui.list_doc(chosen)
                    if not view or view[1]!='计划视图':
                        raise Unavailable('独立计划列表已切换，不能恢复原分页。')
                    return view[0]
                with _preserve_page(ui,document):
                    yield chosen
                lease.check()
    finally:
        if locked:
            _LOCK.release()
        if outer:
            outer.check()


def background_status(kind='accounts', expected_account_id=None):
    kind = _kind(kind)
    binding = _get_binding()
    try:
        with _com():
            windows, issues = _Inventory().surfaces(kind, expected_account_id)
            chosen, reason = _selection(windows, issues, binding)
            return {'available': chosen is not None, 'reason': reason,
                    'windows': [s.public() for s in windows], 'bound_window_id': str(binding[0]) if binding else ''}
    except (RuntimeError, OSError, ImportError) as exc:
        return {'available': False,'reason': str(exc),'windows': [],'bound_window_id': str(binding[0]) if binding else ''}


def bind_background_window(window_id, expected_account_id=None, kind='accounts'):
    global _binding
    if not re.fullmatch(r'[1-9]\d{0,19}',str(window_id)):
        raise ValueError('工作台窗口标识无效。')
    kind = _kind(kind)
    with _com():
        windows, issues = _Inventory().surfaces(kind, expected_account_id)
        matches = [s for s in windows if str(s.hwnd) == str(window_id)]
        if len(matches) != 1:
            raise Unavailable('所选后台窗口已不可用。' + ' '.join(issues))
        window = matches[0]
        with _BIND_LOCK:
            _binding = window.hwnd,window.pid,window.account
        return {'available':True,'reason':'','bound_window_id':str(window.hwnd),'windows':[s.public() for s in windows]}


def release_background_window():
    global _binding
    with _BIND_LOCK:
        _binding = None
    return {'bound_window_id':''}


def _page_controls(ui,doc):
    nodes=ui._nodes(doc,'ListItem')
    previous=[n for n in nodes if n.CurrentName in ('上一页','left')]
    if not previous:
        return [],None
    if len(previous)!=1:
        raise Unavailable('列表有多个分页区域，无法保证恢复原页。')
    parent=ui.api.ControlViewWalker.GetParentElement(previous[0])
    numbers=[n for n in ui._nodes(parent,'ListItem') if re.fullmatch(r'[1-9][0-9]*',n.CurrentName or '')]
    if not previous[0].CurrentIsEnabled:
        return numbers,1
    active=[]
    for page in numbers:
        selected=ui._pattern(page,'SelectionItem')
        aria=page.GetCurrentPropertyValue(ui.u.UIA_AriaPropertiesPropertyId) or ''
        classes=(page.CurrentClassName or '').split()
        if ((selected and selected.CurrentIsSelected) or re.search(r'(?:^|;)current=(?:page|true)(?:;|$)',aria)
                or {'ant-pagination-item-active','arco-pagination-item-active'}.intersection(classes)):
            active.append(int(page.CurrentName))
    return numbers,active[0] if len(active)==1 else None


@contextmanager
def _preserve_page(ui,document):
    pages,original=_page_controls(ui,document())
    if pages and original is None:
        raise Unavailable('当前页码无法读取；请在官方列表选择第 1 页后再查询。')
    try:
        yield
    finally:
        quiet.current().check()
        if original is not None:
            current,number=_page_controls(ui,document())
            if number != original:
                # Small paginators expose all numbers. Large lists may hide
                # the old number; navigating via numbered ranges is unsafe.
                matches=[n for n in current if n.CurrentName==str(original) and n.CurrentIsEnabled]
                if len(matches)!=1:
                    raise Unavailable('列表已读取，但当前分页控件未提供恢复原页的入口。')
                ui._invoke(matches[0])
                _wait(lambda:_page_controls(ui,document())[1]==original,'未能回读原列表页码。')


@contextmanager
def _catalog_position(surface):
    view=shop._UI()
    if not view.api.CompareElements(view.doc,surface.doc):
        raise Unavailable('商品管理页面已切换。')
    def field():
        form=view.api.ControlViewWalker.GetParentElement(view._button('查询'))
        fields=[n for n in view._nodes(form,'Edit') if n.CurrentName.startswith(shop._KEYWORD)]
        return _one(fields,'商品名称/ID搜索框')
    keyword=view._value(field())
    view._filters_clear(saved_keyword=keyword)
    if keyword and not view._pattern(field(),'Value'):
        raise Unavailable('后台无法恢复原商品搜索词。')
    with _preserve_page(view,lambda:view.doc):
        try:
            yield
        finally:
            quiet.current().check()
            view._sell_tab()
            if keyword and view._value(field())!=keyword:
                if view._value(field()) not in ('',None):
                    raise Unavailable('商品搜索词已被更改，保留当前输入。')
                value=view._pattern(field(),'Value')
                value.SetValue(keyword)
                if view._value(field())!=keyword:
                    raise Unavailable('原商品搜索词未回显。')
                view._invoke(view._button('查询'))
                _wait(lambda:view._value(field())==keyword and view.snapshot(),'原商品筛选未恢复。')


@contextmanager
def background_workbench(kind, expected_account_id=None, *, product_id=None):
    kind = _kind(kind)
    if not _LOCK.acquire(blocking=False):
        raise Unavailable('另一个后台读取正在使用工作台，稍后可继续。')
    try:
        with _com():
            ui = _Inventory()
            windows, issues = ui.surfaces(kind, expected_account_id)
            selected, reason = _selection(windows, issues, _get_binding(), product_id)
            if not selected:
                raise Unavailable(reason)
            lease = quiet.Lease(selected.hwnd,selected.pid)
            with quiet.use(lease):
                if kind == 'catalog':
                    with _catalog_position(selected):
                        yield ui, selected
                elif selected.product:
                    yield ui,selected
                else:
                    target = '计划视图' if kind == 'plans' else '商品视图'
                    ui.select(selected,target)
                    try:
                        if kind=='accounts':
                            yield ui,selected
                        else:
                            def document():
                                current=ui.list_doc(selected)
                                if not current or current[1]!=target:
                                    raise Unavailable('官方列表已切换或留在未关闭的面板中。')
                                return current[0]
                            with _preserve_page(ui,document):
                                yield ui,selected
                    finally:
                        lease.check()
                        if target != selected.mode:
                            ui.select(selected,selected.mode)
                lease.check()
    finally:
        _LOCK.release()


class _OwnedDraft(DraftWindow):
    def __init__(self, ui, surface, document, previous=()):
        self.expected_account_id = surface.account
        self.u,self.api,self.name_cache = ui.u,ui.api,ui.name_cache
        self.doc,self.ui,self.surface,self.previous = document,ui,surface,previous
        self._guard()

    def _guard(self):
        quiet.current().check()
        doc = self.ui.fresh(self.surface,self.previous)
        if not doc or not self.api.CompareElements(self.doc,doc):
            raise Unavailable('在后台打开的临时选品表单已变化，请核对该窗口。')
        address=self.ui.url(doc)
        owners=parse_qs(urlsplit(address).query).get('aavid',[])
        if not _fresh_page(address) or owners!=[self.expected_account_id]:
            raise Unavailable('临时选品表单的广告账户已经变化。')
        self.owner=owners[0]

    def account_page(self, product):
        entries,_ = self._read_accounts(product)
        tail=self._after(_AUTHOR_HEADER)
        labels=[s for kind,s,_ in tail if kind==self.u.UIA_TextControlTypeId]
        totals=[int(match[1]) for s in labels if (match:=re.fullmatch(r'共\s*(\d+)\s*条记录',s))]
        selected=[int(match[1]) for s in labels if (match:=re.fullmatch(r'当前商品已选：(\d+)/30',s))]
        search=self._nodes(self.doc,'Edit','请输入抖音号名称或ID搜索')
        if len(totals)!=1 or len(selected)!=1 or len(search)!=1 or self._value(search[0])!='':
            return None
        pager=[el for kind,s,el in tail if kind==self.u.UIA_ListItemControlTypeId and s in ('下一页','right')]
        if len(pager)!=1:
            return None
        parent=self.api.ControlViewWalker.GetParentElement(pager[0])
        members=self._nodes(parent,'ListItem')
        prev=[el for el in members if el.CurrentName in ('上一页','left')]
        if len(prev)!=1 or not any((el.CurrentName or '').isdigit() for el in members):
            return None
        return dict(total=totals[0],selected=selected[0],rows=[r for r,_ in entries],
                    previous=bool(prev[0].CurrentIsEnabled),next=pager[0] if pager[0].CurrentIsEnabled else None)

    def discard(self, product):
        self._guard()
        words = self._words()
        if _AUTHOR_HEADER in words:
            self._main(product)
            self._pick_button('取消','当前商品已选：')
            _wait(lambda:_AUTHOR_HEADER not in self._words(),'未能退出本商品账号选择器。')
        if self._nodes(self.doc,'Edit','请输入商品名称/ID搜索'):
            self._pick_button('取消','已选 ')
            _wait(lambda:not self._nodes(self.doc,'Edit','请输入商品名称/ID搜索'),'未能退出临时选品框。')
        self._main(product)
        self._pick_button('取消')
        accepted=False
        def returned():
            nonlocal accepted
            quiet.current().check()
            page = self.ui.list_doc(self.surface)
            if page and self.ui.fresh(self.surface,self.previous) is None:
                return True
            if not accepted and self.ui.fresh(self.surface,self.previous):
                self._guard()
                # Only an explicit discard prompt on this exact tool-created form.
                texts = set(self._words())
                prompt = {'确认放弃创建计划吗？','确定放弃本次创建吗？','确定要离开当前页面吗？'} & texts
                if len(prompt)==1:
                    for title in ('放弃创建','放弃更改','确认离开'):
                        if len(self._nodes(self.doc,'Button',title))==1:
                            accepted=True
                            self._pick_button(title,next(iter(prompt)))
                            break
            return False
        _wait(returned,'临时查询页未回到原广告账户列表。请先核对该工作台页面，再继续批次。',9)


def _remaining_accounts(form, product, result):
    """Complete a paginated author picker only when both its counters reconcile."""
    first=form.account_page(product)
    if not first or first['previous']:
        return result
    seen={}
    page=first
    while page:
        if (page['total'],page['selected'])!=(first['total'],first['selected']):
            break
        batch={r['id']:r for r in page['rows']}
        if not batch or len(batch)!=len(page['rows']) or set(batch)&seen.keys():
            break
        seen.update(batch)
        if len(seen)>first['total']:
            break
        if page['next'] is None:
            if len(seen)==first['total'] and sum(r['selected'] for r in seen.values())==first['selected']:
                result.update(accounts=list(seen.values()),accounts_complete=True,message='已按完整商品 ID 核对所有分页的账号。')
            break
        form._guard()
        form._invoke(page['next'])
        def advance():
            candidate=form.account_page(product)
            return candidate if candidate and candidate['rows'] and not {
                r['id'] for r in candidate['rows']} & seen.keys() else None
        try:
            page=_wait(advance,'本商品的账号分页未完整刷新。')
        except ValueError:
            break
    if not result['accounts_complete'] and seen:
        result.update(accounts=list(seen.values()),message='本商品账号列表仅部分回读，未将剩余账号判为不可投。')
    return result


def _existing_probe(ui,surface,product):
    if ui.draft_product(surface.doc)!=(surface.account,product):
        raise Unavailable('保留草稿中的商品发生变化；未更改草稿。')
    form=_OwnedDraft(ui,surface,surface.doc)
    row=form._main(product)
    if row is None:
        raise Unavailable('当前未提交草稿没有本商品。')
    already_open=_AUTHOR_HEADER in form._words()
    opened=False
    try:
        if not already_open:
            buttons=[n for n in form._nodes(row,'Button') if n.CurrentName in (
                '管理抖音号','管理手动添加抖音号','手动添加抖音号','添加抖音号')]
            form._guard()
            form._invoke(_one(buttons,'当前商品的抖音号管理入口'))
            opened=True
            _wait(lambda:_AUTHOR_HEADER in form._words(),'当前商品的账号管理窗口未打开。')
        rows,complete=form._read_accounts(product)
        result={'product_id':product,'account_id':surface.account,'accounts':[r for r,_ in rows],
                'accounts_complete':complete,'message':'已核对原草稿本商品的账号。' if complete else '原选择器的当前筛选或页码仅提供部分账号。'}
        # An existing merchant-owned selector may have search/page state; we
        # only paginate selectors opened by this invocation.
        return _remaining_accounts(form,product,result) if opened and not complete else result
    finally:
        quiet.current().check()
        if opened:
            form._guard()
            if _AUTHOR_HEADER in form._words() and form._main(product) is not None:
                form._pick_button('取消','当前商品已选：')
                _wait(lambda:_AUTHOR_HEADER not in form._words(),'未能还原原草稿，账号选择器仍在前台工作面。')
                if form._main(product) is None:
                    raise Unavailable('账号面板已关闭，但原草稿商品未成功回读。')


def _probe(ui, surface, product):
    if surface.product:
        return _existing_probe(ui,surface,product)
    page = ui.select(surface,'商品视图')
    previous=tuple(doc for doc in ui.docs(surface.hwnd) if _fresh_page(ui.url(doc)))
    button = _one(ui._nodes(page,'Button','＋ 商品乘方'),'官方商品乘方新建入口')
    ui._invoke(button)
    doc = _wait(lambda:ui.fresh(surface,previous),'未能在同一后台窗口识别独立的新选品表单。请保留原草稿并另开商品视图窗口。',9)
    form = _OwnedDraft(ui,surface,doc,previous)
    _wait(lambda:'选择要投放的商品' in form._words(),'临时选品表单未加载。')
    if form._main(product) is not None:
        raise Unavailable('新页面已有商品，不属于本次空白查询表单。')
    try:
        result = form.run({'expected_account_id':surface.account},product,'accounts')
        if result['product_id'] != product or result['account_id'] != surface.account:
            raise Unavailable('候选账号返回的商品或广告账户与本次查询不一致。')
        if not result['accounts_complete']:
            result=_remaining_accounts(form,product,result)
        return {k:result[k] for k in ('product_id','account_id','accounts_complete','accounts','message')}
    finally:
        quiet.current().check()
        form.discard(product)


def read_background_accounts(product_id, expected_account_id=None):
    product = str(product_id)
    if not re.fullmatch(r'[1-9][0-9]{5,19}',product):
        raise ValueError('请提供完整商品 ID。')
    with background_workbench('accounts', expected_account_id, product_id=product) as (ui, surface):
        return _probe(ui, surface, product)

