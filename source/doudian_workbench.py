"""Read the signed-in Douyin Shop Workbench via its public Windows UI Automation tree.

read_on_sale() clears filters on the already-open 商品管理 / 售卖中 page and paginates.
Returns {items: [{id, name, product_code?}], total, complete: True, source}. Incomplete reads
raise DoudianWorkbenchError and never return a partial catalog.
"""
import ctypes
import os
import re
import sys
import threading
import time
from ctypes import wintypes
from urllib.parse import parse_qs, urlsplit
import workbench_quiet as quiet
from qianchuan_plan_names import product_code


class DoudianWorkbenchError(RuntimeError):
    pass


_SYNC_LOCK = threading.Lock()
_HELP = "请打开已登录的抖店工作台「商品管理 → 售卖中」，再返回工具箱同步。也可使用「导出查询商品」。"
_TOTAL = re.compile(r"^共\s*([\d,]+)\s*件商品$")
_ROW = re.compile(r"^\s*(?:[.·]\s*)?(.+?)\s+ID\s*[:：]\s*([1-9]\d{5,19})(?:\s|$)")
_KEYWORD = "请输入商品名称/商品ID/商家编码"
_FILTER_LABELS = {"商品售价", "商品类型", "商品销量", "类目名称", "草稿审核", "发货模式", "好评率",
                  "商品分组", "创建时间", "上架时间", "运费模板", "商品标签", "退货策略", "库存类型",
                  "货号", "平台纠错", "商品信息", "查询", "重置", "收起", "展开", "更多筛选"}


def _official(url):
    u = urlsplit(url or "")
    return u.scheme == "https" and u.netloc == "fxg.jinritemai.com" and u.path.rstrip("/") == "/ffa/g/list"


def _unfiltered_query(url):
    for name, values in parse_qs(urlsplit(url).query).items():
        if name == "pigeon_desk_act_id":
            continue
        if name in ("sov_draft_status", "sov_goodsType") and values == ["0"]:
            continue
        if name in ("page", "pageSize", "page_size") and all(v.isdecimal() for v in values):
            continue
        return False
    return True


def _one(values, desc):
    if len(values) != 1:
        raise DoudianWorkbenchError(f"无法唯一识别{desc}。{_HELP}")
    return values[0]


def _catalog_row(text):
    match=_ROW.match(text)
    if not match:
        return None
    row={'id':match[2],'name':match[1].strip()}
    tail=text[match.end():].strip()
    labeled=re.compile(r'(?:^|\s)(?:商品)?(货号|款号)\s*[:：]\s*')
    fields=list(labeled.finditer(tail))
    codes=set()
    for i,field in enumerate(fields):
        end=fields[i+1].start() if i+1<len(fields) else len(tail)
        raw=tail[field.end():end].strip()
        marker=re.search(r'\s+(?:复制(?:商品)?(?:货号|款号)|现货预售混合|现货|预售|预览|复制链接)(?:\s|$)',raw)
        if marker:
            raw=raw[:marker.start()]
        elif re.search(r'\s',raw):
            # Without the closing marker, surrounding UI copy is ambiguous.
            continue
        if value:=product_code(raw):
            codes.add(value)
    if len(codes)==1:
        row['product_code']=codes.pop()
    elif len(codes)>1:
        row['product_code_issue']='同一商品显示了不同货号，请核对。'
    return row


def _page(total_names, cell_names, include_codes=False):
    counts = {int(m[1].replace(",", "")) for t in total_names if (m := _TOTAL.fullmatch(t.strip()))}
    total = _one(list(counts), "售卖商品总数")
    items = {}
    for cell in cell_names:
        row=_catalog_row(cell)
        if not row:
            continue
        pid=row['id']
        if pid in items:
            raise DoudianWorkbenchError("页面出现重复商品 ID，无法核对完整性。")
        items[pid] = row if include_codes else row['name']
    if not items and total or len(items) > total:
        raise DoudianWorkbenchError("在售商品行与页面总数不一致。")
    return total, items


def _collect(ui):
    ui.reset()
    total, page = ui.stable()
    initial_total = total
    if ui.prev_enabled():
        raise DoudianWorkbenchError("重置查询后未回到第一页。")
    result = {}
    while True:
        page = ui.full_page(total, page)
        if total != initial_total or set(result).intersection(page):
            raise DoudianWorkbenchError("同步期间商品总数或分页顺序发生变化，请重新同步。")
        result.update(page)
        if len(result) == total:
            if ui.next_enabled():
                raise DoudianWorkbenchError("已达到显示总数但仍有下一页，请重新同步。")
            break
        if len(result) > total or not ui.next_enabled():
            raise DoudianWorkbenchError("实际读取数量与工作台显示的总数不一致。")
        ui.next_page()
        total, page = ui.stable(previous=tuple(page))
    return {"items": [n if isinstance(n,dict) else {"id":pid,"name":n} for pid,n in result.items()], "total": total,
            "source": "抖店工作台·售卖中", "complete": True}


