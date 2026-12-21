"""Per-thread Windows UIA background lease. No global keyboard/mouse or focus changes."""
import ctypes
import threading
from contextlib import contextmanager
from contextvars import ContextVar
from ctypes import wintypes


class BackgroundUnavailable(RuntimeError):
    pass


class WindowInterrupted(BackgroundUnavailable):
    """The same leased workbench was closed or taken over by its user."""


_CURRENT=ContextVar('aixkom_quiet_workbench',default=None)
_MUTATING={'Invoke','Toggle','SetValue','Select','DoDefaultAction','ScrollIntoView','Expand','Collapse',
           'SetScrollPercent','Scroll','AddToSelection','RemoveFromSelection','Realize','SetFocus'}


def current():
    return _CURRENT.get()


def window_group(hwnd):
    user=ctypes.windll.user32
    user.GetAncestor.argtypes=(wintypes.HWND,wintypes.UINT)
    user.GetAncestor.restype=wintypes.HWND
    return int(user.GetAncestor(hwnd,3) or hwnd or 0)


def foreground_owner():
    user=ctypes.windll.user32
    user.GetForegroundWindow.restype=wintypes.HWND
    return window_group(user.GetForegroundWindow())


def window_pid(hwnd):
    pid=wintypes.DWORD()
    ctypes.windll.user32.GetWindowThreadProcessId(hwnd,ctypes.byref(pid))
    return pid.value


class Lease:
    def __init__(self,handle,pid,foreground=foreground_owner,owner=window_pid):
        self.handle,self.pid=handle,pid
        self.foreground,self.owner=foreground,owner
        self.interrupted=False
        self.monitor_native = foreground is foreground_owner and owner is window_pid
        self.owner_group=window_group(handle) if self.monitor_native else handle

    def check(self):
        parent=getattr(self,'parent',None)
        if parent:
            parent.check()
        if self.interrupted or self.owner(self.handle)!=self.pid or self.foreground()==self.owner_group:
            self.interrupted=True
            raise WindowInterrupted('后台工作台窗口已切换、关闭或被用户使用，本次后台操作已停止。')


@contextmanager
def _watch_foreground(lease):
    # A merchant may switch into and out of the workbench between two slow
    # provider calls. Record that event even if it is no longer foreground.
    if not lease.monitor_native:
        yield
        return
    ready=threading.Event()
    stop=threading.Event()
    user=ctypes.windll.user32
    kernel=ctypes.windll.kernel32
    state={}
    def listen():
        event_type=ctypes.WINFUNCTYPE(None,wintypes.HANDLE,wintypes.DWORD,wintypes.HWND,
                                     wintypes.LONG,wintypes.LONG,wintypes.DWORD,wintypes.DWORD)
        @event_type
        def changed(hook,event,hwnd,obj,index,thread,stamp):
            if hwnd and window_group(hwnd)==lease.owner_group:
                lease.interrupted=True
        hook=None
        try:
            user.SetWinEventHook.argtypes=(wintypes.DWORD,wintypes.DWORD,wintypes.HANDLE,event_type,
                                           wintypes.DWORD,wintypes.DWORD,wintypes.DWORD)
            user.SetWinEventHook.restype=wintypes.HANDLE
            user.UnhookWinEvent.argtypes=(wintypes.HANDLE,)
            msg=wintypes.MSG()
            user.PeekMessageW(ctypes.byref(msg),None,0,0,0)
            state['thread']=kernel.GetCurrentThreadId()
            hook=user.SetWinEventHook(3,3,None,changed,0,0,0)  # EVENT_SYSTEM_FOREGROUND
            state['active']=bool(hook)
            ready.set()
            if hook and not stop.is_set():
                while user.GetMessageW(ctypes.byref(msg),None,0,0)>0:
                    user.DispatchMessageW(ctypes.byref(msg))
        finally:
            if hook:
                user.UnhookWinEvent(hook)
            ready.set()
    watcher=threading.Thread(target=listen,daemon=True,name='workbench-foreground-owner')
    watcher.start()
    try:
        if not ready.wait(3) or not state.get('active'):
            raise BackgroundUnavailable('Windows 未提供后台窗口使用状态监听，暂时无法保证静默读取。')
        yield
    finally:
        stop.set()
        if state.get('thread'):
            user.PostThreadMessageW(state['thread'],0x0012,0,0)  # WM_QUIT to our own event thread
        watcher.join(1)


