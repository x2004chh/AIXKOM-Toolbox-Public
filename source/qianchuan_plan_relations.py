"""Index the current 商品乘方 plan list once, using only rendered workbench controls.

The 2026-11-29 plan view exposed a plan ID, counts such as "1 商品 2 抖音号",
and an adId-scoped drawer with 商品 / 抖音号 tabs. Detail tables must identify
their columns and reconcile with those counts at runtime. Creation logs describe
history and are deliberately excluded from current membership.
"""
from __future__ import annotations

import re
import sys
import time
from urllib.parse import parse_qs, urlsplit

from doudian_workbench import DoudianWorkbenchError, _UI, _workbench_handles, dismiss_detail
from qianchuan_workbench_receipt import OfficialPlanView
from qianchuan_workbench_roi import _LogWindow
from qianchuan_workbench_scan import _ProductView


NUMBER = r'[1-9][0-9]{5,19}'
HANDLE = r'[A-Za-z0-9_.-]{1,64}'
PRODUCT_LABEL = re.compile(rf'(?<![A-Za-z0-9])(?:商品\s*)?ID\s*[:：]\s*({NUMBER})(?=$|[\s,，;；|｜])', re.I)
PLAN_INFO = re.compile(rf'^(.+?)\s+ID\s*[:：]\s*({NUMBER})(?=\s|$)(.*)$', re.I)
ACCOUNT_LABEL = re.compile(rf'(?:抖音号(?:\s*ID)?|(?<![A-Za-z0-9])ID)\s*[:：]\s*(@?{HANDLE})(?=$|[\s,，;；|｜])', re.I)
COUNTS = {'商品':'product_count','抖音号':'account_count'}
PRODUCT_COL = {'商品','商品信息','投放商品','商品名称','商品ID','商品名称/ID'}
ACCOUNT_COL = {'抖音号','抖音号信息','投放抖音号','抖音账号','抖音号名称','抖音号ID','抖音号名称/ID','账号信息','全部投放抖音号'}
PROFILE_ID_COL = {'达人ID','作者ID','AuthorID','作者UID','达人UID'}
OLD = re.compile(r'已移除|已解绑|已删除|历史投放|历史账号|历史商品')
HELP = '请保持「千川乘方 → 商品 → 计划视图」可见。'
PRODUCT_FILTERS = {'请输入商品ID','商品ID','请输入商品名称或ID','请输入商品名称/ID',
                   '输入商品名称/ID后回车搜索','输入商品ID后回车搜索','输入商品名称或ID后回车搜索'}


def _dedup(values):
    return list(dict.fromkeys(values))


def product_snapshot(pid, batch, *, verified, channel):
    return dict(batch,lookup='product_filter',filter_product_ids=[pid],source='workbench_current_plans',
                channel=channel,scope_verified=verified,captured_at=time.time())


def failed_product(pid, owner, scope, info, reason, channel):
    return product_snapshot(pid,dict(advertiser_id=owner,scope=scope,scope_info=info,plans=[],
        read_count=0,total=None,complete=False,warnings=[reason],exact_search_error=reason),verified=False,channel=channel)


def product_snapshot_group(ids, results, owner, scope, info, warnings):
    # A plan may contain several requested products. Preserve its independent observations
    # in product_results; only the index-shaped summary de-duplicates plan IDs.
    plans={plan['plan_id']:plan for child in results.values() for plan in child['plans']}
    complete=sum(r['complete'] and r['scope_verified'] for r in results.values())
    summary=f'{scope} · 按商品 ID 查询 {len(results)}/{len(ids)} 款，完整 {complete} 款'
    reasons=list(warnings)
    if complete<len(ids):
        reasons.append(f'{len(ids)-complete} 款商品的查询范围或结果尚未核实，其他商品按各自的结果判断。')
    return dict(advertiser_id=owner,scope=summary,scope_info=info,lookup='product_filter',
                filter_product_ids=ids,product_results=results,plans=list(plans.values()),read_count=len(plans),
                total=len(plans) if complete==len(ids) else None,complete=complete==len(ids),warnings=_dedup(reasons))


def _column(text):
    return re.sub(r'\s+', '', text or '')