def _workbench_handles(include_minimized=False,inspect_all=False):
    from qianchuan_owned_surface import owned_handle
    dedicated = owned_handle()
    if dedicated is not None:
        return [dedicated]
    user, kernel = ctypes.windll.user32, ctypes.windll.kernel32
    kernel.OpenProcess.argtypes = (wintypes.DWORD, wintypes.BOOL, wintypes.DWORD)
    kernel.OpenProcess.restype = wintypes.HANDLE
    kernel.QueryFullProcessImageNameW.argtypes = (wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR,
                                                  ctypes.POINTER(wintypes.DWORD))
    kernel.CloseHandle.argtypes = (wintypes.HANDLE,)
    callback_type = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    user.IsWindowVisible.argtypes = user.IsIconic.argtypes = (wintypes.HWND,)
    user.GetWindowThreadProcessId.argtypes = (wintypes.HWND, ctypes.POINTER(wintypes.DWORD))
    found = []

    @callback_type
    def visit(hwnd, _):
        lease=quiet.current()
        if lease and hwnd!=lease.handle and not inspect_all:
            return True
        if not user.IsWindowVisible(hwnd) or (user.IsIconic(hwnd) and not (include_minimized or lease)):
            return True
        pid = wintypes.DWORD()
        user.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
        proc = kernel.OpenProcess(0x1000, False, pid.value)
        if proc:
            try:
                buf, length = ctypes.create_unicode_buffer(32768), wintypes.DWORD(32768)
                if kernel.QueryFullProcessImageNameW(proc, 0, buf, ctypes.byref(length)):
                    if os.path.basename(buf.value).lower() == "doudian.exe":
                        found.append(hwnd)
            finally:
                kernel.CloseHandle(proc)
        return True

    user.EnumWindows(visit, 0)
    return found


def dismiss_detail(ui, handle, dialog):
    def is_close(button):
        allowed = ('关闭','关闭详情','关闭计划详情','Close','close')
        if button.CurrentName in allowed:
            return True
        if quiet.current() and not button.CurrentName:
            return any(name in allowed for name in ui._names(button,'Image'))
        return False
    close = [b for b in ui._nodes(dialog,'Button') if is_close(b)
             and b.CurrentIsEnabled and (quiet.current() or not b.CurrentIsOffscreen) and ui._pattern(b,'Invoke')]
    if len(close)==1:
        ui._invoke(close[0])
        return
    if quiet.current():
        raise quiet.BackgroundUnavailable('该详情面板没有可后台调用的关闭控件，已停止，不会发送 Escape。')
    # Chromium's drawer can omit a named close button. Post Escape only to
    # the official window that owns the focused control inside this drawer.
    focus=ui.api.GetFocusedElement()
    for attempt in range(2):
        el=focus
        for _ in range(40):
            if el is None or not el:
                break
            if ui.api.CompareElements(el,dialog):
                break
            el=ui.api.ControlViewWalker.GetParentElement(el)
        if el and ui.api.CompareElements(el,dialog):
            break
        tabs=[t for t in ui._nodes(dialog,'TabItem') if (s:=ui._pattern(t,'SelectionItem')) and s.CurrentIsSelected]
        if attempt or len(tabs)!=1:
            raise DoudianWorkbenchError('请在工作台关闭刚查看的计划详情。')
        tabs[0].SetFocus()
        focus=ui.api.GetFocusedElement()
    if not post_focused_key(ui,focus,[handle],0x1B,0x01):
        raise DoudianWorkbenchError('计划详情已失去焦点，请先回到计划列表。')


class _FocusInfo(ctypes.Structure):
    _fields_=[('size',wintypes.DWORD),('flags',wintypes.DWORD),
              ('active',wintypes.HWND),('focus',wintypes.HWND),('capture',wintypes.HWND),
              ('menu',wintypes.HWND),('move',wintypes.HWND),('caret',wintypes.HWND),('rect',wintypes.RECT)]


def post_focused_key(ui,focus,handles,key,scan):
    if quiet.current():
        raise quiet.BackgroundUnavailable('后台模式不会发送键盘消息。')
    user=ctypes.windll.user32
    info=_FocusInfo()
    info.size=ctypes.sizeof(info)
    user.GetAncestor.argtypes=[wintypes.HWND,wintypes.UINT]
    user.GetAncestor.restype=wintypes.HWND
    if (not user.GetGUIThreadInfo(0,ctypes.byref(info)) or not info.focus or
            user.GetAncestor(info.focus,2) not in handles or not ui.api.CompareElements(focus,ui.api.GetFocusedElement())):
        return False
    user.PostMessageW.argtypes=[wintypes.HWND,wintypes.UINT,wintypes.WPARAM,wintypes.LPARAM]
    key_data=(scan<<16)|1
    if not user.PostMessageW(info.focus,0x0100,key,key_data):
        return False
    return bool(user.PostMessageW(info.focus,0x0101,key,key_data|0xC0000000))


