"""Read the signed-in 商品乘方 plan log and guard any ROI change with a durable ticket."""
from __future__ import annotations

import ctypes
import math
import re
import sys
import threading
import time
import uuid
from ctypes import wintypes
from datetime import datetime, timedelta, timezone
from decimal import Decimal, InvalidOperation
from urllib.parse import parse_qs, urlsplit

from doudian_workbench import DoudianWorkbenchError, _workbench_handles, dismiss_detail
from qianchuan_workbench_receipt import OfficialPlanView


CHINA = timezone(timedelta(hours=8))
HOUR = 3600
HELP = '请打开抖店工作台「千川乘方 → 商品 → 计划视图」，在当前列表显示目标计划。'
STAMP = re.compile(r'20\d{2}[-/]\d{2}[-/]\d{2}\s+\d{2}:\d{2}:\d{2}')
ROI_TEXT = re.compile(r'ROI|投产比|投入产出比', re.I)
AMOUNT = r'[0-9]+(?:\.[0-9]+)?'
TRANSITION = r'(?:→|->|改为|改至|调整为|调整至|修改后|调整后|变更后|更新后|新值)'
LOG_HEADERS = ('操作时间','操作类型','操作内容','操作人','操作来源','操作IP')
UI_LOCK = threading.RLock()


def _id(raw):
    if not isinstance(raw, (str, int)) or not re.fullmatch(r'[1-9]\d{0,19}', str(raw), re.ASCII):
        raise ValueError('请输入完整数字计划 ID。')
    return str(raw)


def _roi(raw):
    try:
        value = Decimal(str(raw))
        if not value.is_finite() or value <= 0 or value != value.quantize(Decimal('.01')):
            raise ValueError
        return format(value, '.2f')
    except (InvalidOperation, ValueError):
        raise ValueError('综合营销 ROI 须为正数，最多保留两位小数。') from None


def _timestamp(text):
    return datetime.fromisoformat(text.replace('/', '-')).replace(tzinfo=CHINA).timestamp()


def _edit_event(entry):
    """Native rows supply timestamp/type/content separately; timestamps inside details are not event times."""
    if isinstance(entry, dict):
        when = _timestamp(entry['time'])
        kind = entry['type']
        text = entry['content']
        if kind == '新建':
            return when, 'ignored'
    else:
        match = STAMP.match(entry)
        if not match:
            raise ValueError('一条操作记录缺少完整时间。')
        when, kind, text = _timestamp(match[0]), '', entry[match.end():]
    failed = re.search(r'(操作|修改|更新|提交)\s*(?:(?:综合营销)?ROI\s*)?(失败|未成功)|已驳回', text, re.I)
    if failed:
        return when, 'unknown' if re.search(TRANSITION, text) else 'ignored'
    if ROI_TEXT.search(text):
        if re.search(r'待生效|未生效|待审核|待确认|待执行|预计|拟调整', text):
            return when, 'unknown'
        # Results/metrics are different from the bid target. An unlabeled ROI
        # edit is conservative evidence of a possible change and never frees a lock.
        match = re.search(rf'(?:综合营销\s*ROI\s*目标|(?:目标\s*)?ROI)\s*[:：]?\s*({AMOUNT})\s*(?:→|->)\s*({AMOUNT})(?![.\d])', text, re.I)
        if match and Decimal(match[1]) == Decimal(match[2]):
            return when, 'unknown' if len(ROI_TEXT.findall(text)) > 1 else 'ignored'
        change = kind in ('修改','编辑','调整') or re.search(r'修改|变更|调整|更新|设置|编辑', text)
        if change and (re.search(TRANSITION, text) or re.search(r'(操作|修改|更新|调整|变更|设置)成功|已生效', text)):
            return when, 'roi'
        return when, 'unknown'
    if re.fullmatch(r'\s*(?:(暂停|开启|恢复|删除)计划|修改(日预算|计划名称)|调整(日预算|预算)|添加素材|移除素材)\s*', text):
        return when, 'ignored'
    return when, 'unknown'


