"""Read the merchant's open Chengfang product view through Windows accessibility."""
from __future__ import annotations

import re
import sys
import time
from urllib.parse import parse_qs, urlsplit

from doudian_workbench import DoudianWorkbenchError, _UI, _workbench_handles


HELP = '请在抖店工作台打开「巨量千川 → 乘方 → 商品 → 商品视图」，保持窗口可见。'
ID_TOKEN = r'[1-9][0-9]{5,19}'
DISPLAY_ID = re.compile(r'(?<![\w])(?:商品\s*)?ID\s*[:：]?\s*(' + ID_TOKEN + r')(?![0-9.．…])(?=\s|[|｜,，;；)]|$)', re.I)
PLAN_ID = re.compile(r'计划\s*ID\s*[:：]?\s*(' + ID_TOKEN + r')(?![0-9.．…])(?=\s|[|｜,，;；)]|$)', re.I)
ROW_MARKER = re.compile(r'(?:^|\s|[|｜])(?:商品\s*)?ID\s*[:：]?\s*[0-9]', re.I)
COUNT = re.compile(r'(?<!计划)计划\s*[:：]?\s*(\d+)(?![\d.．…])(?=\s|[>›＞个条|｜,，]|$)')
VIEW_COUNT = re.compile(r'^共\s*([0-9,，]+)\s*(?:个|条)(?:商品)?$')
SHOP_COUNT = re.compile(r'全店\s*([0-9,，]+)\s*件商品')
UNPLACED_COUNT = re.compile(r'([0-9,，]+)\s*件待投放')
CHINA_NUM = str.maketrans({',': '', '，': ''})


def _product_link_id(url):
    try:
        parsed = urlsplit(url)
        host = parsed.hostname or ''
    except ValueError:
        return set()
    if parsed.scheme != 'https' or not any(host == d or host.endswith('.' + d)
                                              for d in ('jinritemai.com', 'douyin.com')):
        return set()
    query = parse_qs(parsed.query)
    ids = list(query.get('product_id', []))
    if re.search(r'/product/(?:item2|detail)/?$', parsed.path):
        ids += query.get('id', [])
    match = re.fullmatch(r'/(?:ecommerce/)?product/(?:detail/)?(' + ID_TOKEN + r')/?', parsed.path)
    if match:
        ids.append(match[1])
    return {pid for pid in ids if re.fullmatch(ID_TOKEN, pid)}


def _row_evidence(text, product_details=(), links=()):
    """Only explicit product ID labels or official product links identify a product."""
    ids = set()
    for value in product_details:
        # A bare full ID is accepted only from the Value/HelpText of the ID node.
        if re.fullmatch(ID_TOKEN, value.strip()):
            ids.add(value.strip())
    for part in (text, *product_details):
        # Don't pick up plan IDs, Douyin IDs or account IDs in the same row.
        cleaned = re.sub(r'(计划|抖音号?|账户|广告主|SKU)\s*ID\s*[:：]?\s*[0-9.．…]+', '', part, flags=re.I)
        cleaned = re.sub(r'((?:商品\s*)?ID\s*[:：]?\s*)[0-9]+\s*(?:\.{2,}|[．…*]+)[0-9]*',
                         '', cleaned, flags=re.I)
        ids.update(DISPLAY_ID.findall(cleaned))
    for url in links:
        ids.update(_product_link_id(url))
    plan_ids = set(PLAN_ID.findall(text))
    counts = {int(v) for v in COUNT.findall(text)}
    pid = ids.pop() if len(ids) == 1 else ''
    count = next(iter(counts)) if len(counts) == 1 else None
    paused = bool(re.search('已暂停|暂停中|计划暂停', text))
    active = '投放中' in text
    ended = bool(re.search('已删除|已结束|已终止|已完成', text))
    waiting = bool(re.search('待投放|未投放|未建计划|暂无计划', text))
    if ended or len(counts) > 1 or count == 0 and (plan_ids or paused or active):
        status, reason = 'review', '该行包含历史状态或计划信息不一致，请核对计划详情'
    elif plan_ids or count is not None and count > 0:
        status = 'matched'
        reason = f'当前商品行列出 {count} 条计划' if count is not None else '当前商品行列出关联计划 ID'
        if paused:
            reason += '，显示已暂停'
        elif active:
            reason += '，显示投放中'
        reason += '，商城资格待核对'
    elif count == 0 and waiting:
        status, reason = 'absent', '当前商品行显示计划 0、待投放，其他账户与历史状态待核对'
    else:
        status, reason = 'review', '商品行未披露足够的计划关系，请核对计划详情'
    coverage = 'unknown'
    if pid and status == 'matched':
        # Product titles may contain 商品卡 or a seller's marketing copy. Only
        # read explicit structured values after the full product ID in the cell.
        anchor = re.search(r'(?<!\w)ID\s*[:：]?\s*'+re.escape(pid)+r'(?!\d)', text,re.I)
        fields = text[anchor.end():] if anchor else ''
        labeled = re.search(r'(?:^|\s)(?:已建商品卡计划数|商品卡计划数)\s*[:：]\s*([0-9]+)(?:\s|$)',fields)
        if labeled and int(labeled[1])>0:
            coverage = 'confirmed'
            reason=reason.replace('商城资格待核对','本行明确列有商品卡计划')
    return {'id':pid,'status':status,'reason':reason,'plan_ids':sorted(plan_ids),'card_coverage':coverage}


