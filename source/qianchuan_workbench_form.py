"""Prepare an unpublished product Chengfang form through its public Windows controls.

prepare_draft supports phases accounts and apply. IDs in accounts are the public
Douyin handles displayed by the official picker. Unknown video counts are None.
No path in this module presses the publish button or opens an existing campaign.
"""
import re
import sys
import threading
import time
from decimal import Decimal, InvalidOperation
from urllib.parse import parse_qs, urlsplit

from doudian_workbench import _UI, _workbench_handles
from qianchuan_step_progress import report_step
from qianchuan_workbench_video import CAP, PLAN_CAP, NativeVideoPicker, ids_in, read_all


HINT = '请在已登录的抖店工作台打开「巨量千川 → 乘方 → 商品 → 商品视图」或商品乘方新建页，再返回工具箱。'
_ORIGIN = 'qianchuan.jinritemai.com'
_NEW = '/create-ad/overall-product'
_PID = re.compile(r'[1-9]\d{5,19}', re.ASCII)
_HANDLE = re.compile(r'\S{1,80}')
_PRODUCT_SEARCH = '请输入商品名称/ID搜索'
_AUTHOR_HEADER = '为商品添加抖音号'
_AUTO = '联盟合作达人自动投'
_LOCK = threading.Lock()


def _creator_authorization_scope(labels):
    """Interpret only the alliance section of the official account picker."""
    lines = {re.sub(r'[\s，。；、：,:;]+','',v) for v in labels}
    if any('未授权则向达人发起托管授权' in line or '自动申请托管授权并拉取' in line
           or '自动申请达人授权' in line for line in lines):
        return 'may_request'
    if (lines & {'仅投放已授权达人','仅自动拉取已授权抖音号','仅拉取已授权达人'} and
            lines & {'不自动申请授权','不会自动申请授权','不自动申请托管授权'}):
        return 'existing_only'
    return 'unknown'


def _official(url, route):
    try:
        parts = urlsplit(url or '')
        if parts.scheme != 'https' or parts.netloc != _ORIGIN or parts.path != route:
            return False
        if route == '/overall-prom':
            keys = {k.lower() for raw in (parts.query,parts.fragment.lstrip('?')) for k in parse_qs(raw)}
            return not keys.intersection({'adid','ad_id','planid','plan_id'})
        return not parts.fragment
    except ValueError:
        return False


def _fresh_page(url):
    if not _official(url, _NEW):
        return False
    params = parse_qs(urlsplit(url).query, keep_blank_values=True)
    return set(params) <= {'aavid'} and (not params or len(params['aavid']) == 1 and
                                         bool(_PID.fullmatch(params['aavid'][0])))


def _setting(value, label):
    raw = str(value or '').strip()
    if not re.fullmatch(r'\d{1,10}(?:\.\d{1,2})?', raw, re.ASCII) or Decimal(raw) <= 0:
        raise ValueError(label + '须是正数，最多两位小数。')
    return raw


def _one(items, what):
    if len(items) != 1:
        raise ValueError(f'无法唯一核对{what}。请检查当前未提交的商品乘方页面。')
    return items[0]


def _wait(read, message, timeout=6):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        value = read()
        if value:
            return value
        time.sleep(.12)
    raise ValueError(message)


def _number(text):
    try:
        return Decimal(text)
    except (InvalidOperation, ValueError, TypeError):
        return None


def _account_row(words, selected, enabled):
    ids = [(i, m[1]) for i, w in enumerate(words) if (m := re.fullmatch(r'ID\s*[:：]\s*(\S+)', w))]
    if len(ids) != 1 or ids[0][0] < 1 or not _HANDLE.fullmatch(ids[0][1]):
        return None
    index, aid = ids[0]
    denied = not enabled or bool({'无权限','可申请','授权失效','授权过期','未授权'}.intersection(words))
    eligible = False if denied else True if '授权生效' in words else None
    return {'id':aid, 'name':words[index - 1], 'eligible':eligible,
            'mall':'可投商城' in words, 'selected':selected}


_OPTION_NAMES = {
    'commission': ('含达人佣金出价',),
    'smart_coupon': ('智能优惠券','开启智能优惠券','启用智能优惠券'),
    'aigc_creative': ('AIGC动态创意','开启AIGC动态创意','启用AIGC动态创意'),
}


def _options(payload):
    selected = {}
    for key, names in _OPTION_NAMES.items():
        value = payload.get(key)
        if value is None:
            continue
        if type(value) is not bool:
            raise ValueError('「'+names[0]+'」仅支持开启、关闭或沿用官方设置。')
        selected[key] = value
    return selected


def _wanted(raw):
    if not isinstance(raw, list) or not raw or len(raw) > 30:
        raise ValueError('请为当前商品勾选 1 至 30 个已授权抖音号。')
    if any(not isinstance(v, str) or not _HANDLE.fullmatch(v) for v in raw) or len(set(raw)) != len(raw):
        raise ValueError('所选的抖音号 ID 无效或重复。')
    return list(raw)


def _validate_accounts(rows, ids, *, report=None):
    selected=_wanted(ids)
    if len({h.casefold() for h in selected})!=len(selected):
        raise ValueError('所选抖音号的公开 ID 重复。')
    candidates={}
    for row in rows:
        handle=row.get('id') if isinstance(row,dict) else None
        if not isinstance(handle,str) or not _HANDLE.fullmatch(handle) or '...' in handle:
            raise ValueError('本款候选名单有无法识别的抖音号，无法核对所选号的唯一身份。')
        candidates.setdefault(handle.casefold(),[]).append(row)
    verified=[]
    problems=[]
    for index,handle in enumerate(selected,1):
        matches=candidates.get(handle.casefold(),[])
        report_step(report,'verifying_accounts',label='核对本号身份与可投资格',account_id=handle,
                    account_name=matches[0].get('name','') if len(matches)==1 else '',current=index,total=len(selected))
        if len(matches)>1:
            reason='候选记录中该号出现多次，身份不唯一。'
        elif not matches or matches[0]['id']!=handle:
            reason='本款候选名单中没有该公开抖音号。'
        elif matches[0].get('eligible') is not True:
            reason=matches[0].get('reason') or ('官方显示本款不可选。' if matches[0].get('eligible') is False else '授权或可投资格待核实。')
        else:
            verified.append(matches[0])
            continue
        problems.append(handle+' · '+reason)
    if problems:
        raise ValueError(' '.join(problems))
    return verified


