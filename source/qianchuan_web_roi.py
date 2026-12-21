"""Read a plan log and apply an explicitly confirmed ROI in an isolated official page."""
import time

from qianchuan_dedicated import PLANS
from qianchuan_web_plans import _View
from qianchuan_workbench_roi import (HOUR, LOG_HEADERS, STAMP, NotSubmitted, _check_log,
                                     _confirms, _range, _roi, _scope_unfiltered)


_CONTROLS = r"""arg => {
  const {op,plan,account,old,target}=arg, url=new URL(location.href);
  const values=k=>url.searchParams.getAll(k);
  if(url.origin!=='https://qianchuan.jinritemai.com'||url.pathname.replace(/\/$/,'')!=='/overall-prom'||
     url.hash||values('aavid').length!==1||values('aavid')[0]!==account)return {error:'ROI 核对时广告账户或页面已改变。'};
  const active=e=>!!e.getClientRects().length && getComputedStyle(e).visibility!=='hidden';
  const all=(parent,selector)=>Array.from(parent.querySelectorAll(selector)).filter(active);
  const text=e=>(e.innerText||e.textContent||'').trim().replace(/\s+/g,' ');
  const name=e=>e.getAttribute('aria-label')||e.title||text(e);
  const unique=arr=>arr.length===1?arr[0]:null;
  const buttons=(el,label)=>all(el,'button,[role=button]').filter(b=>name(b)===label);
  const sameId=e=>new RegExp('(?:^|\\s)ID\\s*[:：]\\s*'+plan+'(?!\\d)').test(text(e));
  const row=unique(all(document,'tbody tr,[role=row]').filter(r=>!r.closest('[role=dialog]') &&
    sameId(r) && /综合营销\s*ROI\s*目标/i.test(text(r))));
  const edit=row && unique(buttons(row,'编辑综合营销ROI目标'));
  const pop=unique(all(document,'[role=dialog],dialog[open]'));
  const disabled=e=>!e || e.disabled || e.getAttribute('aria-disabled')==='true';
  if(op==='sample'){
    if(values('adId').length!==1||values('adId')[0]!==plan||!pop||!sameId(pop)||
       !all(pop,'[role=tab][aria-selected=true]').some(t=>text(t)==='日志'))return null;
    const m=/综合营销\s*ROI\s*目标\s*[:：]\s*(\d+(?:\.\d+)?)(?![\d.])/i.exec(text(pop));
    if(!m)return null;
    const fields={}, inputs=all(pop,'input:not([type=hidden])');
    for(const i of inputs){const key=i.placeholder||name(i); if(!key||key in fields)return null; fields[key]=i.value;}
    const table=unique(all(pop,'table,[role=table]'));
    const headers=table?all(table,'th,[role=columnheader]').map(text):[];
    const rows=table?all(table,'tbody tr,[role=row]').map(r=>all(r,'td,[role=cell]').map(text)).filter(x=>x.length):[];
    const words=[];
    const walker=document.createTreeWalker(pop,NodeFilter.SHOW_TEXT);
    for(let n=walker.nextNode();n;n=walker.nextNode())if(n.textContent.trim()&&active(n.parentElement))words.push(n.textContent.trim());
    const totals=[...new Set(words.flatMap(w=>{const t=/^共\s*([\d,]+)\s*条记录$/.exec(w);return t?[Number(t[1].replaceAll(',',''))]:[]}))];
    return {fields,words,headers,rows,totals,current:m[1],editable:!disabled(edit),empty:words.some(w=>['暂无数据','暂无操作记录','暂无记录'].includes(w))};
  }
  if(op==='edit'){
    if(pop||values('adId').length||disabled(edit))return {error:'未能核实此计划行的 ROI 编辑按钮。'};
    edit.click();return true;
  }
  const input=pop&&unique(all(pop,'input#overallRoiInputNumber'));
  const ok=pop&&unique(buttons(pop,'确定')),cancel=pop&&unique(buttons(pop,'取消'));
  if(!row||!pop||!input||!ok||!cancel||input.readOnly||disabled(input)||
      !/综合营销\s*ROI\s*目标/i.test(text(pop)+' '+name(input)))return null;
  if(op==='ready')return Number(input.value)===Number(old);
  if(op==='fill'){
    if(Number(input.value)!==Number(old))return {error:'ROI 编辑框的原值已改变，请重新核对。'};
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(input,target);
    input.dispatchEvent(new Event('input',{bubbles:true}));input.dispatchEvent(new Event('change',{bubbles:true}));return true;
  }
  if(op==='can_save')return Number(input.value)===Number(target)&&!disabled(ok);
  if(op==='save'&&Number(input.value)===Number(target)&&!disabled(ok)){ok.click();return true;}
  return {error:'专用窗口未回显本次确认的 ROI。'};
}"""


