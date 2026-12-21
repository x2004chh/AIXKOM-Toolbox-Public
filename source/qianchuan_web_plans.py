"""Read Chengfang's rendered merchant tables in the toolbox's own authenticated page."""
import re
import time
import uuid
from urllib.parse import urlsplit, parse_qs

from doudian_workbench import DoudianWorkbenchError as PageError
from qianchuan_plan_relations import _collect as collect_plans, _metadata, _relations, current_delivery_rows, NUMBER
from qianchuan_workbench_scan import _collect as collect_goods, _row_evidence
from qianchuan_webview2 import PageTransition, SessionError
from qianchuan_web_plan_filter import FILTER_DOM


TABLES_JS = r"""
  const cellSel='th,td,[role="columnheader"],[role="cell"],[role="gridcell"]';
  const rowSel='tr,[role="row"]', tableSel='table,[role="table"],[role="grid"]';
  const tables=(root)=>{
    const raw=all(root,tableSel);
    const owner=t=>t?.closest('.ant-table,.arco-table,.aurora-qc-table-container,.main-vmok-plugin-table__container')||t;
    const roots=unique(raw.map(owner));
    return roots.map(region=>{
      const rr=all(region,rowSel).filter(r=>owner(r.closest(tableSel))===region);
      const cells=r=>all(r,cellSel).filter(c=>c.closest(rowSel)===r);
      const hs=rr.map(cells).filter(cs=>cs.some(c=>c.matches('th,[role="columnheader"]')) &&
        !cs.some(c=>/^共\s*[\d,，]+\s*(?:个|条|件)/.test(text(c))));
      const data=rr.map(r=>({r,c:cells(r)})).filter(o=>o.c.length && o.c.every(c=>!c.matches('th,[role="columnheader"]')));
      return {region,headers:hs.length===1?hs[0].map(text):[],rows:data};
    });
  };
"""