def _metadata(info, status):
    match = PLAN_INFO.fullmatch(info.strip())
    if not match:
        return None
    name, plan_id, tail = match.groups()
    words = (status or '').strip().split()
    state = 'unknown'
    live=set(words) & {'投放中','投放开启'}
    paused=set(words) & {'已暂停','计划暂停','计划已暂停','已关闭','计划已关闭'}
    if set(words) & {'已删除','计划已删除'}:
        state = 'deleted'
    elif set(words) & {'已结束','计划已结束','已完成','投放结束'}:
        state = 'ended'
    elif live and not paused:
        state = 'active'
    elif paused and not live:
        state = 'paused'
    elif not paused and not live and set(words) & {'待投放','未开始','审核中','计划审核中','新建审核中','修改审核中'}:
        state = 'current'
    row = dict(plan_id=plan_id,name=name,status=state,status_text=status or '')
    for label,field in COUNTS.items():
        vals = re.findall(rf'(?<!\S)([0-9]+)\s*{label}(?=\s|$)',tail)
        row[field] = int(vals[0]) if len(vals)==1 else None
    return row


def _product_id(header, cell):
    if header not in PRODUCT_COL or '…' in cell and not PRODUCT_LABEL.search(cell):
        return None
    if header == '商品ID' and re.fullmatch(NUMBER,cell.strip()):
        return cell.strip()
    ids = _dedup(PRODUCT_LABEL.findall(cell))
    return ids[0] if len(ids)==1 else None


def _account(header, cell, author_id=''):
    if header not in ACCOUNT_COL:
        return None
    raw = cell.strip()
    if not raw or '…' in raw and not ACCOUNT_LABEL.search(raw):
        return None
    matches = list(ACCOUNT_LABEL.finditer(raw))
    if len(matches)==1:
        name = raw[:matches[0].start()].strip(' \t|｜,，')
        handle = matches[0][1].lstrip('@')
    elif header in ('抖音号','抖音号ID') and re.fullmatch(HANDLE,raw.lstrip('@')):
        name,handle = '',raw.lstrip('@')
    else:
        return None
    if handle.endswith('.') or not handle.strip('_.-'):
        return None
    return {'id':author_id,'handle':handle,'name':name}


def _parse_table(headers, rows):
    """Only match IDs under their own header in the same data row."""
    headers = [_column(label) for label in headers]
    parsed = []
    for row in rows:
        if len(row)!=len(headers) or not all(isinstance(c,str) for c in row) or any(OLD.search(cell) for cell in row):
            continue
        if row and re.fullmatch(r'共\s*[0-9]+\s*(?:个|件|条)\s*(?:商品|抖音号|记录)?',row[0].strip()):
            continue
        entries = list(zip(headers,row))
        ids = _dedup(pid for head,cell in entries if (pid:=_product_id(head,cell)))
        typed_ids = _dedup(cell.strip() for head,cell in entries
                           if head in PROFILE_ID_COL and re.fullmatch(NUMBER,cell.strip()))
        author_id = typed_ids[0] if len(typed_ids)==1 else ''
        identities = {}
        for head,cell in entries:
            identity = _account(head,cell,author_id)
            if identity:
                identities[identity['handle']] = identity
        # A row with multiple different product identities cannot attribute
        # an account to one product. Preserve no inferred pairing in that case.
        accounts = list(identities.values())
        product = ids[0] if len(ids)==1 else None
        exhaustive = bool(product and len(accounts)==1 and '全部投放抖音号' in headers)
        parsed.append((product,accounts,exhaustive))
    return parsed


def _unknown(plan, message):
    return dict(plan,products=[],accounts=[],relations=[],products_complete=False,
                accounts_complete=False,relations_complete=False,reason=message)