def _check_log(snapshot, plan, now):
    if snapshot.get('plan_id') != plan:
        raise ValueError('当前日志与所选计划 ID 不一致。')
    _id(snapshot.get('account_id'))
    captured = snapshot.get('captured_at', 0)
    if not isinstance(captured, (int, float)) or not (0 <= now - captured < 60):
        raise ValueError('未取得当前计划最新的日志快照。')
    earliest = now - HOUR
    latest = 0.0
    unclear = False
    for entry in snapshot.get('entries', []):
        stamp, kind = _edit_event(entry)
        if stamp > now + 1:
            raise ValueError('平台日志时间与当前时间不一致。')
        if kind == 'roi':
            latest = max(latest, stamp)
        elif stamp > earliest and kind == 'unknown':
            unclear = True
    covered = (snapshot.get('complete') is True and snapshot.get('all_operations') is True
               and snapshot.get('start', math.inf) <= earliest
               and snapshot.get('end', 0) >= int(captured))
    return latest, covered and not unclear


class NotSubmitted(RuntimeError):
    """Failure before the final platform confirmation was invoked."""


def _one(items, description):
    if len(items) != 1:
        raise DoudianWorkbenchError('无法唯一核对' + description + '。')
    return items[0]


def _range(fields):
    try:
        start = _timestamp(fields['请选择开始日期'])
        end = _timestamp(fields['请选择结束日期']) + 86400 - .000001
        return start, end
    except (KeyError, ValueError):
        return math.inf, 0


def _scope_unfiltered(words, fields):
    # Scoped drawer has date selectors and one initially empty picker. Selected
    # filter chips are additional Text siblings before the first log detail.
    try:
        idx = words.index('当前周期：')
        tail = words[idx+1:]
        if tail[:4] != ['~','操作内容','：','操作人']:
            return False
        if set(fields) != {'请选择开始日期','请选择结束日期','请选择'} or fields['请选择'] != '':
            return False
        return True
    except (ValueError, KeyError):
        return False