@contextmanager
def use(lease):
    lease.check()
    with _watch_foreground(lease):
        lease.check()
        token=_CURRENT.set(lease)
        try:
            yield lease
        finally:
            _CURRENT.reset(token)


def client(create,types,quiet=False):
    if not quiet and current() is None:
        return create(types.CUIAutomation,interface=types.IUIAutomation)
    try:
        api=create(types.CUIAutomation8,interface=types.IUIAutomation2)
        api.AutoSetFocus=False
        if api.AutoSetFocus:
            raise ValueError()
        return api
    except Exception:
        raise BackgroundUnavailable('此 Windows 工作台未提供可禁用自动聚焦的 UI Automation 客户端。') from None


class _BoundPattern:
    def __init__(self,pattern,lease):
        self.pattern,self.lease=pattern,lease

    def __getattr__(self,name):
        if name not in _MUTATING:
            return getattr(self.pattern,name)
        def action(*args):
            self.lease.check()
            if name=='SetFocus':
                raise BackgroundUnavailable('后台模式不设置键盘焦点。')
            result=getattr(self.pattern,name)(*args)
            self.lease.check()
            return result
        return action


def pattern(obj):
    lease=current()
    return _BoundPattern(obj,lease) if lease and obj else obj


def semantic_click(ui,node):
    """Activate only the named element or its exact semantic button/group."""
    lease=current()
    if not lease:
        return False
    lease.check()
    label=(node.CurrentName or '').strip()
    if not label or not node.CurrentIsEnabled:
        raise BackgroundUnavailable('后台控件缺少可核实的操作名称。')
    candidate=node
    for level in range(4):
        if not candidate or candidate.CurrentControlType==ui.u.UIA_DocumentControlTypeId:
            break
        if level:
            labels={s.strip() for s in ui._names(candidate,'Text') if s.strip()}
            if labels!={label}:
                break
        action=ui._pattern(candidate,'LegacyIAccessible')
        invoke=ui._pattern(candidate,'Invoke')
        if invoke and (not level and candidate.CurrentControlType not in
                       (ui.u.UIA_TextControlTypeId,ui.u.UIA_DataItemControlTypeId)
                       or action and action.CurrentDefaultAction in ('点击','按','单击','跳转')):
            invoke.Invoke()
            return True
        if action and action.CurrentDefaultAction in ('点击','按','单击','跳转'):
            action.DoDefaultAction()
            return True
        candidate=ui.api.RawViewWalker.GetParentElement(candidate)
    raise BackgroundUnavailable('「'+label+'」未公开可在后台调用的操作；已停止，不会移动鼠标。')


def search_without_focus(ui,field,query):
    """Only explicit search buttons commit a query. Never send Enter to a window."""
    lease=current()
    lease.check()
    region=field
    for _ in range(5):
        region=ui.api.RawViewWalker.GetParentElement(region)
        if not region or region.CurrentControlType==ui.u.UIA_DocumentControlTypeId or ui._nodes(region,'Table'):
            break
        candidates=[b for b in ui._nodes(region,'Button') if b.CurrentName in ('查询','搜索','确认筛选','应用筛选')
                    and b.CurrentIsEnabled and ui._pattern(b,'Invoke')]
        if len(candidates)==1 and len(ui._nodes(region,'Edit'))==1:
            value=ui._pattern(field,'Value')
            if not value or value.CurrentIsReadOnly:
                break
            value.SetValue(query)
            if value.CurrentValue!=query:
                raise BackgroundUnavailable('后台搜索框未回显要求的查询值。')
            ui._invoke(candidates[0])
            return True
        if len(candidates)>1:
            break
    raise BackgroundUnavailable('此计划搜索框只支持前台回车，后台未找到同一输入框的搜索按钮。')