# Dispatch is limited to read-only tabs, the exact plan's log drawer, and table pagination.
DOM = r"""a => {
  const clean = x => String(x || '').replace(/\s+/g,' ').trim();
  const text = el => clean(el && el.innerText);
  const name = el => clean(el && (el.getAttribute('aria-label') || el.innerText || el.getAttribute('title')));
  const visible = el => !!el.getClientRects().length && !el.closest('[hidden],[aria-hidden="true"]') &&
                        getComputedStyle(el).visibility !== 'hidden';
  const all = (root,sel) => Array.from(root.querySelectorAll(sel)).filter(visible);
  const one = items => items.length===1 ? items[0] : null;
  const unique = items => [...new Set(items)];
  const off = el => !el || el.disabled || el.getAttribute('aria-disabled')==='true' ||
                    !!el.closest('[disabled],.ant-pagination-disabled,[aria-disabled="true"]');
  const click = el => {
    if (off(el)) return {error:'官方页面的只读入口无法唯一识别或暂不可用。'};
    el.click(); return {done:true};
  };
  const current = new URL(location.href), q=current.searchParams;
  const state=new URLSearchParams(current.hash.slice(2));
  const knownView=!current.hash || a.lookup && current.hash.startsWith('#?') &&
    state.getAll('overallPromViewTab').length===1 && ['plan','product'].includes(state.get('overallPromViewTab')) &&
    ![...state.keys()].some(k=>/^(aavid|advertiser_?id|ad_?id|plan_?id|promotion_?id)$/i.test(k));
  if (current.origin!=='https://qianchuan.jinritemai.com' || current.pathname.replace(/\/$/,'')!=='/overall-prom' ||
      !knownView || q.getAll('aavid').length!==1 || q.get('aavid')!==a.owner)
    return {error:'当前官方页的广告账户或投放管理地址与预期不一致。'};
  if(a.lookup){
    const alerts=all(document,'[role=alert],[role=alertdialog],.ovui-message--error,.aurora-qc-message-notice-error,.oc-msg-error')
      .filter(e=>!e.closest('table,[role=table],[role=grid]')).map(text);
    if(all(document,'input[type=password],input[autocomplete=one-time-code]').length ||
       alerts.some(s=>/^(?:登录已过期|登录已失效|请重新登录)(?:[，。！! ]|$)/.test(s)))
      return {session_error:'login_required',error:'计划视图要求重新登录。'};
    const problem=alerts.find(s=>/^(?:(?:千川|服务器)?(?:网络异常|网络错误|服务繁忙|系统繁忙|请求过于频繁|请求频繁|访问过于频繁|当前(?:账[号户])?无权限))(?:[，。！!：: ]|$)/.test(s));
    if(problem)return {session_error:'plan_service_error',error:'千川计划列表提示：'+problem.slice(0,100)};
  }
  const layers=all(document,'[role="dialog"],dialog[open]');
  const ad=q.getAll('adId');
  const tabs=(root,label) => all(root,'[role="tab"]').filter(e=>name(e)===label);
  const active=el=>el && el.getAttribute('aria-selected')==='true';
  const master=(wanted,peer)=>one(tabs(document,wanted).filter(e=>{
    const group=e.closest('[role="tablist"]');
    return group && !group.closest('[role="dialog"],dialog') && tabs(group,peer).length===1;
  }));
  const top=master('商品','直播'), mode=master(a.mode,a.mode==='商品视图'?'计划视图':'商品视图');
  if (a.op==='select' && !layers.length && !ad.length) {
    if (!active(top)) return click(top);
    if (!active(mode)) return click(mode);
    if(a.lookup && a.mode==='计划视图' && !all(document,'input').some(e=>/计划名称(?:或|\/)ID/.test(e.placeholder||e.getAttribute('aria-label')||''))){
      const options=all(document,'label,button,[role="radio"],[role="tab"],span,div').filter(e=>
        !e.closest('table,[role="table"],[role="dialog"]') && text(e)==='商品自选' &&
        !Array.from(e.children).some(c=>text(c)==='商品自选'));
      const self=one(options);
      let parent=self?.parentElement;
      for(let depth=0; parent && depth<5;depth++,parent=parent.parentElement){
        if(text(parent).replace(/\s/g,'')==='商品自选全店托管')return click(self);
      }
    }
    return {selected:true};
  }
  if (!active(top) || !active(mode)) return {error:'尚未进入乘方的商品及所需视图。'};
""" + TABLES_JS + r"""
  const leaf=(root,sel,fn)=>all(root,sel).filter(n=>fn(n) && !Array.from(n.children).some(c=>visible(c)&&fn(c)));
  const empty=(root)=>leaf(root,'span,div,td,p',e=>/^(暂无数据|暂无计划|暂无商品|暂无抖音号|暂无记录)$/.test(text(e))).length>0;
  const pageControls=root=>{
    const groups=all(root,'.ant-pagination,.arco-pagination,nav[aria-label],ul,[role="navigation"]')
      .map(g=>{
        const arrows=(cls,labels)=>all(g,cls).concat(all(g,'li,button,a,[role="button"]').filter(e=>
          labels.includes(clean(e.getAttribute('title'))) || labels.includes(clean(e.getAttribute('aria-label')))));
        const minimal=nodes=>one(unique(nodes).filter(e=>!unique(nodes).some(n=>e!==n && n.contains(e))));
        return {g,prev:minimal(arrows('.ant-pagination-prev,.arco-pagination-item-previous',['上一页','Previous Page'])),
                next:minimal(arrows('.ant-pagination-next,.arco-pagination-item-next',['下一页','Next Page']))};
      }).filter(p=>p.prev && p.next);
    return one(groups.filter(p=>!groups.some(o=>o!==p && p.g.contains(o.g))));
  };
  const pager=p=>({prev:p ? !off(p.prev):null,next:p ? !off(p.next):null});
  const pageStep=(root,op)=>{
    const p=pageControls(root);
    if (!p) return {error:'无法唯一识别当前列表的分页控件。'};
    if (op==='next') return click(p.next);
    if (off(p.prev)) return {done:true};
    const first=one(all(p.g,'li,[role="listitem"],button').filter(e=>text(e)==='1' &&
      !Array.from(e.children).some(c=>c.matches('button') && text(c)==='1')));
    return click(first);
  };
  if (['detail','detail_tab','detail_next','close'].includes(a.op)) {
    const layer=one(layers);
    const expected='ID:'+a.plan;
    const identified=layer && ad.length===1 && ad[0]===a.plan && tabs(layer,'日志').length===1 &&
      leaf(layer,'span,div,p',e=>text(e).replace(/\s/g,'').replace('：',':')===expected).length>0;
    if (!identified) return {error:'官方明细没有回显同一广告账户和完整计划 ID。'};
    if (a.op==='close') {
      const candidates=all(layer,'button,[role="button"]').filter(e=>/^(关闭|Close)$/i.test(name(e)) ||
                     e.matches('.ant-drawer-close,.arco-drawer-close-icon,.aurora-qc-drawer-close') ||
                     !!e.querySelector('iconpark-icon[name="oc-icon-close"]'));
      if(candidates.length || !a.lookup)return click(one(candidates));
      const frame=layer.getBoundingClientRect();
      const corner=all(layer,'button,[role="button"]').filter(e=>{
        const r=e.getBoundingClientRect();
        return !name(e) && !e.closest('form') && !e.hasAttribute('aria-checked') && e.querySelector('svg') &&
          Math.abs(r.right-frame.left)<=2 && r.top-frame.top>=4 && r.top-frame.top<=50 &&
          r.width>=15 && r.width<=56 && Math.abs(r.height-r.width)<=2;
      });
      return click(one(corner));
    }
    if (!['商品','抖音号'].includes(a.label)) return {error:'未知明细标签。'};
    const chosen=one(tabs(layer,a.label));
    if (a.op==='detail_tab') return active(chosen)?{selected:true}:click(chosen);
    if (!active(chosen)) return {error:'明细标签未确认。'};
    const panel=chosen.getAttribute('aria-controls');
    let region=panel?document.getElementById(panel):layer;
    if (!region || !layer.contains(region) || !visible(region)) return {error:'明细面板尚未加载。'};
    const isGoods=a.label==='商品';
    const accepted=isGoods?['商品','商品信息','投放商品','商品名称','商品ID','商品名称/ID']:
      ['抖音号','抖音号信息','投放抖音号','抖音账号','抖音号名称','抖音号ID','抖音号名称/ID','账号信息','全部投放抖音号'];
    const matching=t=>t.headers.some(h=>accepted.includes(h.replace(/\s/g,'')));
    let candidates=tables(region).filter(matching);
    if(!candidates.length && a.lookup && region!==layer && !text(region) && !all(region,tableSel).length){
      // The official drawer mounts its current table beside an empty ARIA panel.
      candidates=tables(layer).filter(t=>t.region.matches('.main-vmok-plugin-table__container') &&
        !t.region.closest('[role=tabpanel]') && matching(t) && (isGoods ||
        ['抖音号','操作','在投商品信息'].every(h=>t.headers.includes(h))));
      if(candidates.length===1)region=candidates[0].region.closest('.main-vmok-plugin-oc-table-wrapper')||candidates[0].region;
    }
    const table=one(candidates);
    if (!table) return {error:'商品或抖音号明细缺少可唯一识别的表头。'};
    if (a.op==='detail_next') return pageStep(region,'next');
    const hist=table.headers.some(h=>/操作时间|操作内容/.test(h));
    const direct=isGoods?['计划商品','当前投放商品','已添加商品','商品管理','管理商品','投放商品']:
                         ['计划抖音号','当前投放抖音号','已选抖音号','已添加抖音号','管理抖音号','投放抖音号'];
    const roster=leaf(region,'h1,h2,h3,h4,th,span,div',e=>direct.includes(text(e))).length>0;
    const measures=table.headers.some(h=>/消耗|成交|展现|点击|转化|GMV|ROI/i.test(h));
    const dated=all(region,'input').some(e=>/日期|时间/.test(e.placeholder+' '+name(e)));
    const rows=table.rows.filter(o=>!o.c.some(c=>/^共\s*[\d,，]+\s*(?:个抖音号|件商品|条记录)$/.test(text(c))) &&
      !o.c.every(c=>/^(暂无数据|暂无商品|暂无抖音号|暂无记录)$/.test(text(c))));
    const vals=rows.map(o=>o.c.map(c=>text(c)));
    const shape=vals.every(r=>r.length===table.headers.length);
    const delivery=!isGoods && ['抖音号','操作','在投商品信息'].every(h=>table.headers.includes(h));
    return {headers:table.headers,rows:vals,empty:empty(region),shape_ok:shape && (!!rows.length||empty(region)),
            current:!hist && (roster || delivery || !measures && !dated),...pager(pageControls(region))};
  }
  if (layers.length || ad.length || [...q.keys()].some(k=>/^(ad_id|planid|plan_id|promotion_id)$/i.test(k)))
    return {error:'专用页面仍停留在明细，无法确认普通列表。请重新读取本次查询。'};
  const plans=a.mode==='计划视图';
  const info=plans?['计划信息','计划名称','计划名称/ID','计划']:['商品信息','商品','商品名称/ID'];
  const status=plans?['计划状态','投放状态','状态']:['商品状态','投放状态'];
  const table=one(tables(document).filter(t=>t.headers.some(h=>info.includes(h)) && t.headers.some(h=>status.includes(h))));
  if (!table) return {list_pending:true,error:'未找到同时列出信息与状态的官方列表，请确认已进入商品乘方。'};
  if(a.op!=='filter' && a.op!=='result_scope' && !(a.op==='set_filter' && a.require_idle) &&
     (table.region.closest('[aria-busy=true]') || all(table.region.parentElement,'.ant-spin-spinning,[aria-busy=true]').length))
    return {list_pending:true,error:'官方列表正在加载。'};
""" + FILTER_DOM + r"""
  if (a.op==='first'||a.op==='next') return pageStep(document,a.op);
  const ii=table.headers.findIndex(h=>info.includes(h)), si=table.headers.findIndex(h=>status.includes(h));
  const totalPattern=plans?/^共\s*([\d,，]+)\s*条计划$/:/^共\s*([\d,，]+)\s*(?:个|条)(?:商品)?$/;
  const totals=unique(leaf(document,'li,td,span,div',e=>totalPattern.test(text(e))).map(e=>Number(text(e).match(totalPattern)[1].replace(/[,，]/g,''))));
  const scopeOnly=a.op==='result_scope';
  if(!scopeOnly && totals.length!==1) return {list_pending:true,error:'未能确认当前列表唯一的表尾总数。'};
  const data=scopeOnly?[]:table.rows.filter(o=>!o.c.some(c=>totalPattern.test(text(c))) &&
    !o.c.every(c=>/^(暂无数据|暂无计划|暂无商品|暂无记录)$/.test(text(c))));
  if(data.some(o=>o.c.length!==table.headers.length)) return {list_pending:true,error:'表头与数据行列数不一致。'};
  if (a.op==='open') {
    const found=one(data.filter(o=>{
      const matches=[...text(o.c[ii]).matchAll(/(?:^|\s)ID\s*[:：]\s*([1-9]\d{5,19})(?=\s|$)/ig)];
      return matches.length===1 && matches[0][1]===a.plan;
    }));
    if(!plans || !found) return {error:'未能在计划信息列按完整 ID 唯一定位计划。'};
    if(a.lookup){
      const roster=one(leaf(found.c[ii],'button,a,span,div,[role="button"]',e=>text(e)==='抖音号'));
      if(roster)return click(roster);
    }
    const log=one(leaf(found.r,'button,a,span,div,[role="button"]',e=>text(e)==='日志'));
    return click(log);
  }
  if (a.op!=='page' && !scopeOnly) return {error:'无效的只读页面操作。'};
  const rows=data.map(({c})=>{
    const cell=c[ii];
    const details=leaf(cell,'span,div,p,a',e=>/^(?:商品\s*)?ID\s*[:：]?\s*\d/.test(text(e)))
      .flatMap(el=>[el.title,el.getAttribute('aria-label')]).filter(Boolean);
    return {info:text(cell),status:text(c[si]),dynamic:c.some(el=>/全店托管|托管全店|全店商品自动/.test(text(el))),
            details,links:all(cell,'a[href]').map(e=>e.href)};
  });
  const fields=all(document,'input'), label=e=>clean(e.getAttribute('aria-label') || e.placeholder || e.title);
  const term=one(fields.filter(e=>plans?/计划名称(?:或|\/)ID/.test(label(e)):/商品名称(?:或|\/)ID/.test(label(e))));
  const date=keyword=>{const e=one(fields.filter(n=>label(n)===keyword));return e?e.value:'';};
  const problems=[];
  const targeted=!!a.target && productApplied(a.target);
  const alternate=searchMode==='商品' && pf && (targeted || !pf.value);
  if ((!term && !alternate) || (term && term.value)) problems.push('已有搜索条件或搜索框无法识别');
  const known=e=>e===term || targeted && e===pf || /日期|每页|跳至|页码/.test(label(e));
  if(fields.some(e=>!e.closest('td,th,[role="row"]') && !known(e) && e.value &&
    !['checkbox','radio','hidden'].includes(e.type))) problems.push('列表仍有其他筛选值');
  const placeholders=leaf(document,'span,div,button',e=>/^(?:请?筛选投放状态|全部状态|全部投放状态|请?筛选计划状态|请选择投放状态)$/.test(text(e)));
  if(!placeholders.length) problems.push('未确认投放状态为全部');
  const more=leaf(document,'span,div,button',e=>/^更多筛选$/.test(text(e)));
  if(!more.length || leaf(document,'span,div,button',e=>/^(?:更多筛选\s*[(（]?[1-9]|已选\s*[1-9]\d*\s*[个项]筛选|当前筛选条件|已选筛选条件)/.test(text(e)) && text(e).length<100).length)
    problems.push('更多筛选的范围尚未核实');
  if([...q.keys()].some(k=>/^(?:product_?ids?|status|filter|search|searchValue|keyword|planName|marketingGoal)$/i.test(k) &&
       q.get(k) && !(targeted && productKeys.includes(k))))
    problems.push('列表地址仍带有限制范围的条件');
  if(a.target && !targeted)problems.push('尚未确认商品 ID 筛选已应用');
  if([['adStatusFilterType','0'],['costStatus','-1'],['customFilterType','-1']].some(([k,v])=>
     state.has(k) && (state.getAll(k).length!==1 || state.get(k)!==v)) ||
    [...state.keys()].some(k=>/^(status|keyword|search|searchValue|filter|product_?ids?)$/i.test(k) && state.get(k) &&
      !(targeted && (k==='searchValue' || productKeys.includes(k)))))
    problems.push('页面保存了限制范围的筛选条件');
  const scope={date_start:date('开始日期'),date_end:date('结束日期'),plan_search:term?term.value:alternate?'':null,
               filters:problems};
  const observed=window[marker];
  if(scopeOnly)return {bound:!!(targeted&&searchMode==='商品'&&officialReceipt(a.target)&&
    observed?.pid===a.target&&observed?.owner===a.owner&&observed?.token===a.token),scope,busy:scopedBusy(table.region)};
  // The official zero page keeps its normal headers and renders a summary row ("共0条计划").
  // It has no additional empty-state label. Only the selected, freshly loaded result may use this proof.
  const zero=targeted && searchMode==='商品' && officialReceipt(a.target) && !rows.length && totals[0]===0 && observed?.owner===a.owner &&
    observed?.pid===a.target && observed?.settled && performance.now()-observed.settledAt>=200 &&
    leaf(table.region,'td,span,div',e=>/^共\s*0\s*条计划$/.test(text(e))).length>0;
  return {rows,total:totals[0],scope,empty:empty(table.region) || !!zero,...pager(pageControls(document))};
}"""