class _LogWindow(OfficialPlanView):
    def __init__(self, plan):
        self.plan = plan
        self.handle = None
        super().__init__()
        self.account = self._query(self.doc)['aavid'][0]

    def _tabs(self, root, name):
        label = re.compile(r'(?:Tab [0-9]+ of [0-9]+\s+)?' + re.escape(name), re.I)
        return [n for n in self._nodes(root,'TabItem') if label.fullmatch(n.CurrentName or '')]

    def _query(self, doc):
        parts = urlsplit(self._value(doc) or '')
        if (parts.scheme, parts.netloc, parts.path.rstrip('/')) != ('https','qianchuan.jinritemai.com','/overall-prom'):
            return {}
        query = parse_qs(parts.query)
        if len(query.get('aavid', [])) != 1 or not re.fullmatch(r'[1-9][0-9]{5,19}', query['aavid'][0]):
            return {}
        # There is a second 商品 tab inside the drawer. Check its own tablist.
        for name, other in [('商品','直播'),('计划视图','商品视图')]:
            valid = []
            for el in self._tabs(doc, name):
                parent = self.api.ControlViewWalker.GetParentElement(el)
                if parent and self._tabs(parent, other):
                    sel = self._pattern(el, 'SelectionItem')
                    if sel and sel.CurrentIsSelected:
                        valid.append(el)
            if len(valid) != 1:
                return {}
        return query

    def _document(self):
        matches = [(h,d) for h in _workbench_handles()
                   for d in self._nodes(self.api.ElementFromHandle(h), 'Document') if self._query(d)]
        self.handle, doc = _one(matches, '商品乘方计划视图。' + HELP)
        return doc

    def _row(self):
        if not self._query(self.doc):
            raise DoudianWorkbenchError(HELP)
        # Drawer and plan list can both expose this ID. Only the plan
        # information label is a direct child of a DataItem.
        matches = []
        for el in self._nodes(self.doc, 'Text', 'ID：' + self.plan):
            parent = self.api.ControlViewWalker.GetParentElement(el)
            if parent and parent.CurrentControlType == self.u.UIA_DataItemControlTypeId:
                matches.append(parent)
        cell = _one(matches, '计划信息格中的计划 ID')
        row = self.api.ControlViewWalker.GetParentElement(cell)
        if not row or not self._nodes(row,'Text','日志') or not self._nodes(row,'Text','综合营销ROI目标'):
            raise DoudianWorkbenchError('计划信息、综合营销 ROI 和日志不在同一行。')
        return row

    def _log_dialog(self):
        query = self._query(self.doc)
        if query.get('adId') != [self.plan]:
            return None
        for tab in self._tabs(self.doc, '日志'):
            sel = self._pattern(tab,'SelectionItem')
            if not (sel and sel.CurrentIsSelected):
                continue
            tablist = self.api.ControlViewWalker.GetParentElement(tab)
            dlg = self.api.ControlViewWalker.GetParentElement(tablist)
            if (dlg and dlg.CurrentAriaRole == 'dialog' and self._nodes(dlg,'Text','ID：'+self.plan)
                    and self._nodes(dlg,'Text','综合营销ROI目标：')):
                return dlg
        return None

    def _click_text(self, node):
        from workbench_quiet import semantic_click
        if semantic_click(self,node):
            return
        # An inline Text has no Invoke pattern. Hit-test against the exact
        # accessible element before clicking; an overlay/resize must not redirect the click.
        scroll = self._pattern(node,'ScrollItem')
        if scroll:
            scroll.ScrollIntoView()
        user = ctypes.windll.user32
        user.SetForegroundWindow(self.handle)
        time.sleep(.12)
        user.WindowFromPoint.argtypes = [wintypes.POINT]
        roi_context = getattr(user, 'SetThreadDpiAwarenessContext', None)
        if roi_context:
            roi_context.argtypes = [ctypes.c_void_p]
            roi_context.restype = ctypes.c_void_p
        prior = roi_context(ctypes.c_void_p(-4)) if roi_context else None
        try:
            rect = node.CurrentBoundingRectangle
            if rect.right <= rect.left or rect.bottom <= rect.top or node.CurrentIsOffscreen or not node.CurrentIsEnabled:
                raise DoudianWorkbenchError('计划行的日志入口当前不可见。')
            x, y = (rect.left+rect.right)//2, (rect.top+rect.bottom)//2
            if user.GetForegroundWindow() != self.handle or user.GetAncestor(user.WindowFromPoint(wintypes.POINT(x,y)),2) != self.handle:
                raise DoudianWorkbenchError('其他窗口遮挡了计划日志入口。')
            hit = self.api.ElementFromPoint(self.u.tagPOINT(x,y))
            if not hit or not self.api.CompareElements(hit, node):
                raise DoudianWorkbenchError('当前点击位置与该计划的日志文字不一致。')
            user.SetCursorPos(x,y)
            user.mouse_event(2,0,0,0,0)
            user.mouse_event(4,0,0,0,0)
        finally:
            if prior:
                roi_context(ctypes.c_void_p(prior))

    def _wait(self, fn, message):
        until = time.monotonic() + 8
        while time.monotonic() < until:
            result = fn()
            if result:
                return result
            time.sleep(.2)
        raise DoudianWorkbenchError(message)

    def _close_log(self):
        dialog=self._log_dialog()
        if not dialog:
            raise DoudianWorkbenchError('当前页未显示该计划的日志。')
        dismiss_detail(self,self.handle,dialog)
        def dismissed():
            query = self._query(self.doc)
            return query and not query.get('adId') and not self._tabs(self.doc,'日志')
        self._wait(dismissed, '日志层未关闭，未进行后续操作。')

    def _open_log(self):
        if self._log_dialog():
            self._close_log()
        if self._query(self.doc).get('adId') or self._tabs(self.doc,'日志'):
            raise DoudianWorkbenchError('请关闭其他计划的详情，再读取所选计划。')
        if not self._nodes(self.doc,'Text','ID：'+self.plan):
            field = self._search_field()
            if field is None:
                raise DoudianWorkbenchError(HELP)
            if not hasattr(self,'search_before'):
                self.search_before = self._value(field) or ''
            self.last_query = self.plan
            if not self._search(field,self.plan):
                raise DoudianWorkbenchError('未能按完整计划 ID 查询当前列表。' + HELP)
            self._wait(lambda: self._nodes(self.doc,'Text','ID：'+self.plan),
                       '按完整 ID 查询后未在当前账户和筛选下找到计划。')
        row = self._row()
        name = _one(self._nodes(row,'Text','日志'),'该行的日志入口')
        self._click_text(name)
        return self._wait(self._log_dialog,'尚未加载该计划的日志。')

    def _sample(self, dlg):
        words = self._names(dlg,'Text')
        fields = {f.CurrentName:self._value(f) for f in self._nodes(dlg,'Edit')}
        start, end = _range(fields)
        try:
            current = _roi(words[words.index('综合营销ROI目标：') + 1])
        except (ValueError, IndexError):
            current = None
        headers = tuple(self._names(dlg,'Header'))
        total = {int(m[1]) for s in words if (m := re.fullmatch(r'共\s*([0-9]+)\s*条记录', s))}
        entries = []
        malformed = False
        for table in self._nodes(dlg, 'Table'):
            cells = self._names(table,'DataItem')
            if len(cells) % len(LOG_HEADERS):
                malformed = True
                continue
            for i in range(0, len(cells), len(LOG_HEADERS)):
                stamp, kind, detail = cells[i:i+3]
                if not STAMP.fullmatch(stamp) or not kind or not detail:
                    malformed = True
                    continue
                entries.append({'time':stamp,'type':kind,'content':detail})
        # Empty and loading states must not be conflated.
        empty = any(s in ('暂无数据','暂无操作记录','暂无记录') for s in words)
        complete = (headers == LOG_HEADERS and not malformed and
                    (total == {len(entries)} and bool(entries) or empty and not entries and total in (set(),{0})))
        unfiltered = _scope_unfiltered(words, fields)
        # The filter list precedes table entries. Applied filters shown after
        # 操作人 disqualify the log unless the next text comes from the table itself.
        if unfiltered:
            idx = words.index('操作人') + 1
            acceptable = {'暂无数据','暂无操作记录','暂无记录','共 0 条记录'}
            if entries:
                acceptable.add(entries[0]['content'])
            if idx < len(words) and not any(words[idx] == t or t.startswith(words[idx] + ' ') for t in acceptable):
                unfiltered = False
        return {'account_id':self._query(self.doc)['aavid'][0], 'plan_id':self.plan, 'current_roi':current,
                'entries':entries, 'start':start, 'end':end, 'complete':bool(complete),
                'date_start':fields.get('请选择开始日期'), 'date_end':fields.get('请选择结束日期'),
                'all_operations':unfiltered, 'editable':len(self._nodes(self._row(),'Button','编辑综合营销ROI目标'))==1}

    def snapshot(self):
        dlg = self._open_log()
        last = None
        def stable():
            nonlocal last
            current = self._sample(dlg)
            if current == last and self._log_dialog() and current['current_roi'] is not None:
                return dict(current, captured_at=time.time())
            last = current
            return None
        return self._wait(stable,'当前计划日志未稳定加载。')

    def open_editor(self, account, old):
        self._close_log()
        if self._query(self.doc).get('aavid') != [account]:
            raise NotSubmitted('投放账户发生变化。')
        row = self._row()
        edit = _one(self._nodes(row,'Button','编辑综合营销ROI目标'),'本计划的 ROI 编辑入口')
        self._invoke(edit)
        def form():
            spinners = self._nodes(self.doc,'Spinner','综合营销ROI目标')
            if len(spinners) != 1:
                return None
            spinner = spinners[0]
            dialog = self.api.ControlViewWalker.GetParentElement(spinner)
            if spinner.CurrentAutomationId != 'overallRoiInputNumber' or not dialog or dialog.CurrentAriaRole != 'dialog':
                return None
            if len(self._nodes(dialog,'Button','取消')) != 1 or len(self._nodes(dialog,'Button','确定')) != 1:
                return None
            value = self._pattern(spinner,'Value')
            if not value or value.CurrentIsReadOnly or _roi(value.CurrentValue) != old:
                return None
            return dialog, value
        return self._wait(form,'无法核实只修改该计划综合营销 ROI 的编辑框。')