class DedicatedROI:
    def __init__(self,session,expected_account_id=None):
        self.session=session
        self.expected_account_id=expected_account_id

    @staticmethod
    def _find(view,plan):
        view.select()
        view.first_page()
        seen=set()
        while True:
            page=view.stable_page()
            ids=[r['plan_id'] for r in page['rows']]
            if len(set(ids))!=len(ids) or seen.intersection(ids):
                raise ValueError('千川计划分页重复，请重新核对目标计划。')
            if plan in ids:
                return
            if not page['next']:
                raise ValueError('当前广告账户的计划列表未找到此完整计划 ID。')
            seen.update(ids)
            view.next_page()
            view.stable_page(page['key'])

    @staticmethod
    def _call(view,plan,op,**params):
        result=view.page.evaluate(_CONTROLS,dict(op=op,plan=plan,account=view.account,**params))
        if isinstance(result,dict) and 'error' in result:
            raise ValueError(result['error'])
        return result

    def _snapshot(self,view,plan):
        self._find(view,plan)
        view.call('open',plan=plan)
        raw=view.wait(lambda:self._call(view,plan,'sample'))
        rows=raw['rows']
        entries=[dict(time=r[0],type=r[1],content=r[2]) for r in rows
                 if len(r)==len(LOG_HEADERS) and STAMP.fullmatch(r[0]) and r[1] and r[2]]
        total=raw['totals']
        complete=(tuple(raw['headers'])==LOG_HEADERS and (
            len(entries)==len(rows)>0 and total==[len(rows)] or
            not entries and (not rows or rows in ([['暂无数据']],[['暂无记录']],[['暂无操作记录']])) and raw['empty'] and total in ([],[0])))
        fields,words=raw['fields'],raw['words']
        scope=_scope_unfiltered(words,fields)
        if scope:
            following=words[words.index('操作人')+1:]
            allowed={'暂无数据','暂无记录','暂无操作记录','共 0 条记录',LOG_HEADERS[0]}
            if entries:
                allowed.add(entries[0]['content'])
            scope=not following or following[0] in allowed
        start,end=_range(fields)
        return dict(account_id=view.account,plan_id=plan,current_roi=_roi(raw['current']),
                    entries=entries,start=start,end=end,complete=complete,all_operations=scope,
                    date_start=fields.get('请选择开始日期'),date_end=fields.get('请选择结束日期'),
                    captured_at=time.time(),editable=raw['editable'])

    def read(self,plan):
        try:
            with self.session.page('qianchuan',PLANS,self.expected_account_id) as (page,account):
                return self._snapshot(_View(page,'计划视图',account),plan)
        except RuntimeError as exc:
            raise ValueError(str(exc)) from exc

    def submit(self,account,plan,old,target):
        if self.expected_account_id and self.expected_account_id != account:
            raise NotSubmitted('预览所属投放账户与当前选择不符，请重新核对计划。')
        attempted=False
        try:
            with self.session.page('qianchuan',PLANS,account) as (page,owner):
                view=_View(page,'计划视图',owner)
                before=self._snapshot(view,plan)
                latest,clear=_check_log(before,plan,time.time())
                if not clear or latest>time.time()-HOUR or not before['editable'] or before['current_roi']!=old:
                    raise NotSubmitted('计划日志或 ROI 已改变，请重新预览。')
                view.call('close',plan=plan)
                view.wait(lambda:view.call('page'),timeout=5)
                self._call(view,plan,'edit')
                args=dict(old=old,target=target)
                view.wait(lambda:self._call(view,plan,'ready',**args))
                self._call(view,plan,'fill',**args)
                view.wait(lambda:self._call(view,plan,'can_save',**args))
                attempted=True
                self._call(view,plan,'save',**args)
                after=self._snapshot(view,plan)
                if after['current_roi']!=target or not any(_confirms(e,before['captured_at'],old,target) for e in after['entries']):
                    raise RuntimeError('计划未同时回显新 ROI 和本次修改日志。')
        except Exception as exc:
            if attempted:
                raise RuntimeError('确认修改后尚未能核实平台回执。') from exc
            raise NotSubmitted(str(exc)) from exc