def _collect(ui, products):
    page = ui.stable()
    source = page['scope']
    total = page['total']
    read = 0
    found = {}
    warnings = []
    if page['prev'] is True or page['prev'] is None and total != len(page['rows']):
        warnings.append('起始页未确认为第一页')
    while True:
        if page['scope'] != source or page['total'] != total:
            warnings.append('读取期间视图范围或商品数量发生变化')
            break
        batch = page['rows']
        read += len(batch)
        for row in batch:
            pid = row['id']
            if not pid:
                warnings.append('部分商品行只有截断 ID，或缺少可验证的完整商品 ID')
            elif pid in found:
                warnings.append('商品行或分页重复')
                found[pid] = dict(row, status='review', card_coverage='unknown', reason='相同商品 ID 出现多次，请核对计划明细')
            else:
                found[pid] = row
        if not batch and read != total:
            warnings.append('当前页未读取到完整商品行')
            break
        if page['next'] is not True:
            if page['next'] is None and read != total:
                warnings.append('无法识别下一页')
            break
        if read >= total or '商品行或分页重复' in warnings:
            warnings.append('表尾总数与翻页控件不一致')
            break
        try:
            ui.next_page()
            page = ui.stable(previous=page['key'])
        except DoudianWorkbenchError as exc:
            warnings.append(str(exc))
            break
        except (OSError, RuntimeError):
            warnings.append('千川工作台分页读取中断')
            break
    if read != total or len(found) != total:
        warnings.append('读取行数或完整商品 ID 数量与表尾总数不一致')
    complete = not warnings
    items = []
    for product in products:
        pid = product['id']
        evidence = found.get(pid)
        if evidence:
            row = dict(evidence)
        elif complete:
            row = dict(status='absent', plan_ids=[], reason='仅在当前账户、日期和筛选下的商品视图未见，其他范围待核对')
        else:
            row = dict(status='review', plan_ids=[], reason='本次视图未读全，请在千川按完整商品 ID 核对')
        if row['status'] == 'absent' and not complete:
            row.update(status='review', reason='本次视图未读全，请核对该商品各计划状态')
        items.append(dict(row, id=pid, name=product['name']))
    return {'items': items, 'total': len(items), 'filename': '千川工作台商品视图', 'source': '千川工作台商品视图',
            'scope': source, 'complete': complete, 'view_total': total, 'read_count': read,
            'warnings': list(dict.fromkeys(warnings))}


def _official(url):
    try:
        parts = urlsplit(url or '')
        return parts.scheme == 'https' and parts.hostname in {
            'qianchuan.jinritemai.com', 'qianchuan.oceanengine.com', 'www.shoppingads.cn'}
    except ValueError:
        return False