def current_delivery_rows(meta, headers, rows):
    """The 抖音号 roster includes a separate commerce-only row and financial columns."""
    headers=[_column(h) for h in headers]
    if any(headers.count(name)!=1 for name in ('抖音号','操作','在投商品信息')):
        return None
    actors,products={},set()
    pairs=[]
    for row in rows:
        if len(row)!=len(headers):
            return None
        actor,operations,goods=(row[headers.index(name)].strip() for name in ('抖音号','操作','在投商品信息'))
        if re.fullmatch(r'无抖音号[（(]仅含商城流量[）)]',actor) and goods in ('','-','—'):
            continue
        if not actor or OLD.search(actor+' '+goods) or not ('编辑' in operations or '删除' in operations):
            return None
        account=_account('抖音号',actor)
        ids=set(PRODUCT_LABEL.findall(goods))
        if not account or not ids or account['handle'] in actors:
            return None
        actors[account['handle']]=account
        products.update(ids)
        pairs.extend({'product_id':p,'account':account} for p in sorted(ids))
    if (not actors or meta.get('dynamic_products') or meta.get('account_count')!=len(actors)
            or meta.get('product_count')!=len(products)):
        return None
    # With several products, folded lists cannot establish every negative actor/product pair.
    exhaustive=len(products)==1 or len(actors)==1
    return dict(meta,products=sorted(products),accounts=list(actors.values()),relations=pairs,
                products_complete=True,accounts_complete=True,relations_complete=exhaustive,
                reason='计划抖音号表在同一行列出该号和在投商品，已与计划行数量核对。')


def _relations(plan, product_table, account_table):
    result = _unknown(plan,'')
    if not product_table or not account_table:
        result['reason'] = '商品或抖音号当前明细缺失。'
    def parsed(tab):
        if not tab or tab.get('current') is not True:
            return []
        return _parse_table(tab.get('headers',[]),tab.get('rows',[]))
    goods = parsed(product_table)
    authors = parsed(account_table)
    product_ids = _dedup(product for product,_,_ in goods if product)
    by_handle = {}
    ambiguous = set()
    for _,accounts,_ in authors:
        for account in accounts:
            key = account['handle']
            other = by_handle.get(key)
            if other and any(other[k] and account[k] and other[k]!=account[k] for k in ('id','name')):
                ambiguous.add(key)
            by_handle[key] = account
    # An analytical detail tab can be date-limited. Reconcile IDs against the
    # current roster counts in this plan's information cell before treating it as membership.
    p_ok = (product_table is not None and product_table.get('current') is True
            and product_table.get('shape_ok') is True and plan.get('product_count')==len(product_ids)
            and all(pid for pid,_,_ in goods)
            and bool(product_ids) and not plan.get('dynamic_products'))
    a_ok = (account_table is not None and account_table.get('current') is True
            and account_table.get('shape_ok') is True and not ambiguous and plan.get('account_count')==len(by_handle)
            and all(accounts for _,accounts,_ in authors)
            and (bool(by_handle) or account_table.get('empty') is True))
    result.update(products=product_ids if p_ok else [],accounts=list(by_handle.values()) if a_ok else [],
                  products_complete=p_ok,accounts_complete=a_ok)
    if not(p_ok and a_ok):
        result['reason'] = '当前商品或抖音号明细的完整标识、表头或条数未与该计划信息格吻合。'
        return result
    pairs = set()
    proven_for = set()
    if len(product_ids)<=1 or len(by_handle)<=1:
        pairs = {(pid,handle) for pid in product_ids for handle in by_handle}
        result['relations_complete'] = True
    else:
        for pid,accounts,exhaustive in goods+authors:
            if pid not in product_ids:
                continue
            observed = {a['handle'] for a in accounts}
            if not observed or not observed<=by_handle.keys():
                continue
            pairs.update((pid,h) for h in observed)
            if exhaustive:
                proven_for.add(pid)
        result['relations_complete'] = set(product_ids)==proven_for
    result['relations'] = [{'product_id':pid,'account':dict(by_handle[handle])} for pid,handle in sorted(pairs)]
    result['reason'] = ('当前计划明细和行内商品、抖音号数量一致。' if result['relations_complete']
                        else '多款多号计划只采纳同一明细行中的明确配对，剩余对应关系待核对。')
    return result