class _UI:
    def __init__(self):
        self._init_automation()
        self.doc = self._document()
        self.page_key = parse_qs(urlsplit(self._value(self.doc)).query).get("pigeon_desk_act_id")

    def _init_automation(self,quiet_client=False):
        from comtypes.client import CreateObject
        try:
            from comtypes.gen import UIAutomationClient as u
        except ImportError:
            from comtypes.client import GetModule
            u = GetModule("UIAutomationCore.dll")
        self.u = u
        self.api = quiet.client(CreateObject,u,quiet_client)
        self.name_cache = self.api.CreateCacheRequest()
        self.name_cache.AddProperty(u.UIA_NamePropertyId)

    def _nodes(self, root, kind, name=None):
        u = self.u
        cond = self.api.CreatePropertyCondition(u.UIA_ControlTypePropertyId, getattr(u, f"UIA_{kind}ControlTypeId"))
        if name is not None:
            cond = self.api.CreateAndCondition(cond, self.api.CreatePropertyCondition(u.UIA_NamePropertyId, name))
        found = root.FindAll(u.TreeScope_Descendants, cond)
        return [found.GetElement(i) for i in range(found.Length)]

    def _names(self, root, kind):
        u = self.u
        cond = self.api.CreatePropertyCondition(u.UIA_ControlTypePropertyId, getattr(u, f"UIA_{kind}ControlTypeId"))
        nodes = root.FindAllBuildCache(u.TreeScope_Descendants, cond, self.name_cache)
        return [nodes.GetElement(i).CachedName for i in range(nodes.Length)]

    def _pattern(self, el, kind):
        obj = el.GetCurrentPattern(getattr(self.u, f"UIA_{kind}PatternId"))
        if obj:
            return quiet.pattern(obj.QueryInterface(getattr(self.u, f"IUIAutomation{kind}Pattern")))
        return None

    def _value(self, el):
        pattern = self._pattern(el, "Value")
        value = pattern.CurrentValue if pattern else None
        if not value and el.CurrentControlType==self.u.UIA_DocumentControlTypeId:
            legacy=self._pattern(el,'LegacyIAccessible')
            value=legacy.CurrentValue if legacy else value
        return value

    def _document(self):
        handles = _workbench_handles()
        if not handles:
            raise DoudianWorkbenchError(_HELP)
        # Chromium can populate its native accessibility subtree asynchronously.
        for _ in range(6):
            docs = []
            for hwnd in handles:
                root = self.api.ElementFromHandle(hwnd)
                for doc in self._nodes(root, "Document", "商品管理"):
                    if _official(self._value(doc)):
                        docs.append(doc)
            if docs:
                return _one(docs, "官方商品管理页面")
            time.sleep(.2)
        raise DoudianWorkbenchError(_HELP)

    def _sell_tab(self):
        url = self._value(self.doc)
        if not _official(url) or parse_qs(urlsplit(url).query).get("pigeon_desk_act_id") != self.page_key:
            raise DoudianWorkbenchError("商品管理页面已经切换。" + _HELP)
        tabs = [e for e in self._nodes(self.doc, "TabItem", "售卖中")
                if re.fullmatch(r"rc-tabs-\d+-tab-onSale", e.CurrentAutomationId or "")]
        tab = _one(tabs, "售卖中标签")
        pattern = self._pattern(tab, "SelectionItem")
        if not pattern or not pattern.CurrentIsSelected:
            raise DoudianWorkbenchError(_HELP)

    def _button(self, name):
        self._sell_tab()
        return _one(self._nodes(self.doc, "Button", name), name)

    def _invoke(self, el):
        pattern = self._pattern(el, "Invoke")
        if not pattern or not el.CurrentIsEnabled:
            raise DoudianWorkbenchError("当前控件无法操作。" + _HELP)
        pattern.Invoke()

    def _filters_clear(self,saved_keyword=None):
        form = self.api.ControlViewWalker.GetParentElement(self._button("查询"))
        if not form or not self._nodes(form, "Button", "重置"):
            raise DoudianWorkbenchError("无法识别工作台的商品查询条件。")
        edits = self._nodes(form, "Edit")
        if not any(e.CurrentName.startswith(_KEYWORD) for e in edits):
            raise DoudianWorkbenchError("找不到商品搜索条件。")
        if not _unfiltered_query(self._value(self.doc)):
            raise DoudianWorkbenchError("工作台当前地址仍有筛选条件或未知查询参数。")
        for el in edits + self._nodes(form, "ComboBox"):
            allowed = (None, "", saved_keyword) if el.CurrentName.startswith(_KEYWORD) else (None,"")
            if self._value(el) not in allowed:
                raise DoudianWorkbenchError("工作台仍有已设置的查询条件。")
        for label in self._names(form, "Text"):
            text = label.strip()
            if text and text not in _FILTER_LABELS and not text.startswith(("请选择", "请输入")):
                raise DoudianWorkbenchError("工作台仍显示筛选值或未知查询条件。")
        for el in self._nodes(form, "Spinner"):
            value = self._value(el)
            if value is None:
                legacy = self._pattern(el, "LegacyIAccessible")
                value = legacy.CurrentValue if legacy else None
            if value is None or value.strip() not in ("", "¥", "￥", "0"):
                raise DoudianWorkbenchError("商品售价或销量筛选未能清空。")

    def reset(self):
        self._sell_tab()
        self._invoke(self._button("重置"))
        time.sleep(.25)
        self._invoke(self._button("查询"))
        time.sleep(.7)

    def snapshot(self):
        self._sell_tab()
        names = self._names(self.doc, "Text")
        cells = self._names(self.doc, "DataItem")
        return _page(names, cells, include_codes=True)

    def stable(self, previous=None):
        deadline = time.monotonic() + 12
        last, since, error = None, 0, ""
        while time.monotonic() < deadline:
            try:
                sample = self.snapshot()
                if previous and set(previous).intersection(sample[1]):
                    last = None
                elif last == sample and time.monotonic() - since >= .4:
                    self._filters_clear()
                    return sample
                elif last != sample:
                    last, since = sample, time.monotonic()
            except DoudianWorkbenchError as exc:
                last, error = None, str(exc)
            time.sleep(.16)
        raise DoudianWorkbenchError("商品分页未稳定更新。" + (error or _HELP))

    def _mounted_rows(self):
        u = self.u
        cond = self.api.CreatePropertyCondition(u.UIA_ControlTypePropertyId, u.UIA_DataItemControlTypeId)
        nodes = self.doc.FindAllBuildCache(u.TreeScope_Descendants, cond, self.name_cache)
        result = []
        for index in range(nodes.Length):
            element = nodes.GetElement(index)
            row=_catalog_row(element.CachedName)
            if row:
                result.append((row['id'],row,element))
        return result

    def full_page(self, total, initial):
        # Workbench virtualizes rows within each numbered page. Only scrolling
        # its own exposed row into view materializes the adjacent product cells.
        if not initial or len(initial) == total:
            return initial
        merged = dict(initial)
        for side in (0, -1):
            edge = None
            for _ in range(250):
                rows = self._mounted_rows()
                if not rows:
                    raise DoudianWorkbenchError("工作台商品行消失，请重新同步。")
                merged.update((pid, name) for pid, name, _el in rows)
                pid, _, element = rows[side]
                if pid == edge:
                    break
                pattern = self._pattern(element, "ScrollItem")
                if not pattern:
                    raise DoudianWorkbenchError("工作台没有提供商品行滚动操作。")
                edge = pid
                pattern.ScrollIntoView()
                time.sleep(.25)
            else:
                raise DoudianWorkbenchError("单页商品持续变化，请重新同步。")
        return merged

    def _pager(self, label):
        self._sell_tab()
        names = {label, "right" if label == "下一页" else "left"}
        candidates = []
        for el in self._nodes(self.doc, "ListItem"):
            if el.CurrentName not in names:
                continue
            parent = self.api.ControlViewWalker.GetParentElement(el)
            if any(_TOTAL.fullmatch(t.CurrentName.strip()) for t in self._nodes(parent, "Text")):
                candidates.append(el)
        return _one(candidates, label)

    def next_enabled(self):
        return bool(self._pager("下一页").CurrentIsEnabled)

    def prev_enabled(self):
        return bool(self._pager("上一页").CurrentIsEnabled)

    def next_page(self):
        self._invoke(self._pager("下一页"))


def read_on_sale():
    """Click-driven sync of the already-open workbench. Never mutates products."""
    if sys.platform != "win32":
        raise DoudianWorkbenchError("读取抖店工作台需要 Windows。")
    if not _SYNC_LOCK.acquire(blocking=False):
        raise DoudianWorkbenchError("正在同步抖店工作台，请等待本次读取完成。")
    try:
        try:
            import comtypes
        except ImportError:
            raise DoudianWorkbenchError("工作台读取组件缺失，请使用含此组件的 Windows 成品。") from None
        comtypes.CoInitialize()
        try:
            return _collect(_UI())
        finally:
            comtypes.CoUninitialize()
    except (DoudianWorkbenchError,quiet.BackgroundUnavailable):
        raise
    except Exception:
        raise DoudianWorkbenchError("抖店工作台界面读取失败。" + _HELP) from None
    finally:
        _SYNC_LOCK.release()
