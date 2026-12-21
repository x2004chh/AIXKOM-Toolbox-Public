"""Read the on-sale catalog from the tool's dedicated, logged-in shop page."""
import re
import threading
import time

from doudian_workbench import _catalog_row, _official, _unfiltered_query
from qianchuan_plan_names import product_code
from qianchuan_webview2 import PageTransition


# 改编自 suimi8/douyin-console@4402d76 web/src/lib/querySeq.ts，已获作者授权
class LatestRead:
    """Issue sequence numbers per result pane, across advertiser changes."""
    def __init__(self):
        self._lock = threading.Lock()
        self._sequences = {}

    def begin(self, pane):
        with self._lock:
            sequence = self._sequences.get(pane, 0) + 1
            self._sequences[pane] = sequence
            return sequence

    def finish(self, pane, sequence, accept):
        with self._lock:
            if sequence != self._sequences.get(pane):
                return None
            return {**accept(), 'query_seq': sequence}


_DOM = r"""(action) => {
  if (location.origin !== 'https://fxg.jinritemai.com' || location.pathname.replace(/\/$/,'') !== '/ffa/g/list')
    return {error:'专用抖店页已离开商品管理。请重新登录抖店并选择目标店铺。'};
  const text = el => (el.innerText || el.textContent || '').trim().replace(/\s+/g,' ');
  const visible = el => el.getClientRects().length > 0 && getComputedStyle(el).visibility !== 'hidden';
  const els = (scope, selector) => [...scope.querySelectorAll(selector)].filter(visible);
  const tabs = els(document,'[role="tab"]')
    .filter(el => el.id.endsWith('-tab-onSale') || /^售卖中(?:\s*[（(]?\d+[)）]?)?$/.test(text(el)));
  if (tabs.length !== 1) return {waiting:'未找到「商品管理 → 售卖中」，请检查专用抖店登录状态。'};
  const tab=tabs[0];
  if (action === 'select') {
    if (tab.getAttribute('aria-selected')!=='true') tab.click();
    return {ok:true};
  }
  if (tab.getAttribute('aria-selected')!=='true') return {waiting:'等待切换到售卖中。'};
  let panel=document.getElementById(tab.getAttribute('aria-controls'));
  const buttons = els(document,'button,[role="button"]');
  const named = (root,label) => buttons.filter(el => root.contains(el) && text(el).replace(/\s/g,'')===label);
  const keyword=els(document,'input').filter(el=>/商品名称.*商品ID.*商家编码/.test(el.placeholder || ''));
  let filters=keyword.length===1 ? keyword[0].parentElement : null;
  while (filters && filters!==document.body && !(named(filters,'查询').length===1 && named(filters,'重置').length===1))
    filters=filters.parentElement;
  if (!filters || filters===document.body) return {waiting:'未能识别售卖中列表的查询和重置控件。'};
  if (action==='reset' || action==='query') {
    const button=named(filters,action==='reset'?'重置':'查询')[0];
    if (!button || button.disabled || button.getAttribute('aria-disabled')==='true') return {waiting:'商品查询按钮尚不可用。'};
    button.click(); return {ok:true};
  }
  if (keyword[0].value.trim() || els(filters,'input:not([type=checkbox]):not([type=radio]),select')
      .some(e=>e!==keyword[0] && !['','0','￥','¥'].includes(e.value.trim()))) return {waiting:'商品筛选条件尚未清空。'};
  // Current layouts render the shared goods table and pagination as siblings
  // of an empty tabpanel. Anchor on the goods header and the exact product total.
  if (!panel || !els(panel,'table,[role=table],[role=grid]').length) {
    const tables=els(document,'table,[role=table],[role=grid]').filter(table=>
      els(table,'th,[role=columnheader]').some(h=>text(h)==='商品信息'));
    if(tables.length!==1) return {waiting:'售卖中页尚未显示唯一的商品信息表。'};
    panel=tables[0].parentElement;
    while(panel && panel!==document.body && !els(panel,'li,[class*="total"],[role=status],span')
          .some(e=>/^共\s*[\d,]+\s*件商品$/.test(text(e)))) panel=panel.parentElement;
    if(!panel || panel===document.body) return {waiting:'售卖中商品表旁尚未显示商品总数。'};
  }
  const matches=els(panel,'[class*="total"],[role=status],span,li,div').map(text)
    .map(s=>/^共\s*([\d,]+)\s*件商品$/.exec(s)).filter(Boolean);
  const counts=[...new Set(matches.map(m=>Number(m[1].replaceAll(',',''))))];
  if(counts.length!==1) return {waiting:'未找到唯一的在售商品总数。'};
  const cells=els(panel,'td,[role=cell],[role=gridcell]').filter(el=>!el.querySelector('td,[role=cell],[role=gridcell]'));
  const goods=cells.filter(el=>/(?:^|\s)ID\s*[:：]\s*[1-9]\d{5,19}(?=\s|$)/.test(text(el)));
  const total=counts[0];
  if(total && !goods.length) return {waiting:'等待加载含完整商品 ID 的商品行。'};
  const exact=label=>els(panel,'li,button,a,[role=button]').filter(el=>{
    const names=[el.getAttribute('aria-label'),el.title,el.getAttribute('data-testid')];
    return names.includes(label) || (el.tagName==='LI' && names.includes(label==='下一页'?'right':'left'));
  });
  const pager=label=>{
    const candidates=exact(label),outer=candidates.filter(el=>!candidates.some(parent=>parent!==el && parent.contains(el)));
    if(outer.length>1) throw Error('在售列表有多个分页控件，无法确定当前页。');
    const el=outer[0]; if(!el) return null;
    return {el,enabled:!(el.disabled||el.getAttribute('aria-disabled')==='true'||/disabled/i.test(el.className))};
  };
  const next=pager('下一页'),prev=pager('上一页');
  let scroller=goods[0]?.parentElement;
  while(scroller && scroller!==document.body && !(scroller.scrollHeight>scroller.clientHeight+2 &&
        /auto|scroll/.test(getComputedStyle(scroller).overflowY))) scroller=scroller.parentElement;
  if(scroller===document.body) {
    const root=document.scrollingElement;
    scroller=root && root.scrollHeight>root.clientHeight+2?root:null;
  }
  if (action==='next') {
    if(!next?.enabled) return {error:'在售列表没有可用的下一页。'};
    (next.el.querySelector('button,a') || next.el).click(); return {ok:true};
  }
  if(action==='top' || action==='scroll') {
    if(scroller) scroller.scrollTop=action==='top'?0:scroller.scrollTop+Math.max(1,Math.floor(scroller.clientHeight*.80));
    return {ok:true};
  }
  const codes=goods.map(cell=>[...new Set(els(cell,'span,div').filter(e=>!e.childElementCount)
    .map(text).map(s=>/^(?:商品)?(?:货号|款号)\s*[:：]\s*(\S+)$/.exec(s)?.[1]).filter(Boolean))]);
  return {total,rows:goods.map(text),codes,next:next?.enabled??false,prev:prev?.enabled??false,
    scroll:scroller?Math.round(scroller.scrollTop):0,
    bottom:!scroller || scroller.scrollTop+scroller.clientHeight>=scroller.scrollHeight-2};
}"""