def _collect(view,*,on_progress=None,expected_product=None):
    plans = {}
    warnings = []
    scope = '千川乘方 · 商品 · 计划视图'
    total = None
    complete = False
    consecutive_unreadable = 0
    owner = ''
    scope_info = {}
    try:
        view.first_page()
        previous = None
        while True:
            page = view.stable_page(previous)
            if total is None:
                total,scope = page['total'],page['scope']
                owner,scope_info = page.get('advertiser_id',''),page.get('scope_info') or {}
                if on_progress:
                    on_progress(0,total)
            if (page['scope']!=scope or page['total']!=total or page.get('advertiser_id','')!=owner
                    or (page.get('scope_info') or {})!=scope_info):
                raise DoudianWorkbenchError('读取期间广告账户、日期、筛选或计划总数改变。')
            page_ids = tuple(row['plan_id'] for row in page['rows'])
            if len(page_ids)!=len(set(page_ids)) or plans.keys() & set(page_ids):
                raise DoudianWorkbenchError('计划重复或分页回到了已读页面。')
            for plan in page['rows']:
                try:
                    detail = view.details(plan)
                except (ValueError,DoudianWorkbenchError,OSError) as exc:
                    detail = _unknown(plan,str(exc))
                if owner and detail.get('advertiser_id')!=owner:
                    raise DoudianWorkbenchError('计划明细与当前广告账户不一致。')
                plans[plan['plan_id']] = detail
                if expected_product and (not detail['products_complete'] or expected_product not in detail['products']):
                    raise DoudianWorkbenchError(f'计划 {plan["plan_id"]} 的明细未确认本次搜索的商品 ID。')
                if on_progress:
                    on_progress(len(plans),total)
                if detail['products_complete'] or detail['accounts_complete']:
                    consecutive_unreadable = 0
                else:
                    consecutive_unreadable += 1
                if consecutive_unreadable >= 3 and len(plans)<total:
                    raise DoudianWorkbenchError(f'连续三条计划均未能识别当前明细，已读 {len(plans)}/{total} 条。'
                                                '剩余计划待核对，可导入包含商品 ID 和抖音号的现有计划明细。')
            check = view.stable_page()
            if check!=page:
                raise DoudianWorkbenchError('读取明细期间当前计划页发生变化。')
            if len(plans)==total and page['next'] is not True:
                complete = True
                break
            if not page_ids or len(plans)>total or page['next'] is not True:
                raise DoudianWorkbenchError('实际读取的计划数量与列表总数未能对齐。')
            previous = page_ids
            view.next_page()
    except (ValueError,DoudianWorkbenchError,OSError) as exc:
        warnings.append(str(exc))
    unresolved = sum(not p['relations_complete'] for p in plans.values())
    if unresolved:
        warnings.append(f'{unresolved} 条计划未能核实完整商品与抖音号对应。')
    return {'plans':list(plans.values()), 'complete':complete,'total':total,'scope':scope,'scope_info':scope_info,
            'advertiser_id':owner,'warnings':warnings,'read_count':len(plans)}