class DraftWindow(_UI):
    def __init__(self,expected_account_id=None,*,report=None):
        self.expected_account_id = str(expected_account_id or '')
        self.report=report
        report_step(self.report,'opening_product',label='定位商品乘方新建表单')
        super().__init__()

    def _locate(self):
        drafts, lists, plans = [], [], []
        from workbench_quiet import current
        source=getattr(current(),'draft_source',None)
        for hwnd in _workbench_handles():
            for doc in self._nodes(self.api.ElementFromHandle(hwnd), 'Document'):
                url = self._value(doc) or ''
                owner = parse_qs(urlsplit(url).query).get('aavid', [])
                if self.expected_account_id and owner != [self.expected_account_id]:
                    continue
                if source and owner!=[source.account]:
                    continue
                if source and source.mode=='商品乘方草稿' and not self.api.CompareElements(doc,source.doc):
                    continue
                if doc.CurrentName == '商品乘方' and _fresh_page(url):
                    drafts.append(doc)
                elif _official(url, '/overall-prom') and doc.CurrentName == '投放管理':
                    if source and (source.mode!='商品视图' or not self.api.CompareElements(doc,source.doc)):
                        continue
                    tabs = {re.sub(r'^Tab \d+ of \d+ ','',t.CurrentName) for t in self._nodes(doc, 'TabItem')
                            if (p := self._pattern(t, 'SelectionItem')) and p.CurrentIsSelected}
                    if {'商品','商品视图'} <= tabs:
                        lists.append(doc)
                    elif not source and {'商品','计划视图'} <= tabs and owner and self.expected_account_id == owner[0]:
                        plans.append(doc)
        return drafts, lists, plans

    def _document(self):
        drafts, lists, plans = self._locate()
        if drafts:
            return _one(drafts, '商品乘方新建页')
        if not lists and plans:
            current = _one(plans, '该广告账户的商品计划视图')
            buttons = set(self._names(current,'Button'))
            if (not {'＋ 商品乘方','商品乘方'}.intersection(buttons) or buttons & {'确认修改','保存修改','确定','取消','保存'}
                    or {'新建广告','操作日志','计划详情'} & set(self._names(current,'Text'))):
                raise ValueError('当前计划视图有弹窗或详情，请先回到商品计划列表。')
            tab = _one([t for t in self._nodes(current,'TabItem')
                        if t.CurrentName.endswith('商品视图') and re.fullmatch(r'rc-tabs-\d+-tab-product',t.CurrentAutomationId)],
                       '商品视图标签')
            select = self._pattern(tab,'SelectionItem')
            if not select or not tab.CurrentIsEnabled:
                raise ValueError(HINT)
            action = self._pattern(tab,'LegacyIAccessible')
            if not action or action.CurrentDefaultAction!='点击':
                raise ValueError('后台未提供商品视图的原生点击操作。')
            action.DoDefaultAction()
            lists = _wait(lambda:self._locate()[1],'未切回同一广告账户商品视图。')
        if not lists:
            raise ValueError(HINT)
        page = _one(lists, '商品视图')
        self._invoke(_one(self._nodes(page, 'Button', '＋ 商品乘方'), '「＋ 商品乘方」入口'))
        drafts = _wait(lambda:self._locate()[0], HINT, 9)
        return _one(drafts, '新打开的商品乘方页')

    def _guard(self):
        url = self._value(self.doc) or ''
        if not _fresh_page(url) or self.doc.CurrentName != '商品乘方':
            raise ValueError('当前页面已离开商品乘方新建流程。' + HINT)
        value = parse_qs(urlsplit(url).query).get('aavid', [''])[0]
        if hasattr(self, 'owner') and self.owner != value:
            raise ValueError('当前广告账户已经改变，请重新选择商品。')
        self.owner = value

    def _seq(self):
        if not hasattr(self, '_seq_cache'):
            self._seq_cache = self.api.CreateCacheRequest()
            for prop in ('Name','ControlType'):
                self._seq_cache.AddProperty(getattr(self.u, 'UIA_' + prop + 'PropertyId'))
        found = self.doc.FindAllBuildCache(self.u.TreeScope_Descendants, self.api.CreateTrueCondition(), self._seq_cache)
        result = []
        for i in range(found.Length):
            n = found.GetElement(i)
            result.append((n.CachedControlType, (n.CachedName or '').strip(), n))
        return result

    def _words(self):
        return [v.strip() for v in self._names(self.doc, 'Text')]

    def _after(self, prefix, seq=None):
        seq = self._seq() if seq is None else seq
        markers = [i for i, (k,v,_) in enumerate(seq) if k == self.u.UIA_TextControlTypeId and v.startswith(prefix)]
        return seq[_one(markers, '「'+prefix+'」区域')+1:]

    def _pick_button(self, label, prefix=None):
        self._guard()
        if prefix is None:
            items = self._nodes(self.doc, 'Button', label)
        else:
            items = [n for k,v,n in self._after(prefix) if k == self.u.UIA_ButtonControlTypeId and v == label]
        self._invoke(_one(items,'「'+label+'」按钮'))

    def _check(self, name):
        el = _one(self._nodes(self.doc, 'CheckBox', name), name)
        pattern = self._pattern(el, 'Toggle')
        if not pattern or pattern.CurrentToggleState not in (0,1):
            raise ValueError('无法核对「'+name+'」开关。')
        return bool(pattern.CurrentToggleState)

    def _toggle(self, name, wanted):
        report_step(getattr(self,'report',None),'setting_option',label=name,value=wanted)
        if self._check(name) == wanted:
            return
        self._guard()
        el = _one(self._nodes(self.doc, 'CheckBox', name), name)
        if not el.CurrentIsEnabled:
            raise ValueError('当前表单无法调整「'+name+'」。')
        self._pattern(el,'Toggle').Toggle()
        if name == _AUTO and not wanted:
            prompt = '确定要关闭联盟合作达人自动投吗'
            _wait(lambda:prompt in self._words() or not self._check(name), '后台未确认关闭联盟合作达人自动投。')
            if prompt in self._words():
                report_step(getattr(self,'report',None),'setting_option',label='确认关闭'+name,value=False)
                self._pick_button('确认', prompt)
        _wait(lambda:self._check(name) == wanted,'「'+name+'」开关未回读为请求值。')

    def _main(self, pid):
        words = self._words()
        if '选择要投放的商品' not in words:
            raise ValueError('未能确认商品乘方的选品区域。')
        product_section = words[words.index('选择要投放的商品')+1:]
        counts = [v for v in product_section if re.fullmatch(r'已添加：\d+/30',v)]
        if counts and counts[0] == '已添加：0/30':
            return None
        if not counts or counts[0] != '已添加：1/30':
            raise ValueError('当前草稿包含多款商品，或后台没有提供单款计数。请另开空白商品乘方页面。')
        for cell in self._nodes(self.doc, 'DataItem'):
            if not re.search(r'\sID\s*[:：]\s*'+re.escape(pid)+r'(?=\s|$)', cell.CurrentName or ''):
                continue
            row = self.api.ControlViewWalker.GetParentElement(cell)
            cells = self._nodes(row,'DataItem') if row else []
            if (cells and self.api.CompareElements(cells[0],cell) and
                    self._nodes(row,'Button','删除') and self._nodes(row,'Button','添加自选素材')):
                return row
        raise ValueError('当前草稿的商品 ID 与所选商品不符，请另开空白商品乘方页面。')

    def _new_product(self, pid):
        words = self._words()
        if '已添加：0/30' not in words:
            raise ValueError('只能从空白表单添加所选商品。')
        if not self._nodes(self.doc, 'Edit', _PRODUCT_SEARCH):
            report_step(getattr(self,'report',None),'opening_product',label='打开商品选择器')
            self._pick_button('添加商品')
        fields = _wait(lambda:self._nodes(self.doc,'Edit',_PRODUCT_SEARCH),'官方选品框未打开。')
        field = self._pattern(_one(fields,'选品搜索框'),'Value')
        if not field or field.CurrentIsReadOnly:
            raise ValueError('选品搜索框无法填写。')
        report_step(getattr(self,'report',None),'searching_product',label='按完整商品 ID 搜索')
        field.SetValue(pid)
        _wait(lambda:field.CurrentValue == pid,'选品框未回显完整商品 ID。')
        def candidate():
            seq = self._seq()
            texts = [v for k,v,_ in seq if k == self.u.UIA_TextControlTypeId]
            if ('共 1 条记录' not in texts or '已选 0/30：' not in texts or
                    [v for v in texts if re.fullmatch(r'ID\s*[:：]\s*\d+',v)] != ['ID：'+pid]):
                return None
            start = [i for i,(_,v,_) in enumerate(seq) if v == '首次上架时间']
            end = [i for i,(_,v,_) in enumerate(seq) if v == 'ID：'+pid]
            if len(start) != 1 or len(end) != 1 or start[0] >= end[0]:
                return None
            check = [el for k,v,el in seq[start[0]+1:end[0]] if k == self.u.UIA_CheckBoxControlTypeId and not v]
            return check[0] if len(check) == 1 and check[0].CurrentIsEnabled else None
        cb = _wait(candidate, '后台未返回该 ID 对应的唯一可投商品。')
        toggle = self._pattern(cb,'Toggle')
        if not toggle or toggle.CurrentToggleState != 0:
            raise ValueError('候选商品的勾选状态无法确认。')
        report_step(getattr(self,'report',None),'selecting_product',label='勾选唯一匹配商品')
        toggle.Toggle()
        _wait(lambda:'已选 1/30：' in self._words(),'商品勾选结果未回显。')
        report_step(getattr(self,'report',None),'reading_accounts',label='打开本商品抖音号选择器')
        self._pick_button('下一步','已选 1/30：')
        _wait(lambda:_AUTHOR_HEADER in self._words(),'未打开本商品的抖音号选择器。')

    def _account_picker(self, pid):
        self._guard()
        if '添加自选素材' in self._words() or '我的视频' in self._words():
            raise ValueError('请先在千川完成或退出当前素材选择框，再读取本商品账号。')
        if self._main(pid) is None:
            self._new_product(pid)
        row = self._main(pid)
        if _AUTHOR_HEADER not in self._words():
            actions = [e for e in self._nodes(row,'Button') if e.CurrentName in
                       ('管理抖音号','管理手动添加抖音号','手动添加抖音号','添加抖音号')]
            report_step(getattr(self,'report',None),'reading_accounts',label='打开本商品抖音号选择器')
            self._invoke(_one(actions,'当前商品抖音号管理'))
            _wait(lambda:_AUTHOR_HEADER in self._words(),'未进入该商品的账号选择器。')
        report_step(getattr(self,'report',None),'reading_accounts',label='读取本商品可用抖音号')
        return self._read_accounts(pid)

    def _read_accounts(self, pid):
        self._guard()
        self._main(pid)
        if _AUTHOR_HEADER not in self._words():
            raise ValueError('未处于本商品的抖音号选择器。')
        entries = []
        tables = self._nodes(self.doc,'Table')
        for table in tables:
            if not self._nodes(table,'Header','抖音号') and not self._nodes(table,'HeaderItem','抖音号'):
                # Chromium versions can flatten table headers outside the table.
                if not any(re.fullmatch(r'.+ ID:\s*\S+', x) for x in self._names(table,'DataItem')):
                    continue
            for el in self._nodes(table,'DataItem'):
                if not re.fullmatch(r'.+ ID:\s*\S+', el.CurrentName or ''):
                    continue
                row = self.api.ControlViewWalker.GetParentElement(el)
                check = self._nodes(row,'CheckBox')
                if len(check) != 1:
                    continue
                state = self._pattern(check[0],'Toggle')
                if not state or state.CurrentToggleState not in (0,1):
                    continue
                info = _account_row([s.strip() for s in self._names(row,'Text')], bool(state.CurrentToggleState),
                                    bool(check[0].CurrentIsEnabled))
                if info:
                    entries.append((info,el))
        ids = [r['id'] for r,el in entries]
        if len(set(ids)) != len(ids):
            raise ValueError('账号选择器出现重复 ID，请核对。')
        tail = [v for k,v,n in self._after(_AUTHOR_HEADER) if k == self.u.UIA_TextControlTypeId]
        self.creator_scope = (_creator_authorization_scope(tail[:tail.index('手动选择抖音号')])
                              if '手动选择抖音号' in tail else 'unknown')
        totals = [int(m[1]) for v in tail if (m := re.fullmatch(r'共\s*(\d+)\s*条记录',v))]
        selected = [int(m[1]) for v in tail if (m := re.fullmatch(r'当前商品已选：(\d+)/30',v))]
        if len(totals) != 1 or len(selected) != 1:
            raise ValueError('未能核对本商品的候选号总数，请稍后重试。')
        search = self._nodes(self.doc,'Edit','请输入抖音号名称或ID搜索')
        unfiltered = len(search) == 1 and not (self._value(search[0]) or '').strip()
        complete = totals[0] == len(entries) and selected[0] == sum(r['selected'] for r,e in entries) and unfiltered
        return entries, complete

    def _select_accounts(self, pid, ids):
        entries,complete = self._account_picker(pid)
        if not complete:
            raise ValueError('候选抖音号未读全，请在后台清除筛选，并核对分页。')
        rows = _validate_accounts([r for r,_ in entries],ids,report=getattr(self,'report',None))
        selected = {r['id'] for r,el in entries if r['selected']}
        # Never silently remove a manually selected account (which may own draft assets).
        if selected.difference(ids):
            raise ValueError('当前草稿还有本次未勾选的抖音号。请先在后台核对并移除，或另开草稿。')
        report_step(getattr(self,'report',None),'selecting_accounts',label='逐号核对本次所选抖音号',
                    current=len(selected),total=len(ids))
        for aid in ids:
            if aid in selected:
                continue
            entries,complete = self._read_accounts(pid)
            if not complete:
                raise ValueError('勾选期间候选账号列表发生变化。')
            info,el = _one([(r,e) for r,e in entries if r['id']==aid and r['eligible']], '授权账号 '+aid)
            if not info['selected']:
                report_step(getattr(self,'report',None),'adding_account',label='勾选抖音号',
                            account_id=aid,account_name=info.get('name',''),current=len(selected)+1,total=len(ids))
                self._invoke(el)  # The accessible account cell invokes its own row's select action.
            selected.add(aid)
            def reflects():
                latest,complete = self._read_accounts(pid)
                return complete and {r['id'] for r,e in latest if r['selected']} == selected
            _wait(reflects,'账号勾选结果与后台回显不一致。')
        try:
            report_step(getattr(self,'report',None),'confirming_accounts',label='确认所选抖音号',
                        current=len(selected),total=len(ids))
            self._pick_button('确定','当前商品已选：')
            _wait(lambda:_AUTHOR_HEADER not in self._words(),'选号尚未确认到未提交表单。')
        except (ValueError,RuntimeError) as err:
            limits = [v for v in self._words() if '商城' in v and len(v)<=200 and
                      any(word in v for word in ('请至少','必须','不可投','无法投','须选择','至少选择','暂不支持'))]
            if limits:
                raise ValueError('千川提示：'+limits[-1]) from err
            raise
        self._main(pid)
        return rows


    def _field(self, kind, label):
        el = _one(self._nodes(self.doc,kind,label), label)
        value = self._pattern(el,'Value')
        if not value:
            raise ValueError('无法读取「'+label+'」。')
        return el,value

    def _fields(self, pid, budget, roi, plan_name):
        self._guard()
        self._main(pid)
        expected = [('Spinner','投放日预算',budget),('Spinner','综合营销ROI目标',roi)]
        if plan_name:
            expected.append(('Edit','计划名称',plan_name))
        for field_index,(kind,label,value) in enumerate(expected,1):
            el,field = self._field(kind,label)
            if not el.CurrentIsEnabled or field.CurrentIsReadOnly:
                raise ValueError('后台「'+label+'」不可填写。')
            report_step(getattr(self,'report',None),'filling_field',label=label,value=value,
                        current=field_index,total=len(expected))
            field.SetValue(value)
        return self._read_fields()

    def _read_fields(self):
        return {'budget': self._field('Spinner','投放日预算')[1].CurrentValue,
                'roi': self._field('Spinner','综合营销ROI目标')[1].CurrentValue,
                'plan_name': self._field('Edit','计划名称')[1].CurrentValue}

    def _total_materials(self, pid):
        row = self._main(pid)
        if not row:
            raise ValueError('尚未选定本商品。')
        totals = [int(match[1]) for name in self._names(row,'DataItem')
                  if (match := re.fullmatch(r'共\s*(\d+)\s*条自选素材\s*0\s*条标题\s*添加自选素材',name.strip()))]
        return _one(totals,'官方主表中的自选素材总数与空标题计数')

    def _confirm_authors(self,pid,ids):
        entries,complete = self._account_picker(pid)
        report_step(getattr(self,'report',None),'verifying_accounts',label='回读抖音号勾选结果',total=len(ids))
        actual = {r['id'] for r,el in entries if r['selected']}
        okay = complete and actual == set(ids)
        if okay:
            _validate_accounts([r for r,e in entries],ids,report=getattr(self,'report',None))
        self._pick_button('取消','当前商品已选：')
        _wait(lambda:_AUTHOR_HEADER not in self._words(),'未返回商品主表。')
        if not okay:
            raise ValueError('重新打开账号选择器时，已勾选账号与请求不一致。')
        report_step(getattr(self,'report',None),'verifying_accounts',label='抖音号勾选结果已核对',current=len(ids),total=len(ids))
        return True

    def _timing(self):
        modes = []
        for name,mode in [('从今日起长期投放','long'),('设置开始和结束日期','range')]:
            if len(controls:=self._nodes(self.doc,'RadioButton',name))!=1:
                return None
            p = self._pattern(controls[0],'SelectionItem')
            if p and p.CurrentIsSelected:
                modes.append(mode)
        return modes[0] if len(modes)==1 else None

    def _option_control(self,key):
        labels = set(_OPTION_NAMES[key])
        choices = []
        for kind in ('CheckBox','Button','Custom'):
            for node in self._nodes(self.doc,kind):
                caption=''.join((node.CurrentName or '').split())
                if caption not in labels:
                    if caption:
                        continue
                    labeled=getattr(node,'CurrentLabeledBy',None)
                    if not labeled or ''.join((labeled.CurrentName or '').split()) not in labels:
                        if not self._adjacent_option(node,key,labels):
                            continue
                role = (node.CurrentAriaRole or '').lower()
                if kind!='CheckBox' and role not in ('switch','checkbox'):
                    continue
                toggle = self._pattern(node,'Toggle')
                if toggle and toggle.CurrentToggleState in (0,1):
                    choices.append((node,bool(toggle.CurrentToggleState),toggle.Toggle))
                    continue
                attributes = node.GetCurrentPropertyValue(self.u.UIA_AriaPropertiesPropertyId) or ''
                state = re.search(r'(?:^|;)checked=(true|false)(?:;|$)',attributes,re.I)
                action = self._pattern(node,'Invoke')
                if state:
                    choices.append((node,state[1].lower()=='true',action.Invoke if action else None))
        return choices[0] if len(choices)==1 else None

    def _adjacent_option(self,node,key,labels):
        # Current Chromium exposes these as unnamed semantic switches, each
        # immediately followed by its exact visible name inside a named region.
        section={'aigc_creative':'素材创意','smart_coupon':'增值权益'}.get(key)
        if not section or node.CurrentAriaRole!='switch':
            return False
        walker=self.api.RawViewWalker
        sibling=walker.GetNextSiblingElement(node)
        if (not sibling or sibling.CurrentControlType!=self.u.UIA_TextControlTypeId or
                ''.join((sibling.CurrentName or '').split()) not in labels):
            return False
        parent=node
        for _ in range(8):
            parent=walker.GetParentElement(parent)
            if not parent or parent.CurrentControlType==self.u.UIA_DocumentControlTypeId:
                break
            if parent.CurrentControlType==self.u.UIA_GroupControlTypeId and parent.CurrentName==section:
                return True
        return False

    def _optional_value(self,key):
        control = self._option_control(key)
        return control[1] if control else None

    def _apply_option(self,key,wanted):
        if key=='commission':
            self._toggle('含达人佣金出价',wanted)
            return
        self._guard()
        report_step(getattr(self,'report',None),'setting_option',label=_OPTION_NAMES[key][0],value=wanted)
        item = self._option_control(key)
        label = _OPTION_NAMES[key][0]
        if not item:
            raise ValueError('当前页面未提供可唯一识别并读取状态的「'+label+'」开关。')
        node,observed,change = item
        if observed==wanted:
            return
        if not change or not node.CurrentIsEnabled:
            raise ValueError('当前页面不允许调整「'+label+'」。')
        change()
        _wait(lambda:self._optional_value(key) is wanted,'「'+label+'」更改后未回读为请求值。')

    def _settings(self):
        words = set(self._words())
        aigc = self._optional_value('aigc_creative')
        coupon = self._optional_value('smart_coupon')
        return {'auto_accounts': self._check(_AUTO), 'commission': self._optional_value('commission'),
                'aigc_creative':aigc,'smart_coupon':coupon,
                'auto_authorization_scope':getattr(self,'creator_scope','unknown'),
                'auto_budget':self._check('开启智能防停投'),
                'timing':self._timing(),
                'smart_assets_required': {'必选','智能优选素材'} <= words,
                'aigc_enabled':aigc,'smart_coupon_enabled':coupon}

    def _material_account(self, pid, row, authors, library=True):
        self._guard()
        self._main(pid)
        if len({a['name'] for a in authors}) != len(authors):
            raise ValueError('素材页出现同名抖音号，无法按显示名称区分素材。')
        report_step(getattr(self,'report',None),'opening_materials',label='打开本号自选素材',
                    account_id=row['id'],account_name=row['name'])
        self._pick_button('添加自选素材')
        _wait(lambda:'添加自选素材' in self._words(),'未打开自选素材选择器。')
        seq = self._after('添加自选素材')
        end = next((i for i,(k,v,n) in enumerate(seq) if k==self.u.UIA_TextControlTypeId and v=='素材'),None)
        if end is None:
            raise ValueError('无法识别本商品的素材账号标签。')
        tabs = [(v,n) for k,v,n in seq[:end] if k==self.u.UIA_TextControlTypeId]
        if sorted(v for v,n in tabs) != sorted(a['name'] for a in authors):
            raise ValueError('素材面板显示的账号名单与已核对账号不一致。')
        label = _one([n for v,n in tabs if v==row['name']], '素材账号 '+row['name'])
        self._video_pid = pid
        self._video_actor={'account_id':row['id'],'account_name':row['name']}
        self._active_verified = len(tabs)==1
        if len(tabs)>1:
            # Actual account tabs are passive Text; their raw ancestor is the
            # tab's own clickable group. Its sibling group contains other tabs.
            group = self.api.RawViewWalker.GetParentElement(label)
            group = self.api.RawViewWalker.GetParentElement(group) if group else None
            action = self._pattern(group,'LegacyIAccessible') if group else None
            if not group or not action or action.CurrentDefaultAction != '点击' or not self._pattern(group,'Invoke'):
                raise ValueError('当前版本的素材账号标签无法按名称精确切换。')
            self._invoke(group)
            time.sleep(.2)
            sel = self._pattern(group,'SelectionItem')
            aria = group.CurrentAriaProperties or ''
            self._active_verified = bool(sel and sel.CurrentIsSelected or re.search(r'(?:^|;)selected=true(?:;|$)',aria,re.I))
        words = self._words()
        if any(re.fullmatch(r'当前抖音号(?:\s*ID)?\s*[:：]\s*'+re.escape(row['id']),v) for v in words):
            self._active_verified = True
        selected = self._material_ids()
        if library:
            report_step(getattr(self,'report',None),'opening_videos',label='打开本号主页视频',
                        account_id=row['id'],account_name=row['name'])
            self._pick_button('添加视频','添加自选素材')
            _wait(lambda:'我的视频' in self._words(),'未打开账号主页视频选择器。')
        return selected

    def _material_ids(self):
        seq = self._after('添加自选素材')
        stop = [i for i,(k,v,n) in enumerate(seq) if k==self.u.UIA_TextControlTypeId and v=='标题']
        seq = seq[:_one(stop,'素材面板中的标题分界')]
        texts = [v for k,v,n in seq if k==self.u.UIA_TextControlTypeId]
        counts = [int(m[1]) for v in texts if (m:=re.fullmatch(r'视频\s*\((\d+)\)',v))]
        count = _one(counts,'当前账号已选视频数')
        if any(re.fullmatch(r'(?:图片|图文)\s*\([1-9]\d*\)',v) for v in texts):
            raise ValueError('草稿已有其他自选素材，请在后台核对。')
        links = [self._value(n) for k,v,n in seq if k==self.u.UIA_HyperlinkControlTypeId]
        found = ids_in('\n'.join(texts),links)
        if count != len(found):
            raise ValueError('草稿素材数与能确认身份的作品 ID 数不一致。')
        return sorted(found)

    def _video_scope(self):
        seq = self._after('我的视频')
        fields = [(v,self._value(el)) for k,v,el in seq if k==self.u.UIA_EditControlTypeId]
        return (fields[:4] == [('请选择','抖音号主页素材'),('请选择',''),('请输入抖音主页视频分享链接搜索',''),
                               ('请选择','全域投放/按创建时间从近到远')] and
                all(not v and re.fullmatch(r'\d*(?:条/页)?',str(value or '')) for v,value in fields[4:]) and self._check('过滤不良素材') and
                not self._check('只看双佣金生效素材'))

    def _video_probe(self, info, add, expected=None):
        report_step(getattr(self,'report',None),'reading_videos',label='读取本号主页视频',
                    account_id=info['id'],account_name=info.get('name',''))
        if not self._video_scope():
            raise ValueError('当前视频来源、搜索条件或创建时间排序未能核对，请在后台检查。')
        def status():
            words = self._words()
            if '暂无可选视频，可能原因：' in words and '已选择 0：' in words:
                return 'empty'
            if any(re.fullmatch(r'共\s*[\d,]+\s*(?:条记录|个视频|条视频)',v) for v in words):
                return 'list'
            return None
        state = _wait(status,'未读到平台明确的空态或素材列表。',4)
        if state=='empty':
            time.sleep(.28)
            if status()!='empty' or not self._video_scope():
                raise ValueError('主页视频列表正在变化，请再核对一次。')
            if not self._active_verified or expected:
                raise ValueError('当前空列表的账号归属或先前作品名单未能核实。')
            report_step(getattr(self,'report',None),'reading_videos',label='本号主页暂无可选视频',
                        account_id=info['id'],account_name=info.get('name',''),loaded=0,total=0,selected=0)
            report_step(getattr(self,'report',None),'closing_materials',label='关闭本号空视频列表',
                        account_id=info['id'],account_name=info.get('name',''))
            self._pick_button('取消','已选择 0：')
            return {'account_id':info['id'],'count':0,'added':0,'status':'eligible_empty','video_ids':[]}
        picker = NativeVideoPicker(self,self._video_pid,info['id'],self._active_verified)
        picker.report=getattr(self,'report',None)
        picker.account_name=info.get('name','')
        found = read_all(picker,expected)
        if add and found:
            read_all(picker,found,choose=True)
            marker = '已选择 '+str(len(found))+'：'
            _wait(lambda:marker in self._words(),'视频勾选总数与逐条 ID 不一致。')
            report_step(getattr(self,'report',None),'confirming_videos',label='确认本号已选视频',
                        account_id=info['id'],account_name=info.get('name',''),loaded=len(found),selected=len(found),total=len(found))
            self._pick_button('确定',marker)
            _wait(lambda:'我的视频' not in self._words(),'未从视频选择器返回自选素材面板。')
        else:
            report_step(getattr(self,'report',None),'closing_materials',label='关闭本号视频选择器',
                        account_id=info['id'],account_name=info.get('name',''))
            self._pick_button('取消','已选择 ')
        return {'account_id':info['id'],'count':len(found),'added':0,
                'status':'matched' if found else 'eligible_empty','video_ids':found}

    def _exit_materials(self,confirm=False):
        report_step(getattr(self,'report',None),'confirming_videos' if confirm else 'closing_materials',
                    label='确认本号视频到商品草稿' if confirm else '关闭本号自选素材面板',
                    **getattr(self,'_video_actor',{}))
        self._pick_button('确定' if confirm else '取消','全部商品共添加：')
        _wait(lambda:'添加自选素材' not in self._words(),'未返回商品乘方主表单。')

    def _cancel_materials(self):
        # On an error, only discard the two verified, unpublished picker layers.
        # If a layer changed, stop on it for the merchant to inspect.
        self._guard()
        if '我的视频' in self._words():
            report_step(getattr(self,'report',None),'closing_materials',label='退出未完成的视频选择器',
                        **getattr(self,'_video_actor',{}))
            self._pick_button('取消','已选择 ')
            _wait(lambda:'我的视频' not in self._words(),'视频选择器未关闭。')
        if '添加自选素材' in self._words():
            self._exit_materials()

    def _videos(self, pid, authors, add, inspect):
        results = [{'account_id':a['id'],'count':None,'added':None if inspect else 0,
                    'status':'unchecked' if inspect else 'not_requested'} for a in authors]
        if not inspect:
            return results
        seen=set()
        index=0
        try:
            # Read the entire batch before applying any account to the parent draft.
            for index,author in enumerate(authors):
                previous=self._material_account(pid,author,authors)
                record=self._video_probe(author,False)
                available=set(record['video_ids'])
                if seen.intersection(available) or not set(previous)<=available:
                    raise ValueError('素材归属重复，或当前草稿包含本次范围外的作品。')
                seen.update(available)
                if len(available)>CAP or len(seen)>PLAN_CAP:
                    raise ValueError('匹配作品超出单号 500 条或计划 3000 条上限。')
                self._exit_materials()
                results[index]=dict(record,added=len(previous),selected_ids=previous)
            if not add:
                return results
            for index,author in enumerate(authors):
                record=results[index]
                wanted=record['video_ids']
                if wanted==record['selected_ids']:
                    continue
                previous=self._material_account(pid,author,authors)
                if previous!=record['selected_ids']:
                    raise ValueError('确认勾选前，账号草稿的作品名单已变化。')
                self._video_probe(author,True,expected=wanted)
                if self._material_ids()!=wanted:
                    raise ValueError('确认到商品草稿前，素材面板的作品 ID 不一致。')
                self._exit_materials(confirm=True)
                current=self._material_account(pid,author,authors,library=False)
                if current!=wanted:
                    raise ValueError('重新打开已填写的草稿后，作品 ID 未能完整回读。')
                self._exit_materials()
                results[index]=dict(record,added=len(current),selected_ids=current,status='added')
        except (ValueError,RuntimeError,OSError) as err:
            message=str(err)
            try:
                self._cancel_materials()
            except (ValueError,RuntimeError,OSError):
                message+=' 当前选择器未关闭，请在后台检查。'
            results[index]=dict(results[index],count=None,added=None,status='unchecked',message=message)
        return results

    def run(self, payload, pid, phase):
        self.report=payload.get('_report_phase',getattr(self,'report',None))
        self._guard()
        if payload.get('expected_account_id') and str(payload['expected_account_id']) != self.owner:
            raise ValueError('当前广告账户与预期账户不一致。')
        report_step(self.report,'opening_product',label='等待商品乘方选品区域加载')
        _wait(lambda:'选择要投放的商品' in self._words(),'商品乘方选品区域尚未加载完成。')
        if phase=='accounts':
            entries,complete = self._account_picker(pid)
            return {'stage':'accounts','product_id':pid,'account_id':self.owner,'staged':False,
                    'accounts':[r for r,e in entries],'accounts_complete':complete,'filled':['商品 ID'],
                    'message': '已按完整商品 ID 核对账号候选。' if complete else '当前账号列表未读全，请核对筛选及翻页。'}
        optional = _options(payload)
        ids = _wanted(payload.get('account_ids') or payload.get('author_ids'))
        budget = _setting(payload.get('budget'),'投放日预算')
        roi = _setting(payload.get('roi'),'综合营销 ROI')
        name = payload.get('plan_name','')
        if not isinstance(name,str) or len(name)>50 or name.strip()!=name or any(ord(c)<32 for c in name):
            raise ValueError('计划名称无效。')
        authors = self._select_accounts(pid,ids)
        auto = payload.get('auto_accounts') is True
        if auto and getattr(self,'creator_scope','unknown')!='existing_only':
            scope = getattr(self,'creator_scope','unknown')
            reason = ('后台提示达人联投会向未授权达人自动申请托管授权。' if scope=='may_request'
                      else '后台未明确达人联投只使用现有授权。')
            return {'stage':'manual','staged':False,'product_id':pid,'account_id':self.owner,'accounts':authors,
                    'mall_badged_author_ids':[a['id'] for a in authors if a['mall']],
                    'author_ids':ids,'selected_accounts':ids,'settings':self._settings(),'filled':['商品 ID','抖音号'],
                    'budget_verified':False,'roi_verified':False,'videos_complete':False,'all_videos_verified':False,
                    'video_results':[],'video_matches':[],'message':reason+'请在后台核对达人授权范围。'}
        self._toggle(_AUTO,auto)
        self._toggle('开启智能防停投',False)
        option_issues=[]
        for key,wanted in optional.items():
            try:
                self._apply_option(key,wanted)
            except ValueError as exc:
                option_issues.append(str(exc))
        self._fields(pid,budget,roi,name)
        add = payload.get('include_videos') is True
        inspect = add or payload.get('pause_when_empty') is True or payload.get('check_video_availability') is True
        results = self._videos(pid,authors,add,inspect)
        self._guard()
        self._main(pid)
        verified = all(type(r['count']) is int and type(r['added']) is int and
                       (r['added']==r['count'] if add else r['added']==0) for r in results)
        if not (inspect and not verified):
            self._confirm_authors(pid,ids)
            total = self._total_materials(pid)
            if verified and total != sum(r['added'] for r in results):
                verified = False
        report_step(self.report,'verifying_draft',label='回读预算、ROI、计划名称与开关')
        fields = self._read_fields()
        settings = self._settings()
        budget_ok,roi_ok = _number(fields['budget'])==_number(budget), _number(fields['roi'])==_number(roi)
        name_ok = name and fields['plan_name']==name
        pause_scope_unknown = (auto and payload.get('pause_when_empty') is True and
                               not any(type(r.get('count')) is int and r['count']>0 for r in results))
        complete = (budget_ok and roi_ok and settings['auto_accounts'] is auto and settings['auto_budget'] is False and
                    not option_issues and all(settings.get(key) is wanted for key,wanted in optional.items()) and
                    (not auto or settings.get('auto_authorization_scope')=='existing_only') and
                    (not inspect or verified) and not pause_scope_unknown)
        staged = bool(complete and (verified or not inspect and total==0) and name_ok and self.owner)
        issues = option_issues+[r['message'] for r in results if r.get('message')]
        if pause_scope_unknown:
            issues.append('达人联投还会自动拉取其他已授权账号，尚未核对这些账号的主页素材，不能登记无视频暂停。')
        filled = ['商品 ID','抖音号']
        if settings['auto_accounts'] is auto:
            filled.append(('开启' if auto else '关闭')+_AUTO)
        if budget_ok: filled.append('日预算')
        if roi_ok: filled.append('综合营销 ROI')
        if name_ok: filled.append('计划名称')
        filled.extend(_OPTION_NAMES[key][0] for key,wanted in optional.items() if settings.get(key) is wanted)
        return {'stage':'filled' if complete else 'manual','staged':staged,'product_id':pid,'account_id':self.owner,
                'budget':fields['budget'],'roi':fields['roi'],'plan_name':fields['plan_name'],
                'budget_verified':budget_ok,'roi_verified':roi_ok,'include_videos':add,
                'selected_accounts':ids,'author_ids':ids,'accounts':authors,'settings':settings,
                'mall_badged_author_ids':[a['id'] for a in authors if a['mall']],
                'video_matches':results,'video_results':results,'videos_by_author':{r['account_id']:r for r in results},
                'videos_complete':verified and not pause_scope_unknown,'all_videos_verified':verified and not pause_scope_unknown,
                'video_scope':'selected_author_ids','filled':filled,
                'message':'；'.join(issues) if issues else ('已在未提交的商品乘方表单回读本次填写结果。' if complete
                                                      else '部分设置未回读为请求值，请在未提交表单核对。')}

    def observe_publish_ready(self,pid,request,proof):
        """Read and recheck the current form. The returned control is never invoked here."""
        self.report=request.get('_report_phase',getattr(self,'report',None))
        report_step(self.report,'verifying_draft',label='核对发布前的商品、抖音号及草稿')
        self._guard()
        requested = _wanted(request.get('account_ids') or request.get('author_ids'))
        ids = set(requested)
        if (proof.get('staged') is not True or not self.owner or proof.get('account_id') != self.owner or
                (request.get('expected_account_id') and str(request['expected_account_id'])!=self.owner) or
                str(request.get('product_id'))!=pid or proof.get('product_id')!=pid or
                sorted(proof.get('author_ids') or []) != sorted(ids)):
            raise ValueError('当前商品、广告账户或所选账号与草稿回执不一致。')
        self._main(pid)
        self._confirm_authors(pid,requested)
        if self._settings() != proof.get('settings'):
            raise ValueError('官方投放设置与本轮回读结果不一致。')
        settings = proof['settings']
        auto = request.get('auto_accounts') is True
        if (settings.get('auto_accounts') is not auto or settings.get('auto_budget') is not False or
                (auto and settings.get('auto_authorization_scope')!='existing_only') or
                settings.get('smart_assets_required') is not True or settings.get('timing')!='long' or
                request.get('timing','long') not in ('long','long_term') or
                any(settings.get(key) is not wanted for key,wanted in _options(request).items())):
            raise ValueError('当前账号扩展、预算追加、佣金、优惠券、AIGC 创意、智能素材或投放日期无法确认。')
        fields = self._read_fields()
        if (not request.get('plan_name') or fields['plan_name']!=request['plan_name'] or
                fields['plan_name']!=proof.get('plan_name') or any(
                    _number(fields[k])!=_number(_setting(request.get(k),k)) or
                    _number(fields[k])!=_number(proof.get(k)) for k in ('budget','roi'))):
            raise ValueError('当前计划名称、日预算或综合营销 ROI 与请求不符。')
        reports = proof.get('video_results') or []
        if auto and request.get('pause_when_empty') is True and not any(
                type(r.get('count')) is int and r['count']>0 for r in reports):
            raise ValueError('达人联投扩展账号的素材无法完整核对，不能判断无视频暂停。')
        inspect = request.get('include_videos') is True or request.get('pause_when_empty') is True or request.get('check_video_availability') is True
        if not inspect:
            if (len(reports)!=len(ids) or {r.get('account_id') for r in reports}!=ids or
                    any(r.get('added')!=0 or r.get('status')!='not_requested' for r in reports)
                    or proof.get('include_videos') is not False or self._total_materials(pid)!=0):
                raise ValueError('未请求添加视频，但当前草稿的自选素材未核对为空。')
            reports = []
        if inspect and (proof.get('all_videos_verified') is not True or proof.get('include_videos') is not
                (request.get('include_videos') is True) or len(reports)!=len(ids) or
                {r.get('account_id') for r in reports}!=ids or
                any(type(r.get('count')) is not int or type(r.get('added')) is not int for r in reports)):
            raise ValueError('缺少逐号主页视频与已选素材回读。')
        if self._total_materials(pid) != sum(r['added'] for r in reports):
            raise ValueError('当前草稿素材数量已经变化。')
        if inspect:
            authors = _validate_accounts(proof['accounts'],requested,report=self.report)
            latest = self._videos(pid,authors,False,True)
            def identity(rows):
                result={}
                for r in rows:
                    available=r.get('video_ids',[])
                    selected=r.get('selected_ids',[])
                    if (type(r.get('count')) is not int or type(r.get('added')) is not int or
                        len(set(available))!=r['count'] or len(set(selected))!=r['added'] or
                        not set(selected)<=set(available) or
                        any(not _PID.fullmatch(str(v)) for v in available+selected)):
                        raise ValueError('缺少可与当前素材面板逐条比对的作品 ID。')
                    result[r['account_id']]=(set(available),set(selected))
                return result
            if identity(latest)!=identity(reports):
                raise ValueError('逐号重新读取的可选视频与原回执不同。')
        self._guard()
        self._main(pid)
        report_step(self.report,'verifying_draft',label='核对发布前的设置与素材总数')
        if (self._read_fields()!=fields or self._settings()!=settings or
                self._total_materials(pid)!=sum(r['added'] for r in reports)):
            raise ValueError('素材核对期间官方表单已变更。')
        button = _one(self._nodes(self.doc,'Button','发布计划'),'未提交商品乘方的发布按钮')
        if not button.CurrentIsEnabled:
            raise ValueError('后台发布按钮不可用。')
        return button