def _owner(address,lookup=False):
    try:
        url=urlsplit(address or '')
        ids=parse_qs(url.query,keep_blank_values=True).get('aavid',[])
        state=parse_qs(url.fragment[1:],keep_blank_values=True)
        known_view=(not url.fragment or lookup and url.fragment.startswith('?') and
                    state.get('overallPromViewTab') in (['product'],['plan']) and
                    not any(re.fullmatch('aavid|advertiser_?id|ad_?id|plan_?id|promotion_?id',key,re.I) for key in state))
        if ((url.scheme,url.netloc,url.path.rstrip('/'))==('https','qianchuan.jinritemai.com','/overall-prom')
                and known_view and len(ids)==1 and re.fullmatch(NUMBER,ids[0])):
            return ids[0]
    except ValueError:
        pass
    raise PageError('请在专用浏览器中完成千川登录，选择广告账户后进入商品乘方。')


class _PendingPlanList(PageError):
    """The list has not rendered a usable first page, row count or pagination."""


class _View:
    def __init__(self,page,mode,expected,*,lookup=False):
        self.page=page
        self.lookup=lookup
        self.account=_owner(page.url(),lookup)
        self.mode=mode
        self.target=''
        if expected and self.account!=expected:
            raise PageError('专用浏览器中的广告账户与预期不一致。')

    def call(self,op,**kw):
        args=dict(op=op,owner=self.account,mode=self.mode,target=self.target,lookup=self.lookup,**kw)
        deadline=time.monotonic()+3
        while True:
            if _owner(self.page.url(),self.lookup)!=self.account:
                raise PageError('读取期间广告账户已经改变。')
            try:
                raw=self.page.evaluate(DOM,args)
                break
            except PageTransition as exc:
                # A negative acknowledgement means the renderer never ran the operation. Pure
                # observations can also be repeated after an indeterminate navigation response.
                if time.monotonic()>=deadline or (exc.executed is not False and op not in ('page','detail','filter','filter_option','result_scope')):
                    raise
                time.sleep(.12)
        if not isinstance(raw,dict):
            raise PageError('专用浏览器未返回可识别的官方控件。')
        if raw.get('error'):
            if raw.get('session_error'):
                raise SessionError(raw['error'],code=raw['session_error'],kind='qianchuan')
            if raw.get('list_pending') and self.mode=='计划视图':
                raise _PendingPlanList(raw['error'])
            raise PageError(raw['error'])
        return raw

    def wait(self,fn,*,previous=None,key=None,timeout=4,stable=True):
        end=time.monotonic()+timeout
        last=None
        error=None
        while True:
            try:
                cur=fn()
                if cur and (not stable or cur==last) and (previous is None or key(cur)!=previous):
                    return cur
                last=cur
                error=None
            except PageError as exc:
                error,last=exc,None
            if time.monotonic()>=end:
                if error is not None:
                    raise error
                raise PageError('官方页面没有稳定回显本次读取的列表或分页。')
            time.sleep(.12)

    def select(self):
        # Repeat only bounded, read-only tab selection while the two tab groups mount.
        self.wait(lambda:self.call('select').get('selected'),stable=False,timeout=12)

    def _page(self):
        raw=self.call('page')
        plans=self.mode=='计划视图'
        info=raw['scope']
        scope=f'千川乘方 · 商品 · {self.mode} · 广告账户 {self.account} · 日期 {info["date_start"] or "待核对"} 至 {info["date_end"] or "待核对"}'
        scope+=' · '+'、'.join(info['filters']) if info['filters'] else ' · 搜索为空，状态及更多筛选无已选项'
        if info.get('plan_search'):
            scope+=' · 搜索词 '+info['plan_search']
        rows=[]
        for r in raw['rows']:
            if plans:
                item=_metadata(r['info'],r['status'])
                if not item:
                    raise PageError('计划信息列未返回完整且唯一的计划 ID。')
                item['advertiser_id']=self.account
                if r.get('dynamic'):
                    item['dynamic_products']=True
            else:
                item=_row_evidence(r['info']+' '+r['status'],r['details'],r['links'])
            rows.append(item)
        n=raw['total']
        incomplete=_PendingPlanList if plans else PageError
        if (type(n) is not int or n<0 or len(rows)>n or not rows and (n or not raw.get('empty'))):
            raise incomplete('官方列表未显示完整的行数或明确的空结果。')
        if n>len(rows) and (raw['prev'] is None or raw['next'] is None):
            raise incomplete('计划列表已有数据，官方分页控件还在加载。')
        key=tuple(r['plan_id'] for r in rows) if plans else tuple((r['info'],r['status']) for r in raw['rows'])
        return dict(scope=scope,scope_info=info,advertiser_id=self.account,rows=rows,total=n,
                    prev=raw['prev'],next=raw['next'],key=key)

    def stable_page(self,previous=None):
        missing_since=None
        def mounted():
            nonlocal missing_since
            page=self._page()
            if previous is not None and page['key']==previous:
                return None
            # The plan IDs arrive first. A separate request populates the two count badges
            # needed to check the drawer's current roster, even after the table stops spinning.
            if self.mode=='计划视图' and any(
                    not r.get('dynamic_products') and (r['product_count'] is None or r['account_count'] is None)
                    for r in page['rows']):
                if missing_since is None:
                    missing_since=time.monotonic()
                if time.monotonic()-missing_since<6:
                    return None
            return page
        return self.wait(mounted,timeout=16)

    stable=stable_page

    def first_page(self,*,index_only=False):
        p=self.wait(self._page,timeout=16) if index_only else self.stable_page()
        if p['prev'] is None and len(p['rows'])!=p['total']:
            raise _PendingPlanList('未识别当前列表的第一页和分页控件。')
        if p['prev'] is True:
            self.call('first')
            p=self.wait(lambda:(page if (page:=self._page())['prev'] is False else None))
        return p

    def next_page(self):
        self.call('next')

    def _detail_table(self,plan,label):
        args=dict(plan=plan,label=label)
        self.call('detail_tab',**args)
        first=self.wait(lambda:(r if (r:=self.call('detail',**args)).get('rows') or r.get('empty') else None),timeout=12)
        if not first['shape_ok'] or not first['current'] or first['prev'] is True:
            return None
        result=dict(first,rows=list(first['rows']))
        seen={tuple(tuple(r) for r in first['rows'])}
        page=first
        while page['next'] is True:
            self.call('detail_next',**args)
            previous=tuple(tuple(r) for r in page['rows'])
            key=lambda p:tuple(tuple(r) for r in p['rows'])
            page=self.wait(lambda:self.call('detail',**args),previous=previous,key=key)
            if (not page['shape_ok'] or not page['current'] or page['headers']!=first['headers'] or
                    key(page) in seen or not page['rows']):
                return None
            seen.add(key(page))
            result['rows'].extend(page['rows'])
        return result

    def details(self,meta):
        pid=meta['plan_id']
        self.call('open',plan=pid)
        try:
            # A mounted log identifies this exact drawer. No historical log is read.
            self.wait(lambda:self.call('detail_tab',plan=pid,label='抖音号'),stable=False)
            authors=self._detail_table(pid,'抖音号')
            if authors:
                direct=current_delivery_rows(meta,authors['headers'],authors['rows'])
                if direct:
                    return direct
            goods=self._detail_table(pid,'商品')
            return _relations(meta,goods,authors)
        finally:
            self.call('close',plan=pid)
            self.wait(self._page,timeout=3)