def _on_workbench(plan, fn):
    if sys.platform != 'win32':
        raise DoudianWorkbenchError('读取工作台计划日志需要 Windows。')
    import comtypes
    from workbench_quiet import BackgroundUnavailable
    with UI_LOCK:
        comtypes.CoInitialize()
        try:
            return fn(_LogWindow(plan))
        except (DoudianWorkbenchError, NotSubmitted, BackgroundUnavailable):
            raise
        except Exception as exc:
            raise DoudianWorkbenchError('千川日志或计划详情读取失败。' + HELP) from exc
        finally:
            comtypes.CoUninitialize()


def read_plan_log(plan):
    def read(ui):
        try:
            result = ui.snapshot()
            ui._close_log()
            return result
        finally:
            ui.restore_search()
    return _on_workbench(plan, read)


def _confirms(entry, since, old, target):
    when, kind = _edit_event(entry)
    if kind != 'roi' or when < math.floor(since):
        return False
    text = entry['content'] if isinstance(entry, dict) else entry
    pattern = rf'综合营销\s*ROI\s*目标\s*[:：]?\s*({AMOUNT})\s*(?:→|->)\s*({AMOUNT})(?![.\d])'
    return any(_roi(m[1]) == old and _roi(m[2]) == target for m in re.finditer(pattern, text, re.I))