class _RelationView(_UI):
    owner = staticmethod(OfficialPlanView.owner)
    _context = OfficialPlanView._context
    _tabs = _LogWindow._tabs
    _query = _LogWindow._query
    _click_text = _LogWindow._click_text
    _pagers = _ProductView._pagers
    _wait = _LogWindow._wait

    def _document(self):
        doc = OfficialPlanView._document(self)
        for h in _workbench_handles():
            if any(self.api.CompareElements(doc,d) for d in self._nodes(self.api.ElementFromHandle(h),'Document')):
                self.handle=h
                return doc
        raise DoudianWorkbenchError(HELP)

    def _controls(self):
        return {n.CurrentName:self._value(n) for n in self._nodes(self.doc,'Edit')}

    def prepare_scope(self,restore):
        problems=[]
        search=OfficialPlanView._search_field(self)
        if search is None:
            return ['未识别计划名称/ID搜索条件。']
        old=self._value(search)
        if old:
            restore.append(lambda:OfficialPlanView._search(self,search,old))
            if not OfficialPlanView._search(self,search,'') or self._value(search)!='':
                problems.append('未能清空已有计划名称/ID搜索。')
        elif old is None:
            problems.append('原计划名称/ID筛选值无法读取。')
        fields=self._filter_field()
        occupied=[f for f in fields if self._value(f) not in (None,'')]
        if occupied:
            control=self.product_filter()
            if control:
                restore.append(lambda:self.restore_filter(control) is None)
                self.set_product_filter(control,'')
                if control['value'].CurrentValue!='':
                    problems.append('原有商品筛选没有清空。')
            else:
                problems.append('现有商品筛选无法可靠清除并恢复。')
        for kind in ('Edit','ComboBox'):
            for node in self._nodes(self.doc,kind):
                name=node.CurrentName or ''
                if (node.CurrentIsOffscreen or name=='输入计划名称/ID后回车搜索' or name in PRODUCT_FILTERS
                        or re.search('日期|页码|每页',name)):
                    continue
                value=self._value(node)
                if value and value not in ('全部','所有','不限') and not re.match(r'请选择|筛选|全部状态',value):
                    problems.append('现有筛选仍限制计划列表。')
                if kind=='ComboBox':
                    labels=self._names(node,'Text')+[name]
                    if any(x.strip() in ('已暂停','投放中','审核中','未投放','已关闭','已删除','待投放') for x in labels):
                        problems.append('投放状态筛选仍限制计划列表。')
        for name in self._names(self.doc,'Button')+self._names(self.doc,'Text'):
            if re.search(r'更多筛选\s*[（(]?[1-9][0-9]*|已选\s*[1-9][0-9]*\s*(?:个|项)筛选',name):
                problems.append('更多筛选中仍有已应用条件。')
        for label in ('已选筛选条件','当前筛选条件','已选条件'):
            for marker in self._nodes(self.doc,'Text',label):
                region=self.api.ControlViewWalker.GetParentElement(marker)
                if region and not self._nodes(region,'Table') and any(
                        t.strip() and t not in (label,'清空','重置','清空筛选','无','全部')
                        for t in self._names(region,'Text')):
                    problems.append('当前列表仍显示已有筛选条件。')
        return _dedup(problems)

    def _filter_field(self):
        return [n for n in self._nodes(self.doc,'Edit') if n.CurrentName in PRODUCT_FILTERS
                and n.CurrentIsEnabled and not n.CurrentIsOffscreen]

    def product_filter(self):
        """Discover a positively identified product filter with a reversible UI state."""
        if self._context(self.doc)!=self.account:
            return None
        fields=self._filter_field()
        expansion=None
        if not fields:
            more=self._nodes(self.doc,'Button','更多筛选')
            if len(more)!=1:
                return None
            expansion=self._pattern(more[0],'ExpandCollapse')
            if not expansion or expansion.CurrentExpandCollapseState!=0:
                return None
            expansion.Expand()
            time.sleep(.25)
            fields=self._filter_field()
        if len(fields)!=1:
            if expansion:
                expansion.Collapse()
            return None
        field=fields[0]
        value=self._pattern(field,'Value')
        if not value or value.CurrentIsReadOnly or not self._query(self.doc) or self._query(self.doc).get('adId'):
            if expansion:
                expansion.Collapse()
            return None
        button=None
        if '回车' not in field.CurrentName:
            region=field
            for _ in range(4):
                region=self.api.ControlViewWalker.GetParentElement(region)
                if not region or region.CurrentControlType==self.u.UIA_DocumentControlTypeId or self._nodes(region,'Table'):
                    break
                candidates=[b for b in self._nodes(region,'Button') if b.CurrentIsEnabled and not b.CurrentIsOffscreen
                            and b.CurrentName in ('查询','搜索','应用筛选','确定筛选')]
                if len(candidates)==1:
                    button=candidates[0]
                    break
            if not button:
                if expansion:
                    expansion.Collapse()
                return None
        return {'field':field,'value':value,'before':value.CurrentValue or '',
                'button':button,'expansion':expansion,'changed':False}

    def set_product_filter(self,control,product):
        query=self._query(self.doc)
        field=control['field']
        if (query.get('aavid')!=[self.account] or query.get('adId') or field.CurrentName not in PRODUCT_FILTERS):
            raise DoudianWorkbenchError('商品筛选所属计划视图已改变。')
        control['changed']=True
        if control['button'] is None:
            if not OfficialPlanView._search(self,field,product):
                raise DoudianWorkbenchError('未能向已核实的商品筛选提交查询。')
        else:
            control['value'].SetValue(product)
            if control['value'].CurrentValue != product:
                raise DoudianWorkbenchError('商品 ID 筛选未回显完整输入。')
            self._invoke(control['button'])
        self._wait(lambda:self._context(self.doc)==self.account and control['value'].CurrentValue==product,
                   '计划列表未确认商品筛选。')

    def applied_product(self,product):
        # Never use an input's uncommitted value alone to attest an empty result.
        params=parse_qs(urlsplit(self._value(self.doc) or '').query)
        if any(vals==[product] for key,vals in params.items() if key in ('productId','product_id','productIds','product_ids')):
            return True
        for label in ('已选筛选条件','当前筛选条件','已选条件'):
            for marker in self._nodes(self.doc,'Text',label):
                region=self.api.ControlViewWalker.GetParentElement(marker)
                if region and not self._nodes(region,'Table') and any(
                        re.fullmatch(r'商品(?:名称/ID|名称或ID|ID)\s*[:：]\s*'+product,s)
                        for s in self._names(region,'Text')):
                    return True
        return False

    def restore_filter(self,control):
        try:
            if control['changed']:
                self.set_product_filter(control,control['before'])
        finally:
            if control['expansion']:
                control['expansion'].Collapse()

    def _page(self):
        if self._context(self.doc)!=self.account:
            raise DoudianWorkbenchError('计划列表的账户、选中标签或抽屉状态已改变。')
        controls = self._controls()
        term = controls.get('输入计划名称/ID后回车搜索')
        if term is None:
            raise DoudianWorkbenchError('未能确认计划列表的搜索条件。')
        start,end = controls.get('开始日期'),controls.get('结束日期')
        scope_info={'date_start':start or '', 'date_end':end or '', 'plan_search':term}
        scope = (f'千川乘方 · 商品 · 计划视图 · 账户 {self.account} · 日期 {start or "待核对"} 至 {end or "待核对"}'
                 f' · 计划名称/ID搜索 {term or "为空"} · 状态及更多筛选按当前页面')
        rows,total = [],set()
        for t in self._nodes(self.doc,'Table'):
            cells = self._names(t,'DataItem')
            for ix,cell in enumerate(cells):
                if m:=re.fullmatch(r'共\s*([0-9,]+)\s*条计划',(cell or '').strip()):
                    total.add(int(m[1].replace(',','')))
                elif ix+1<len(cells) and (p:=_metadata(cell or '',cells[ix+1])):
                    p['advertiser_id']=self.account
                    if any(re.search(r'全店托管|托管全店|全店商品自动',s or '') for s in cells[ix:ix+5]):
                        p['dynamic_products']=True
                    rows.append(p)
        if len(total)!=1:
            raise DoudianWorkbenchError('未找到唯一的计划列表总数。')
        size = total.pop()
        if not rows and size or len(rows)>size:
            raise DoudianWorkbenchError('当前计划页尚未加载完整。')
        if not rows and not size and not any(s in ('暂无数据','暂无计划','暂无记录') for s in self._names(self.doc,'Text')):
            raise DoudianWorkbenchError('暂时显示零条计划，未取得明确空列表。')
        left,right = self._pagers()
        return {'rows':rows,'total':size,'scope':scope,'advertiser_id':self.account,'scope_info':scope_info,
                'prev':bool(left.CurrentIsEnabled) if left else None,
                'next':bool(right.CurrentIsEnabled) if right else None}

    def stable_page(self,previous=None):
        last,error = None,None
        end=time.monotonic()+12
        while time.monotonic()<end:
            try:
                sample=self._page()
                if sample==last and tuple(p['plan_id'] for p in sample['rows'])!=previous:
                    return sample
                last=sample
            except DoudianWorkbenchError as exc:
                error,last=str(exc),None
            time.sleep(.25)
        raise DoudianWorkbenchError(error or '计划列表分页未能稳定更新。')

    def first_page(self):
        page=self.stable_page()
        if page['prev'] is None:
            if len(page['rows'])!=page['total']:
                raise DoudianWorkbenchError('无法确认当前为完整单页或找到计划列表首页。')
            return
        if page['prev']:
            prev,_=self._pagers()
            parent=self.api.ControlViewWalker.GetParentElement(prev)
            first=self._nodes(parent,'ListItem','1')
            if len(first)!=1:
                raise DoudianWorkbenchError('无法定位计划列表首页页码。')
            self._invoke(first[0])
            self._wait(lambda: self._pagers()[0] and not self._pagers()[0].CurrentIsEnabled,'未能返回计划列表首页。')

    def next_page(self):
        if self._context(self.doc)!=self.account:
            raise DoudianWorkbenchError(HELP)
        _,next_button=self._pagers()
        if not next_button or not next_button.CurrentIsEnabled:
            raise DoudianWorkbenchError('计划列表下一页不可用。')
        self._invoke(next_button)

    def _dialog(self,plan,selected=None):
        query=self._query(self.doc)
        if query.get('aavid')!=[self.account] or query.get('adId')!=[plan]:
            return None
        ds=[]
        for t in self._tabs(self.doc,'日志'):
            tabs=self.api.ControlViewWalker.GetParentElement(t)
            dlg=self.api.ControlViewWalker.GetParentElement(tabs)
            if not dlg or dlg.CurrentAriaRole!='dialog' or not self._nodes(dlg,'Text','ID：'+plan):
                continue
            if selected:
                match=self._tabs(tabs,selected)
                if len(match)!=1:
                    continue
                sel=self._pattern(match[0],'SelectionItem')
                if not sel or not sel.CurrentIsSelected:
                    continue
            ds.append(dlg)
        return ds[0] if len(ds)==1 else None

    def _show(self,plan,label):
        dlg=self._dialog(plan)
        if not dlg:
            raise DoudianWorkbenchError('找不到同账户、同计划的明细抽屉。')
        targets=self._tabs(dlg,label)
        if len(targets)!=1 or not targets[0].CurrentIsEnabled:
            raise DoudianWorkbenchError('无法定位计划明细中的「'+label+'」。')
        if not self._dialog(plan,label):
            legacy=self._pattern(targets[0],'LegacyIAccessible')
            if legacy and legacy.CurrentDefaultAction=='点击':
                legacy.DoDefaultAction()
            else:
                self._click_text(targets[0])
        return self._wait(lambda:self._dialog(plan,label),'未能核实计划明细选中的「'+label+'」。')

    def _table(self,dlg,label):
        names=self._names(dlg,'Header')
        if '操作时间' in names or '操作内容' in names:
            return None
        acceptable = PRODUCT_COL if label=='商品' else ACCOUNT_COL
        if not any(_column(h) in acceptable for h in names):
            return None
        data=[]
        for table in self._nodes(dlg,'Table'):
            values=self._names(table,'DataItem')
            if not values:
                continue
            if data or len(values)%len(names):
                return None
            data=[values[i:i+len(names)] for i in range(0,len(values),len(names))]
        words=self._names(dlg,'Text')
        empty=any(s in ('暂无数据','暂无商品','暂无抖音号','暂无记录') for s in words)
        # On some versions these tabs may show a date-filtered performance
        # report. Equal counts alone cannot turn a historical report into a roster.
        roster = ({'计划商品','当前投放商品','已添加商品','商品管理','管理商品','投放商品'}
                  if label=='商品' else {'计划抖音号','当前投放抖音号','已选抖音号','已添加抖音号','管理抖音号','投放抖音号'})
        direct = bool(roster.intersection(words + names))
        financial = any(re.search(r'消耗|成交|展现|点击|转化|GMV|ROI',s,re.I) for s in names)
        dates = [field for field in self._nodes(dlg,'Edit') if re.search(r'日期|时间',field.CurrentName or '')]
        current = direct or (not financial and not dates)
        return {'headers':names, 'rows':data, 'empty':empty,'shape_ok':bool(data) or empty,'current':current}

    def _detail_table(self,plan,label):
        dlg=self._show(plan,label)
        previous=None
        end=time.monotonic()+3
        while time.monotonic()<end:
            current=self._table(dlg,label)
            if current and current==previous and self._dialog(plan,label):
                return current
            previous=current
            time.sleep(.2)
        return None

    def _close(self,plan):
        dialog=self._dialog(plan)
        if not dialog:
            raise DoudianWorkbenchError('计划详情已切换，请重新读取。')
        dismiss_detail(self,self.handle,dialog)
        self._wait(lambda:self._context(self.doc)==self.account,'计划详情未关闭。')

    def details(self,meta):
        plan=meta['plan_id']
        if self._context(self.doc)!=self.account:
            raise DoudianWorkbenchError(HELP)
        labels=self._nodes(self.doc,'Text','ID：'+plan)
        if len(labels)!=1:
            raise DoudianWorkbenchError('当前列表未能唯一定位完整计划 ID。')
        cell=self.api.ControlViewWalker.GetParentElement(labels[0])
        if not cell or cell.CurrentControlType!=self.u.UIA_DataItemControlTypeId:
            raise DoudianWorkbenchError('该 ID 不在计划信息格。')
        row=self.api.ControlViewWalker.GetParentElement(cell)
        link=self._nodes(row,'Text','日志')
        if len(link)!=1 or not self._nodes(row,'Text','综合营销ROI目标'):
            raise DoudianWorkbenchError('无法确认当前计划行的只读详情入口。')
        self._click_text(link[0])
        self._wait(lambda:self._dialog(plan,'日志'),'计划详情没有显示所选完整计划 ID。')
        try:
            products=self._detail_table(plan,'商品')
            accounts=self._detail_table(plan,'抖音号')
            return _relations(meta,products,accounts)
        finally:
            self._close(plan)