class _ProductView(_UI):
    def _accessible_value(self, node):
        value = self._value(node)
        if value:
            return value
        legacy = self._pattern(node, 'LegacyIAccessible')
        return legacy.CurrentValue if legacy else None

    def _in_product_view(self, doc):
        url = self._accessible_value(doc) or ''
        if not _official(url) or urlsplit(url).path.rstrip('/') != '/overall-prom':
            return False
        tabs = {}
        for el in self._nodes(doc, 'TabItem'):
            name = re.sub(r'^Tab\s+\d+\s+of\s+\d+\s+','',el.CurrentName or '',flags=re.I).strip()
            if name in ('商品', '商品视图'):
                selected = self._pattern(el, 'SelectionItem')
                tabs[name] = bool(selected and selected.CurrentIsSelected)
        return tabs == {'商品': True, '商品视图': True}

    def _document(self):
        for _ in range(4):
            matches = []
            for handle in _workbench_handles():
                root = self.api.ElementFromHandle(handle)
                matches.extend(d for d in self._nodes(root, 'Document') if self._in_product_view(d))
            if len(matches) == 1:
                return matches[0]
            if len(matches) > 1:
                raise DoudianWorkbenchError('存在多个千川商品视图，请保留需要读取的窗口。')
            time.sleep(.25)
        raise DoudianWorkbenchError('未读到千川商品视图的辅助功能页面。' + HELP)

    def _row(self, cell):
        # The full 19-digit product ID is exposed in DataItem.Name even when the
        # visual cell truncates it. The adjacent cell contains the product status.
        text = cell.CurrentName or ''
        sibling = self.api.ControlViewWalker.GetNextSiblingElement(cell)
        if sibling and sibling.CurrentControlType == self.u.UIA_DataItemControlTypeId:
            text += ' ' + (sibling.CurrentName or '')
        result = _row_evidence(text)
        if not result['id']:
            details = []
            for node in [cell, *self._nodes(cell, 'Text')]:
                if ROW_MARKER.search(node.CurrentName or ''):
                    details.extend(v for v in (node.CurrentHelpText, self._accessible_value(node)) if v)
            links = [self._accessible_value(n) or '' for n in self._nodes(cell, 'Hyperlink')]
            result = _row_evidence(text, details, links)
        return result, text

    def _pagers(self):
        # Ant's disabled arrow exposes 上一页/下一页, and enabled arrows expose
        # left/right. Match both arrows and numbered children within the same list.
        # The paginator can be below the viewport and still expose InvokePattern.
        nodes = self._nodes(self.doc, 'ListItem')
        candidates = [n for n in nodes if n.CurrentName in ('上一页', 'left')]
        for candidate in candidates:
            parent = self.api.ControlViewWalker.GetParentElement(candidate)
            members = self._nodes(parent, 'ListItem') if parent else []
            if not any((n.CurrentName or '').isdigit() for n in members):
                continue
            prev = [n for n in members if n.CurrentName in ('上一页', 'left')]
            nxt = [n for n in members if n.CurrentName in ('下一页', 'right')]
            if len(prev) == len(nxt) == 1:
                return prev[0], nxt[0]
        return None, None

    def snapshot(self):
        if not self._in_product_view(self.doc):
            raise DoudianWorkbenchError('千川商品视图已经切换。')
        tables = self._nodes(self.doc, 'Table')
        totals, data_tables = set(), []
        for table in tables:
            cells = self._nodes(table, 'DataItem')
            anchors = []
            for cell in cells:
                name = (cell.CurrentName or '').strip()
                match = VIEW_COUNT.fullmatch(name)
                if match:
                    totals.add(int(match[1].translate(CHINA_NUM)))
                elif ROW_MARKER.search(name):
                    anchors.append(cell)
            if anchors:
                data_tables.append(anchors)
        if len(totals) != 1:
            raise DoudianWorkbenchError('无法取得千川商品视图唯一的表尾总数。')
        total = totals.pop()
        if len(data_tables) != (1 if total else 0):
            raise DoudianWorkbenchError('无法唯一识别千川商品视图的数据表。')
        pairs = [self._row(anchor) for anchor in data_tables[0]] if data_tables else []
        scope = ['千川乘方·商品视图', f'表尾 {total} 个商品']
        query = parse_qs(urlsplit(self._accessible_value(self.doc)).query)
        aid = query.get('aavid', [''])[0]
        scope.append('当前账户 ' + aid if re.fullmatch(ID_TOKEN, aid) else '当前工作台账户')
        read_dates = {}
        search_checked = False
        for edit in self._nodes(self.doc, 'Edit'):
            label, value = edit.CurrentName or '', self._value(edit) or ''
            if label in ('开始日期', '结束日期') and re.fullmatch(r'20[0-9]{2}-[0-9]{2}-[0-9]{2}', value):
                read_dates[label] = value
            if '商品名称/ID' in label:
                search_checked = True
                scope.append('商品搜索 ' + value if value else '商品搜索为空')
        if not search_checked:
            raise DoudianWorkbenchError('商品视图未能确认商品搜索条件。')
        scope.append('日期 ' + read_dates.get('开始日期','待核对') + ' 至 ' + read_dates.get('结束日期','待核对'))
        scope.append('状态及更多筛选按当前页面')
        prev, nxt = self._pagers()
        return {'scope': ' · '.join(scope), 'total': total, 'rows': [r for r, _ in pairs],
                'key': tuple(text for _, text in pairs),
                'prev': bool(prev.CurrentIsEnabled) if prev else None,
                'next': bool(nxt.CurrentIsEnabled) if nxt else None}

    def stable(self, previous=None):
        until, last, error = time.monotonic() + 16, None, ''
        while time.monotonic() < until:
            try:
                page = self.snapshot()
            except (DoudianWorkbenchError, OSError) as exc:
                last, error = None, str(exc)
                time.sleep(.3)
                continue
            if page == last and page['key'] != previous:
                return page
            last = page
            time.sleep(.3)
        raise DoudianWorkbenchError('千川分页未稳定更新。' + error)

    def first_page(self):
        hint = '请在千川商品视图的表尾选择第 1 页，再重新读取。'
        prev, _ = self._pagers()
        if not prev:
            page = self.stable()
            if page['total'] != len(page['rows']):
                raise DoudianWorkbenchError('无法识别千川分页控件。' + hint)
            return
        if not prev.CurrentIsEnabled:
            return
        parent = self.api.ControlViewWalker.GetParentElement(prev)
        first = self._nodes(parent, 'ListItem', '1')
        if len(first) != 1 or not first[0].CurrentIsEnabled:
            raise DoudianWorkbenchError('未找到唯一可用的首页页码。' + hint)
        self._invoke(first[0])
        deadline = time.monotonic() + 12
        while time.monotonic() < deadline:
            prev, _ = self._pagers()
            if prev and not prev.CurrentIsEnabled:
                return
            time.sleep(.3)
        raise DoudianWorkbenchError('未能确认千川已回到第一页。' + hint)

    def next_page(self):
        if not self._in_product_view(self.doc):
            raise DoudianWorkbenchError('千川页面已经切换。')
        _, button = self._pagers()
        if not button or not button.CurrentIsEnabled:
            raise DoudianWorkbenchError('下一页不可用。')
        self._invoke(button)


def read_product_view(shop_products):
    """Only the named pagination control can be invoked. Nothing is published."""
    products = {}
    for product in shop_products:
        pid = str(product.get('id') or '') if isinstance(product, dict) else ''
        if not re.fullmatch(r'[1-9][0-9]*', pid):
            raise DoudianWorkbenchError('在售清单缺少完整的商品 ID。')
        products[pid] = {'id': pid, 'name': str(product.get('name') or pid)}
    if not products:
        raise DoudianWorkbenchError('请先读取本店在售商品。')
    if sys.platform != 'win32':
        raise DoudianWorkbenchError('读取千川工作台需要 Windows。')
    import comtypes
    comtypes.CoInitialize()
    try:
        ui = _ProductView()
        ui.first_page()
        return _collect(ui, products.values())
    except DoudianWorkbenchError:
        raise
    except Exception:
        raise DoudianWorkbenchError('无法读取千川商品视图。' + HELP) from None
    finally:
        comtypes.CoUninitialize()