def submit_workbench_roi(account, plan, old, target):
    attempted = False
    def submit(ui):
        nonlocal attempted
        evidence = ui.snapshot()
        latest, clear = _check_log(evidence, plan, time.time())
        if (evidence['account_id'] != account or not clear or latest > time.time() - HOUR or
                not evidence.get('editable') or _roi(evidence['current_roi']) != old):
            raise NotSubmitted('计划、日志或 ROI 已发生变化，请重新核对。')
        dialog, field = ui.open_editor(account, old)
        if not ui._query(ui.doc).get('aavid') == [account]:
            raise NotSubmitted('当前账户发生变化。')
        field.SetValue(target)
        if _roi(field.CurrentValue) != target:
            raise NotSubmitted('平台输入框未回显目标值。')
        save = _one(ui._nodes(dialog,'Button','确定'), 'ROI 修改确认按钮')
        if not save.CurrentIsEnabled or save.CurrentIsOffscreen:
            raise NotSubmitted('平台尚未允许确认本次修改。')
        # Persisted receipt is uncertain from the instant Invoke is attempted.
        attempted = True
        ui._invoke(save)
        ui._wait(lambda: not ui._nodes(ui.doc,'Spinner','综合营销ROI目标'),'尚未收到提交回显。')
        updated = ui.snapshot()
        if not (updated['account_id'] == account and updated['current_roi'] == target and
                any(_confirms(e, evidence['captured_at'], old, target) for e in updated['entries'])):
            raise RuntimeError('平台尚未同时回显新值和本次操作日志。')
        try:
            ui._close_log()
            ui.restore_search()
        except Exception:
            # The old/new log and the new displayed value already attest the
            # transaction. Navigation cleanup must not invalidate its receipt.
            pass
    try:
        _on_workbench(plan, submit)
    except Exception as exc:
        if attempted:
            raise RuntimeError('平台确认后未能核实结果。') from exc
        raise NotSubmitted(str(exc)) from exc