def _scope_ok(info):
    dates=[info.get(k) or '' for k in ('date_start','date_end')]
    return (info.get('plan_search')=='' and info.get('filters')==[] and
            all(re.fullmatch(r'20[0-9]{2}-[0-9]{2}-[0-9]{2}',d) for d in dates) and dates[0]<=dates[1])


class ProductFilterUnavailable(PageError):
    """This logged-in account did not return a verifiable product search."""


class UnverifiedPlanScope(ProductFilterUnavailable):
    """The private plan index did not finish presenting its scope before any product search."""


class IncompleteProductResult(ProductFilterUnavailable):
    """The official field acknowledged this exact product but its rows cannot be used."""
    def __init__(self,account,product,reason):
        super().__init__(f'计划视图未确认商品 {product} 的搜索结果。{reason}')
        self.account_id,self.product_id=account,product


def read_plan_relations(page,account_selectors=None,product_ids=None,expected_account_id=None,*,
                        prefer_product_filter=False,on_progress=None,single_product_only=False):
    if product_ids is not None and (not isinstance(product_ids,(list,tuple)) or
            any(not isinstance(p,str) or not re.fullmatch(NUMBER,p) for p in product_ids)):
        raise ValueError('请选择具有完整商品 ID 的商品。')
    ids=list(dict.fromkeys(product_ids or []))
    if single_product_only and len(ids)!=1:
        raise ValueError('提交前核对需要一个完整商品 ID。')
    view=_View(page,'计划视图',expected_account_id,lookup=True)
    try:
        view.select()
        result=_filtered(view,ids,single_product_only=single_product_only) if ids and (prefer_product_filter or len(ids)<=3) else None
    except (PageError,PageTransition) as exc:
        if not single_product_only:
            raise
        try:
            owner=_owner(page.url(),lookup=True)
        except PageError:
            raise SessionError('专用窗口已离开当前投放户的计划视图，请验证千川登录。',code='login_verification',kind='qianchuan') from exc
        if owner!=view.account:
            raise SessionError('搜索商品期间专用窗口的广告账户已经改变。',code='account_mismatch',kind='qianchuan') from exc
        if isinstance(exc,ProductFilterUnavailable):
            raise
        if isinstance(exc,_PendingPlanList) and not view.target:
            raise UnverifiedPlanScope('本款商品 ID 尚未搜索，千川初始计划列表未就绪。'+str(exc)) from exc
        raise ProductFilterUnavailable(f'计划视图未确认商品 {ids[0]} 的搜索结果。{exc}') from exc
    if result is None:
        if single_product_only:
            raise ProductFilterUnavailable(f'计划视图未能核实商品 {ids[0]} 的精确搜索结果。')
        result=dict(collect_plans(view,on_progress=on_progress),lookup='plan_index')
    if not result.get('advertiser_id') and not result.get('read_count') and not result['complete']:
        reason='尚未读到该投放户的计划列表。'+next(iter(result.get('warnings') or []),'请重试核对。')
        if single_product_only:
            raise ProductFilterUnavailable(reason)
        raise PageError(reason)
    info=result.get('scope_info') or {}
    verified=_scope_ok(info)
    if not verified:
        result['complete']=False
        result['warnings'].append('筛选或日期范围尚未完整核实，该范围内未匹配的商品与抖音号待核对。')
    return dict(result,scope_verified=verified,source='workbench_current_plans',
                captured_at=time.time(),channel='dedicated_web')