def prepare_draft(payload):
    if not isinstance(payload,dict):
        raise ValueError('商品乘方辅助填写参数无效。')
    pid = str(payload.get('product_id') or '')
    if not _PID.fullmatch(pid):
        raise ValueError('请先选择一个有完整商品 ID 的在售商品。')
    phase = payload.get('phase') or 'accounts'
    if phase not in ('accounts','apply'):
        raise ValueError('未知的草稿操作。')
    if sys.platform != 'win32':
        raise ValueError('后台辅助填写需要 Windows 抖店工作台。')
    if not _LOCK.acquire(blocking=False):
        raise ValueError('已有一个商品草稿操作正在进行。')
    try:
        from qianchuan_owned_surface import owned_page
        page=owned_page()
        if page is not None:
            from qianchuan_dedicated import owner
            from qianchuan_web_draft import Draft
            from qianchuan_web_accounts import open_account_picker,read_picker
            account=payload.get('expected_account_id') or owner(page.url())
            report=payload.get('_report_phase')
            draft=Draft(page,pid,account,report=report)
            draft.guard()
            if phase=='accounts':
                op=open_account_picker(page,pid,account,allow_existing=True,report=report)
                report_step(report,'reading_accounts',label='读取本商品可用抖音号')
                result=read_picker(op,pid,account)
                return dict(result,stage='accounts',staged=False,filled=['商品 ID'])
            return draft.prepare(payload)
        from qianchuan_background import background_action
        with background_action('draft',payload.get('expected_account_id'),pid,allow_open=True) as selected:
            return DraftWindow(selected.account,report=payload.get('_report_phase')).run(payload,pid,phase)
    except (ValueError,RuntimeError):
        raise
    except Exception:
        raise ValueError('读取千川未提交表单时页面发生变化，请检查已填写内容，再重新操作。') from None
    finally:
        _LOCK.release()