def _lookup(view,product_ids):
    ids=_dedup(str(p) for p in (product_ids or []))
    if any(not re.fullmatch(NUMBER,p) for p in ids):
        raise ValueError('商品查询只接受完整数字商品 ID。')
    control=view.product_filter() if 0<len(ids)<=3 else None
    if control is None:
        return dict(_collect(view),lookup='plan_index')
    indexed={}
    scopes=[]
    owner=None
    scope_info=None
    warnings=[]
    usable=True
    scope_changed=False
    try:
        for pid in ids:
            view.set_product_filter(control,pid)
            if not view.applied_product(pid):
                usable=False
                break
            subset=_collect(view)
            if owner is None:
                owner,scope_info=subset['advertiser_id'],subset['scope_info']
            elif subset['advertiser_id']!=owner or subset['scope_info']!=scope_info:
                scope_changed=True
                break
            if (not subset['complete'] or not view.applied_product(pid) or
                    any(p['products_complete'] and pid not in p['products'] for p in subset['plans'])):
                usable=False
                break
            for p in subset['plans']:
                if p['plan_id'] in indexed and indexed[p['plan_id']]!=p:
                    usable=False
                    break
                indexed[p['plan_id']]=p
            if not usable:
                break
            scopes.append(subset['scope'])
            warnings.extend(subset['warnings'])
    except (OSError,ValueError,DoudianWorkbenchError):
        usable=False
    finally:
        try:
            view.restore_filter(control)
        except Exception as exc:
            raise DoudianWorkbenchError('商品筛选使用后未能恢复原条件，请先核对当前计划列表的筛选。') from exc
    if scope_changed:
        return {'plans':[],'complete':False,'total':None,'read_count':0,'scope':'商品筛选期间账户或日期改变',
                'warnings':['请重新读取同一广告账户、同一日期范围的商品计划。'],
                'lookup':'product_filter','filter_product_ids':ids,'advertiser_id':'','scope_info':{}}
    if not usable:
        return dict(_collect(view),lookup='plan_index')
    scope='；'.join(_dedup(scopes))+' · 已确认应用商品ID筛选 '+'、'.join(ids)
    return {'plans':list(indexed.values()),'total':len(indexed),'read_count':len(indexed),'scope':scope,
            'advertiser_id':owner,'scope_info':scope_info,
            'complete':True,'warnings':_dedup(warnings),'lookup':'product_filter','filter_product_ids':ids}