def _filtered(view,ids,*,single_product_only=False):
    try:
        control=(view.wait(lambda:view.call('filter',pid=''),timeout=4,stable=False) if single_product_only
                 else view.call('filter',pid=''))
    except (PageError,PageTransition):
        if single_product_only:
            raise
        return None
    managed=control.get('switchable')
    switch=managed and control['mode']=='计划'
    if not (control['usable'] or switch) or control['value']!='':
        if single_product_only:
            raise ProductFilterUnavailable('千川计划视图没有可核实的商品 ID 搜索入口，或已带有其他搜索条件。')
        return None
    entry=view.page.url()
    # No product counts or author badges are needed to identify the unfiltered
    # first page before the exact search. Those slow fields belong to matched drawers.
    original_page=view.first_page(index_only=single_product_only)
    original=original_page['scope_info']
    if single_product_only and not _scope_ok(original):
        # Search, status and date controls hydrate independently of the populated plan table.
        # Re-observe the same first page without changing any saved merchant filters.
        def ready_scope():
            nonlocal original
            page=view._page()
            original=page['scope_info']
            if page['prev'] is not True and _scope_ok(original):
                return page
        try:
            original_page=view.wait(ready_scope,timeout=6)
        except PageError:
            reason='、'.join(original.get('filters') or [])
            if not reason:
                reason='计划搜索框仍有内容' if original.get('plan_search') else '日期或搜索框尚未就绪'
            raise UnverifiedPlanScope('千川计划视图的账户筛选、日期或投放状态未核实。'+reason+'。')
    if not _scope_ok(original):
        if single_product_only:
            raise ProductFilterUnavailable('千川计划视图的账户筛选、日期或投放状态未核实。')
        return None
    plans={}
    warnings=[]
    result=None
    def choose_mode(kind,wait=None):
        if view.call('filter',pid='').get('mode')==kind:
            return
        if wait is None:
            wait=lambda fn:view.wait(fn,timeout=2,stable=False)
        view.call('open_filter_mode')
        wait(lambda:view.call('filter_option',kind=kind)['available'])
        view.call('pick_filter_mode',kind=kind)
        wait(lambda:view.call('filter',pid='').get('mode')==kind)
    def index_identity(page):
        return (page['advertiser_id'],page['scope_info'],page['total'],page['prev'] is True,tuple(sorted(page['key'])))
    original_identity=index_identity(original_page)
    def original_index(page):
        return index_identity(page)==original_identity
    def exact_result_error(pid,token,reason):
        # A rendered alert, an unrelated account or a changed search scope is not a single-SKU problem.
        current=view.call('result_scope',token=token)
        if (current.get('bound') is True and current.get('busy') is False and current.get('scope')==original and
                _owner(view.page.url(),lookup=True)==view.account):
            return IncompleteProductResult(view.account,pid,reason)
        return ProductFilterUnavailable(f'计划视图未确认商品 {pid} 的结果及当前筛选范围。{reason}')
    try:
        if switch:
            choose_mode('商品')
        for pid in ids:
            token=uuid.uuid4().hex
            before=view.call('filter',pid=pid)['value']
            verify_response=bool(managed or single_product_only)
            if verify_response:
                # Only a loading indicator that starts after this search can acknowledge it.
                view.wait(lambda:not view.call('filter',pid=before)['busy'],timeout=15)
            previous=None
            if verify_response:
                previous=view.wait(view._page,timeout=16) if single_product_only else view.stable_page()
            until_idle=time.monotonic()+15
            while view.call('set_filter',pid=pid,before=before,token=token,require_idle=verify_response).get('wait_for_idle'):
                left=until_idle-time.monotonic()
                if left<=0:
                    raise PageError('前一次计划列表刷新尚未完成，本款搜索尚未发出。')
                view.wait(lambda:not view.call('filter',pid=before)['busy'],timeout=left)
            view.target=pid
            def acknowledged():
                try:
                    evidence=view.call('filter',pid=pid,token=token)
                    if not evidence['applied'] or verify_response and not evidence['fresh']:
                        return False
                    if not verify_response:
                        return True
                    page=view._page()
                except PageTransition:
                    # The filter click already completed. Observe the new route without replaying input or Enter.
                    return False
                if page['scope_info']!=original:
                    return False
                if (page['total'],page['key'])==(previous['total'],previous['key']):
                    # An advertiser with only this product may return exactly the original single page.
                    # In the single-product worker every drawer must then prove this ID individually.
                    if not (single_product_only and evidence['exact'] and page['total']==len(page['rows'])):
                        return False
                return page
            # Do not open the first drawer until the actual result rows and their count change.
            try:
                view.wait(acknowledged,timeout=8 if verify_response else 1.8,stable=verify_response)
            except PageError as exc:
                if single_product_only:
                    raise exact_result_error(pid,token,str(exc)) from exc
                raise
            batch=collect_plans(view,expected_product=pid if single_product_only else None)
            if single_product_only and not batch.get('advertiser_id') and not batch.get('plans') and not batch['complete']:
                reason=next(iter(batch.get('warnings') or []),'官方计划结果的行数或分页仍未核实。')
                raise exact_result_error(pid,token,reason)
            evidence=view.call('filter',pid=pid,token=token)
            # A prior ID's empty list can linger after the URL changes. A zero is usable only
            # for one search begun on a clean, populated index with an observed loading cycle.
            proved_zero=(managed and len(ids)==1 and (original_page['total']>0 or single_product_only)
                         and evidence['fresh'] and evidence['exact'] and batch['total']==0)
            if single_product_only:
                # Preserve any positively identified pairs if the filtered list or its pagination became
                # incomplete. A second source must be able to see and reconcile those observations.
                if not (batch['complete'] and batch['scope_info']==original and evidence['applied'] and
                        evidence['fresh'] and (batch['plans'] or proved_zero)):
                    reason=next(iter(batch.get('warnings') or []),'未取得本次商品 ID 搜索的完整计划列表。')
                    batch=dict(batch,complete=False,warnings=list(dict.fromkeys([*batch['warnings'],reason])),
                               exact_search_error=reason)
                return dict(batch,lookup='product_filter',filter_product_ids=[pid],
                            scope=batch['scope']+' · 已查询商品 ID '+pid)
            if (not batch['complete'] or not (batch['plans'] or proved_zero) or batch['scope_info']!=original or
                    not evidence['applied'] or (managed and not evidence['fresh']) or
                    any(not p['products_complete'] or pid not in p['products'] for p in batch['plans'])):
                return None
            for p in batch['plans']:
                if p['plan_id'] in plans and p!=plans[p['plan_id']]:
                    return None
                plans[p['plan_id']]=p
            warnings.extend(batch['warnings'])
        result=dict(batch,plans=list(plans.values()),total=len(plans),read_count=len(plans),
                    scope=batch['scope']+' · 已应用商品 ID '+'、'.join(ids),warnings=list(dict.fromkeys(warnings)),
                    lookup='product_filter',filter_product_ids=ids)
    except (PageError,PageTransition):
        if single_product_only:
            raise
        result=None
    finally:
        # The final check uses a private disposable page. Clearing its search would request the
        # unfiltered plan list again just before DedicatedSession.page discards the document.
        if not single_product_only:
            view.target=''
            deadline=time.monotonic()+15
            def restored(fn):
                return view.wait(fn,timeout=max(.1,deadline-time.monotonic()))
            try:
                current=view.call('filter',pid='')
                if current.get('expanded'):
                    view.call('close_filter_mode')
                    restored(lambda:not view.call('filter',pid='').get('expanded'))
                if current['value'] or current['usable']:
                    view.call('set_filter',pid='',before=current['value'])
                    restored(lambda:view.call('filter',pid='')['value']=='' and original_index(view._page()))
                if switch:
                    choose_mode('计划',restored)
                restored(lambda:original_index(view._page()))
            except (PageError,PageTransition):
                # This page is a disposable toolbox worker. Reload the exact entry, never a merchant window.
                if not callable(getattr(view.page,'navigate',None)):
                    raise PageError('专用计划列表的商品筛选未恢复，查询结果待核对。') from None
                view.page.navigate(entry.partition('#')[0])
                view.select()
                recovered=view.wait(lambda:index_identity(view._page()),timeout=15)
                if recovered[1]!=original:
                    raise PageError('重新进入专用计划列表后，原有筛选范围发生变化。')
                if recovered!=original_identity:
                    result=None
    return result


def read_product_view(page,shop_products,expected_account_id=None):
    goods={}
    for r in shop_products:
        pid=r.get('id') if isinstance(r,dict) else None
        if not isinstance(pid,str) or not re.fullmatch(NUMBER,pid):
            raise ValueError('在售清单缺少完整商品 ID。')
        goods[pid]={'id':pid,'name':str(r.get('name') or pid)}
    if not goods:
        raise ValueError('请先读取本店在售商品。')
    view=_View(page,'商品视图',expected_account_id,lookup=True)
    view.select()
    view.first_page()
    scope=view.stable()['scope_info']
    result=collect_goods(view,goods.values())
    if not _scope_ok(scope) or view.stable()['scope_info']!=scope:
        result['complete']=False
        result['warnings'].append('当前商品视图的搜索、日期或投放状态筛选尚未完整核实。')
        for r in result['items']:
            if r['status']=='absent':
                r.update(status='review',reason='请在同一广告账户确认全部筛选及日期后按商品 ID 核对。')
    return dict(result,channel='dedicated_web',advertiser_id=view.account,filename='千川专用浏览器商品视图',
                source='千川专用浏览器商品视图')