def _sample(page,action='sample'):
    deadline=time.monotonic()+8
    while True:
        url=page.url()
        if not _official(url):
            raise ValueError('专用抖店页需要登录。请打开「登录抖店」并进入目标店铺。')
        read=getattr(page,'evaluate_readonly',page.evaluate) if action=='sample' else page.evaluate
        try:
            result=read(_DOM,action)
        except PageTransition as exc:
            if exc.executed is False and _official(page.url()) and time.monotonic()<deadline:
                time.sleep(.15)
                continue
            raise
        if not isinstance(result,dict):
            raise ValueError('专用抖店页没有返回可读取的商品列表。')
        if result.get('error'):
            raise ValueError(result['error'])
        if not result.get('waiting'):
            return result
        if time.monotonic()>=deadline:
            raise ValueError(result['waiting'])
        time.sleep(.15)


def _stable(page,previous=()):
    deadline=time.monotonic()+10
    last=None
    while time.monotonic()<deadline:
        snap=_sample(page)
        if snap==last and not set(previous).intersection(snap['rows']):
            return snap
        last=snap
        time.sleep(.2)
    raise ValueError('在售列表翻页后未稳定更新。请重读商品，或导入后台导出的在售商品表。')


def read_catalog(page):
    _sample(page,'select')
    _sample(page,'reset')
    _sample(page,'query')
    snapshot=_stable(page)
    if snapshot['prev'] or not _unfiltered_query(page.url()):
        raise ValueError('未能核实在售列表的第一页或查询条件，请重读在售商品。')
    total=snapshot['total']
    result={}
    while True:
        collected={}
        _sample(page,'top')
        last_scroll=-1
        while True:
            snapshot=_stable(page)
            if snapshot['total']!=total or not _unfiltered_query(page.url()):
                raise ValueError('读取期间商品总数或查询条件改变，请重新读取。')
            for index,text in enumerate(snapshot['rows']):
                row=_catalog_row(text)
                if not row or not re.fullmatch(r'[1-9]\d{5,19}',row['id']):
                    raise ValueError('在售商品行的名称或完整商品 ID 无法识别。')
                pid=row['id']
                candidates={code for raw in snapshot['codes'][index] if (code:=product_code(raw))}
                if row.get('product_code'):
                    candidates.add(row['product_code'])
                if len(candidates)==1 and 'product_code_issue' not in row:
                    row['product_code']=next(iter(candidates))
                elif len(candidates)>1:
                    row.pop('product_code',None)
                    row['product_code_issue']='同一商品显示了不同货号，请核对。'
                if pid in result or (pid in collected and collected[pid]!=row):
                    raise ValueError('在售商品重复或信息在翻页时改变，请重新读取。')
                collected[pid]=row
            if snapshot['bottom']:
                break
            if snapshot['scroll']<=last_scroll:
                raise ValueError('在售列表未能加载本页余下的商品，请重新读取。')
            last_scroll=snapshot['scroll']
            _sample(page,'scroll')
        result.update(collected)
        if not snapshot['next']:
            if len(result)!=total:
                raise ValueError(f'在售列表显示 {total} 款，实际只核对到 {len(result)} 款。可重读或导入完整商品表。')
            return {'items':list(result.values()),'total':total,'complete':True,'source':'工具箱专用抖店 · 售卖中'}
        if not collected or len(result)>=total:
            raise ValueError('在售列表的翻页状态和总数不一致，请重新读取。')
        old=snapshot['rows']
        _sample(page,'next')
        _stable(page,old)