def _scoped_lookup(view,product_ids):
    restore=[]
    problems=[]
    try:
        problems=view.prepare_scope(restore)
        result=_lookup(view,product_ids)
    finally:
        for operation in reversed(restore):
            try:
                if not operation():
                    problems.append('计划列表原筛选未能恢复。')
            except Exception:
                problems.append('计划列表原筛选未能恢复。')
    if problems:
        result['complete']=False
        result['warnings']=_dedup(problems+result['warnings'])
        result['scope']+=' · 有未解除或未确认的筛选条件'
    info=result.get('scope_info') or {}
    dates=[info.get(k) for k in ('date_start','date_end')]
    result['scope_verified']=(not problems and info.get('plan_search')=='' and
                              all(isinstance(d,str) and re.fullmatch(r'20[0-9]{2}-[0-9]{2}-[0-9]{2}',d) for d in dates)
                              and dates[0]<=dates[1])
    result['source']='workbench_current_plans'
    result['captured_at']=time.time()
    return result


def read_plan_relations(account_selectors=None,product_ids=None):
    """Use an attested product filter for up to three IDs, else enumerate plans once.

    Account selectors are applied by the caller to the full, proven relations.
    Keeping all co-owners here preserves multi-account ambiguity.
    """
    if sys.platform!='win32':
        raise DoudianWorkbenchError('读取千川工作台计划关系需要 Windows。')
    import comtypes
    comtypes.CoInitialize()
    try:
        return _scoped_lookup(_RelationView(),product_ids)
    finally:
        comtypes.CoUninitialize()