class WorkbenchROI:
    """Use the same SQLite connection factory as QianchuanService.database."""
    def __init__(self, database_factory, clock=time.time, reader=None, submitter=None):
        self.database = database_factory
        self.clock = clock
        self.reader = reader or read_plan_log
        self.submitter = submitter or submit_workbench_roi

    @staticmethod
    def _table(db):
        db.execute('''CREATE TABLE IF NOT EXISTS qc_workbench_roi_tickets(
          ticket TEXT PRIMARY KEY, account TEXT NOT NULL, plan TEXT NOT NULL,
          before_value TEXT NOT NULL, target TEXT NOT NULL, state TEXT NOT NULL, message TEXT NOT NULL)''')

    @staticmethod
    def _local(db, account, plan):
        a = db.execute('SELECT changed FROM qc_workbench_roi WHERE plan=?', (plan,)).fetchone()
        b = db.execute('SELECT changed,seen FROM qc_roi WHERE account=? AND plan=?', (account, plan)).fetchone()
        return float(a[0]) if a else 0, float(b[0]) if b else 0

    def _inspect(self, plan, target):
        row = {'id': plan, 'target':target, 'old':None, 'last_changed':0.0, 'unlock_at':0.0,
               'action':'review', 'reason':'请核对计划日志'}
        try:
            evidence = self.reader(plan)
            now = self.clock()
            latest, clear = _check_log(evidence, plan, now)
            account = evidence['account_id']
            with self.database() as db:
                last = max(latest, *self._local(db, account, plan))
            unlock = last + HOUR if last else 0
            old = _roi(evidence['current_roi']) if evidence.get('current_roi') is not None else None
            row.update(account_id=account, old=old, last_changed=last, unlock_at=unlock)
            if old == target:
                row.update(action='skip', reason='目标值相同')
            elif unlock > now:
                mins = math.ceil((unlock - now) / 60)
                row.update(action='skip', reason=f'距上次改值不足 1 小时，还需 {mins} 分钟')
            elif not clear:
                if evidence.get('date_start') and evidence.get('date_end') and (
                        evidence.get('start', math.inf) > now-HOUR or evidence.get('end',0) < int(now)):
                    start = datetime.fromtimestamp(now-HOUR,CHINA).strftime('%Y-%m-%d')
                    end = datetime.fromtimestamp(now,CHINA).strftime('%Y-%m-%d')
                    row['reason'] = (f"计划日志当前为 {evidence['date_start']} 至 {evidence['date_end']}。"
                                     f"请在「计划视图」把日期选为 {start} 至 {end} 后重新预览。")
                else:
                    row['reason'] = '最近一小时的操作日志未读全、仍有筛选或有未识别的改值记录。'
            elif old is None:
                row['reason'] = '已核对日志。尚未读取到该计划当前的综合营销 ROI 目标。'
            elif not evidence.get('editable'):
                row['reason'] = '已核对日志。当前界面缺少可核实的目标 ROI 编辑控件。'
            else:
                row.update(action='change', reason='当前日志和本地记录均允许修改')
        except (DoudianWorkbenchError, ValueError, OSError, KeyError, NotSubmitted) as exc:
            row['reason'] = str(exc)
        if row['action']=='review':
            from qianchuan_errors import diagnostic
            row['diagnostic']=diagnostic(row['reason'],'roi',{'plan_id':plan})
        return row

    def preview(self, data):
        plan, target = _id(data.get('plan_id')), _roi(data.get('roi'))
        row = self._inspect(plan, target)
        token = ''
        if row['action'] == 'change':
            token = uuid.uuid4().hex
            with self.database() as db:
                self._table(db)
                db.execute('INSERT INTO qc_workbench_roi_tickets VALUES (?,?,?,?,?,?,?)',
                           (token, row['account_id'], plan, row['old'], target, 'preview', ''))
        return {'preview_id':token, 'rows':[row]}

    @staticmethod
    def _receipt(plan, state, message):
        if state == 'submitting':
            state, message = 'unknown', '该次提交可能已送达，请核实平台回执，避免重复提交。'
        row={'id':plan,'status':state,'message':message}
        if state=='unknown':
            from qianchuan_errors import diagnostic
            row['diagnostic']=diagnostic(message,'roi',{'plan_id':plan},write_state='unknown')
        return {'rows':[row]}

    def apply(self, data):
        token = data.get('preview_id')
        with self.database() as db:
            self._table(db)
            ticket = db.execute('SELECT account,plan,before_value,target,state,message '
                                'FROM qc_workbench_roi_tickets WHERE ticket=?', (token,)).fetchone()
        if not ticket:
            raise ValueError('请先取得可修改的计划预览。')
        account, plan, old, target, state, message = ticket
        if state != 'preview':
            return self._receipt(plan, state, message)
        fresh = self._inspect(plan, target)
        with self.database() as db:
            db.execute('BEGIN IMMEDIATE')
            state, message = db.execute('SELECT state,message FROM qc_workbench_roi_tickets WHERE ticket=?',
                                        (token,)).fetchone()
            if state != 'preview':
                return self._receipt(plan, state, message)
            manual, recorded = self._local(db, account, plan)
            stamp = self.clock()
            message = ''
            if fresh['action'] != 'change':
                message = fresh['reason']
            elif fresh.get('account_id') != account or fresh['old'] != old:
                message = '账户或原 ROI 已改变，请重新预览。'
            elif max(manual, recorded) + HOUR > stamp:
                message = '已有其他提交占用本计划，尚未满一小时。'
            if message:
                db.execute("UPDATE qc_workbench_roi_tickets SET state='skipped',message=? WHERE ticket=?",
                           (message, token))
                return self._receipt(plan, 'skipped', message)
            db.execute("UPDATE qc_workbench_roi_tickets SET state='submitting' WHERE ticket=?", (token,))
            db.execute('INSERT OR REPLACE INTO qc_workbench_roi VALUES (?,?)', (plan, stamp))
            db.execute('INSERT OR REPLACE INTO qc_roi VALUES (?,?,?,?)', (account, plan, stamp, float(old)))
        try:
            # A normal return requires a platform receipt/readback for this exact target.
            self.submitter(account, plan, old, target)
            state, message = 'updated', '已核实平台 ROI 改值成功。'
        except NotSubmitted as exc:
            state, message = 'skipped', str(exc)
        except Exception:
            state, message = 'unknown', '平台回执待核实，保留一小时锁定。'
        with self.database() as db:
            db.execute('BEGIN IMMEDIATE')
            if state != 'unknown':
                final = self.clock() if state == 'updated' else None
                db.execute('UPDATE qc_workbench_roi SET changed=? WHERE plan=? AND changed=?',
                           (final if final is not None else manual, plan, stamp))
                db.execute('UPDATE qc_roi SET changed=?,seen=? WHERE account=? AND plan=? AND changed=?',
                           (final if final is not None else recorded, float(target if final is not None else old),
                            account, plan, stamp))
            db.execute('UPDATE qc_workbench_roi_tickets SET state=?,message=? WHERE ticket=?', (state,message,token))
        return self._receipt(plan, state, message)