def scoped_draft(database, session, reader, action, data):
    """Persist only explicitly typed inputs under the verified local user and advertiser."""
    import json
    from qianchuan_roster_cache import local_user_key
    from qianchuan_batch_journal import draft_products

    owner = session.require_ready('qianchuan')
    if not isinstance(owner,str) or not _PID.fullmatch(owner) or owner != data.get('advertiser_id'):
        raise ValueError('当前连接的广告主与草稿不同，请切回原广告主或新建草稿。')
    purpose = data.get('purpose')
    if purpose not in ('batch_create','gap_fill'):
        raise ValueError('请选择批量建计划或查漏补建用途。')
    key = 'workbench_draft_v1:' + local_user_key() + ':' + owner
    if action == 'save_draft':
        inputs = data.get('form')
        products = inputs.get('product_ids') if isinstance(inputs,dict) else None
        if not isinstance(products,list) or not products or any(
                not isinstance(p,str) or not _PID.fullmatch(p) for p in products):
            raise ValueError('请选择有效的商品 ID。')
        form = {'product_ids':list(dict.fromkeys(products))}
        for field in ('budget','roi'):
            if field in inputs:
                form[field] = _setting(inputs[field], '预算或 ROI')
        for field in ('include_videos','pause_when_empty'):
            if type(inputs.get(field)) is bool:
                form[field] = inputs[field]
        batch = data.get('batch_id')
        with database() as db:
            db.execute('BEGIN IMMEDIATE')
            if batch is not None:
                if not isinstance(batch,str) or not re.fullmatch('[0-9a-f]{32}',batch):
                    raise ValueError('请重新选择批次。')
                if draft_products(db,batch,owner) != set(form['product_ids']):
                    raise ValueError('批次商品与草稿不同，请重新选择。')
            db.execute('INSERT OR REPLACE INTO qc_preferences(account,name,value) VALUES(?,?,?)',
                       (key,purpose,json.dumps(dict(form=form,batch_id=batch))))
        return {'saved':True}
    if action != 'restore_draft':
        raise ValueError('未知草稿操作。')
    from qianchuan_dedicated import PLANS
    # Re-read the authenticated page identity, including the origin check on context exit.
    with session.page('qianchuan', PLANS, owner) as (_, connected):
        if connected != owner:
            raise ValueError('广告主已切换，请重新连接并刷新。')
    catalog = reader.catalog()
    if catalog.get('complete') is not True or session.require_ready('qianchuan') != owner:
        raise ValueError('广告主或在售清单未核实，请重新连接并刷新。')
    with database() as db:
        db.execute('BEGIN')
        row = db.execute('SELECT value FROM qc_preferences WHERE account=? AND name=?',(key,purpose)).fetchone()
        if row is None:
            raise ValueError('当前广告主和用途没有草稿，请重新选择商品。')
        saved = json.loads(row[0])
        products = set(saved['form']['product_ids'])
        if saved['batch_id'] and draft_products(db,saved['batch_id'],owner) != products:
            raise ValueError('原批次商品已变更，请刷新并重新选择。')
        missing = products - {item['id'] for item in catalog['items']}
        if missing:
            raise ValueError(f'草稿有 {len(missing)} 款商品已不在当前在售清单，请重新选择后保存。')
        return saved
