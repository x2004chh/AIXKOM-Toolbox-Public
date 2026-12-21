"""Append-only DOM adapter for one existing official product plan, on a private tab.

ExistingEditor owns preview/persistence/confirmation. This module only exposes
the narrow operations it needs. A readback always reloads the plan list on a
separate disposable reader before opening the same formal plan afresh.
"""
import re
import time
from urllib.parse import parse_qs,urlsplit
from qianchuan_dedicated import PLANS,owner
from qianchuan_web_accounts import AUTHOR_PICKER_JS,first_account_page,read_picker
from qianchuan_web_materials import ProductMaterials,_wait
from qianchuan_existing_edit import ExistingEditor,_edit_url,_editor_labels,_PLAN_STATES
from qianchuan_webview2 import PageTransition

_EDITOR=r"""a=>{
 const shared=[new URLSearchParams(location.search),new URLSearchParams(location.hash.replace(/^#\??/,''))];
 const ids=keys=>shared.flatMap(q=>keys.flatMap(k=>q.getAll(k)));
 const owners=ids(['aavid','advertiser_id']);
 if(owners.length!==1||owners[0]!==a.account)return null;
 const planIds=ids(['adId','ad_id','planId','plan_id']);
 const listing=['list','planTab','find','edit','rowState'].includes(a.op);
 if(listing?(location.pathname.replace(/\/$/,'')!=='/overall-prom'||planIds.length):
     (planIds.length!==1||planIds[0]!==a.plan))return null;
 const show=e=>e&&e.getClientRects().length&&getComputedStyle(e).visibility!=='hidden';
 const get=(root,s)=>[...root.querySelectorAll(s)].filter(show);
 const norm=s=>(s||'').replace(/\s+/g,' ').trim();
 const text=e=>norm(e.innerText||e.textContent);
 const compact=s=>norm(s).replace(/\s/g,'');
 const name=e=>norm(e.getAttribute('aria-label')||e.innerText||e.getAttribute('title')||'');
 const lines=e=>(e.innerText||'').split(/\n+/).map(s=>s.trim()).filter(Boolean);
 const one=v=>v.length===1?v[0]:null;
 const btn=(r,t)=>get(r,'button,[role=button]').filter(e=>name(e)===t);
 const enabled=e=>e&&!e.disabled&&e.getAttribute('aria-disabled')!=='true'&&!e.closest('[aria-disabled=true],.ant-checkbox-disabled,.ant-pagination-disabled');
 const click=e=>{if(!enabled(e))return false;e.click();return true};
 const exact=(r,t)=>get(r,'span,div,h1,h2,h3,h4,p,a,button,label,[role=button],[role=heading]')
  .filter(e=>text(e)===t&&![...e.children].some(c=>text(c)===t));
 const CONTROLS='input,textarea,select,[role=switch],[role=radio],[role=checkbox],[role=spinbutton]';
 // 2026-12 editor: some controls carry no accessible name. Name them by the first text
 // line of the nearest ancestor that contains this control alone.
 const PLACEHOLDERS={'请输入计划名称，1-50个字符':'计划名称'};
 const owned=e=>{for(let p=e.parentElement,i=0;p&&p!==document.body&&i<8;p=p.parentElement,i++){
   if([...p.querySelectorAll(CONTROLS)].filter(x=>!x.querySelector('input')&&x.type!=='hidden').length!==1)return '';
   const first=(p.innerText||'').split(/\n+/).map(s=>s.trim()).find(Boolean);if(first)return norm(first)}return ''};
 const label=e=>{
   const aria=e.getAttribute('aria-label');if(aria)return norm(aria);
   const by=e.getAttribute('aria-labelledby');if(by){const names=by.split(/\s+/).map(x=>document.getElementById(x)?.innerText||'');if(names.every(Boolean))return norm(names.join(' '))}
   if(e.labels?.length){const t=norm([...e.labels].map(x=>x.innerText).join(' '));if(t)return t}
   const next=e.nextElementSibling;
   if(e.getAttribute('role')==='switch'&&next&&!next.children.length&&text(next))return text(next);
   if(e.placeholder&&PLACEHOLDERS[e.placeholder])return PLACEHOLDERS[e.placeholder];
   return e.getAttribute('title')||owned(e)||e.placeholder||''
 };
 const checked=e=>e.matches('input')?e.checked:e.getAttribute('aria-checked')==='true'?true:e.getAttribute('aria-checked')==='false'?false:null;
 const cells=r=>[...r.children].filter(c=>c.matches('td,[role=cell],[role=gridcell]'));
 const body=document.body,words=lines(body);
 const productRows=()=>{
    const out=[];
    for(const row of get(body,'tr,[role=row]')){
      const cs=cells(row);
      // classic editor: each row has 「添加自选素材」; new 2026-12 editor uses 「手动排除智能优选素材」
      const hasRowBtn=btn(row,'添加自选素材').length===1||btn(row,'手动排除智能优选素材').length>=1;
      if(!cs.length||!hasRowBtn)continue;
      const matches=[...cs[0].innerText.matchAll(/(?:^|\s)(?:商品\s*)?ID\s*[:：]\s*([1-9]\d{5,19})(?=\s|$)/ig)];
      if(matches.length!==1)return [];
      const counts=text(row).match(/共\s*(\d+)\s*条自选素材\s*(\d+)\s*条标题/);
      out.push({pid:matches[0][1],row,count:counts?Number(counts[1]):null,titles:counts?Number(counts[2]):null})
    }
    return out
 };
 const dialog=()=>{
   const heading=one(exact(body,'为商品添加抖音号'));
   if(!heading)return null;
   for(let p=heading.parentElement;p&&p!==body;p=p.parentElement)
     if(/当前商品已选\s*[:：]\s*\d+\/30/.test(p.innerText)&&btn(p,'取消').length===1&&btn(p,'确定').length===1)return p;
   return null
 };
 const tabs=get(body,'[role=tab]');
 const active=t=>tabs.some(e=>name(e)===t&&e.getAttribute('aria-selected')==='true');
 const list=()=>active('商品')&&active('计划视图');
 const rowForPlan=()=>one(get(body,'tr,[role=row]').filter(row=>{
   const cs=cells(row);
   return cs.some(c=>lines(c).some(w=>['ID：','ID:','计划ID：','计划ID:'].some(k=>compact(w)===k+a.plan)))&&cs.some(c=>exact(c,'日志').length&&exact(c,'删除').length)
 }));
 if(a.op==='list')return {plan:list(),product:active('商品')&&active('商品视图'),row:!!rowForPlan()};
 if(a.op==='rowState'){const row=rowForPlan();if(!list()||!row)return null;
   return [...new Set(cells(row).flatMap(c=>lines(c)).filter(w=>['投放中','计划投放中','已暂停','计划暂停','暂停中','计划已暂停'].includes(w)))]}
 if(a.op==='planTab')return active('商品')&&active('商品视图')&&click(one(tabs.filter(e=>name(e)==='计划视图')));
 if(a.op==='find'){
   const field=one(get(body,'input').filter(e=>(e.placeholder||label(e))==='输入计划名称/ID后回车搜索'));
   if(!list()||!enabled(field)||field.readOnly)return false;
   Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(field,a.plan);
   field.dispatchEvent(new Event('input',{bubbles:true}));field.dispatchEvent(new Event('change',{bubbles:true}));
   field.dispatchEvent(new KeyboardEvent('keydown',{key:'Enter',code:'Enter',keyCode:13,bubbles:true}));
   field.dispatchEvent(new KeyboardEvent('keyup',{key:'Enter',code:'Enter',keyCode:13,bubbles:true}));return field.value===a.plan
 }
 if(a.op==='edit'){
   const row=rowForPlan();if(!list()||!row)return false;
   if(!cells(row).some(c=>lines(c).some(w=>['投放中','已暂停','计划已暂停'].includes(w))))return false;
   const direct=one(btn(row,'编辑计划'));if(direct)return click(direct);
   const column=one(cells(row).filter(c=>exact(c,'日志').length===1&&exact(c,'删除').length===1));
   return column&&click(one(exact(column,'编辑')))
 }
 // The 2026-12 editor (type=edit) names its only submit button 「保存」 and omits the plan ID text;
 // the exact plan is then proven by the single adId of this route, checked above.
 const formal=ids(['type']).length===1&&ids(['type'])[0]==='edit';
 const save=one(btn(body,'保存修改'))||(formal&&!btn(body,'保存修改').length?one(btn(body,'保存')):null);
 if(a.op==='identity')return {title:document.title,words,buttons:get(body,'button,[role=button]').map(name),
    save_enabled:!!enabled(save),origin:performance.timeOrigin,formal};
 if(a.op==='signature'){
   if(!save)return null;
   const key=Symbol.for('aixkom.existing-editor-session');
   if(!window[key])Object.defineProperty(window,key,{value:crypto.randomUUID()});
   return window[key]
 }
 if(a.op==='save'){
  const plans=words.flatMap((s,i)=>{const exact=compact(s).match(/^计划ID[:：]([1-9]\d{5,19})$/i);
    return exact?[exact[1]]:/^计划ID[:：]?$/i.test(compact(s))&&/^\d+$/.test(words[i+1]||'')?[words[i+1]]:[]});
  const unique=[...new Set(plans)];
  return (unique.length===1&&unique[0]===a.plan||formal&&!unique.length)&&!btn(body,'发布计划').length&&save&&enabled(save)&&
      a.signature===window[Symbol.for('aixkom.existing-editor-session')]&&click(save)
 }
 if(a.op==='base'){
    if(dialog()||exact(body,'我的视频').length)return null;
    const ps=productRows(),n=words.map(w=>w.match(/^已添加[：:]\s*(\d+)\/30$/)).find(Boolean);
    if(!n||Number(n[1])!==ps.length||!ps.length||ps.some(p=>p.count===null)||new Set(ps.map(p=>p.pid)).size!==ps.length)return null;
    const fields=get(body,'input,textarea,select,[role=switch],[role=radio],[role=checkbox],[role=spinbutton]')
     .filter(e=>!e.querySelector('input')&&!e.closest('table,[role=table]')&&e.type!=='hidden');
    const values={};
    for(const e of fields){
      const typ=e.getAttribute('role')||e.type||e.tagName.toLowerCase();
      const tag=label(e);
      if(!tag)return null;
      const value=['checkbox','radio','switch'].includes(typ)?checked(e):e.value??e.getAttribute('aria-valuenow');
      if(value==null||tag in values)return null;
      values[tag]={type:typ,value}
    }
    const sections={};
    for(const title of ['增值权益','素材创意']){
      let group=one(get(body,'[role=region],[role=group],fieldset,section').filter(e=>label(e)===title||e.getAttribute('aria-label')===title));
      if(!group){
       // The title also appears in the left step navigation. Keep only headings whose
       // own section contains the characteristic text, and require exactly one such section.
       const key=title==='增值权益'?'智能优惠券':'智能优选素材';
       const found=new Set();
       for(const heading of exact(body,title)){for(let p=heading.parentElement;p&&p!==body;p=p.parentElement){
        if(p.innerText.includes(key)){if(exact(p,title).length===1)found.add(p);break}
       }}
       group=one([...found])
      }
      if(!group)return null;
      sections[title]=lines(group)
    }
    const state=[];
    for(let i=0;i<words.length;i++){const m=words[i].match(/^(?:计划状态|投放状态)\s*[:：]\s*(.+)$/);if(m)state.push(m[1]);
       if(/^(?:投放状态|计划状态)[：:]?$/.test(words[i])&&words[i+1])state.push(words[i+1])}
    return {products:ps.map(({row,...r})=>r),values,sections,state:[...new Set(state)],formal}
 }
 const p=dialog(), record=one(productRows().filter(r=>r.pid===a.pid));
 if(a.op==='openRoster'){
   if(p||!record)return false;
   const names=['管理手动添加抖音号','管理抖音号','手动添加抖音号','添加抖音号'];
   return click(one(get(record.row,'button,[role=button]').filter(b=>names.includes(name(b)))))
 }
 if(a.op==='rosterOpen')return !!p;
 if(!p||!record)return null;
 if(a.op==='closeRoster')return click(one(btn(p,a.confirm?'确定':'取消')));
 const picker="""+AUTHOR_PICKER_JS+r""";
 return picker(p,a)
}"""


# Pure observations. They may be repeated after an indeterminate renderer reply.
_READ_OPS=frozenset(('list','rowState','identity','signature','base','rosterOpen','read'))


def _op(page,cmd,ident,*,retry_transition=True,**data):
    # Opening the formal editor is an in-app route change: the native address can
    # briefly differ from location.href. executed=False proves the helper never ran,
    # so retrying is safe for every op; clicks are never replayed on an unknown reply.
    args=dict(op=cmd,account=ident['advertiser_id'],plan=ident['plan_id'],pid=ident['product_id'])|data
    deadline=time.monotonic()+6
    while True:
        try:
            return page.evaluate(_EDITOR,args)
        except PageTransition as exc:
            if not retry_transition or (exc.executed is not False and cmd not in _READ_OPS):
                raise
            if time.monotonic()>=deadline:
                raise PageTransition('等待官方页面地址稳定超时，请重新核对该计划。',executed=exc.executed,
                                     code='navigation_timeout') from exc
            time.sleep(.2)


def _formal_edit(parts,observed):
    """2026-12 formal editor: /create-ad/overall-product?type=edit with one 「保存」 and no plan-ID text.
    The exact plan is proven by the route's single adId (already checked by _edit_url)."""
    query=parse_qs(parts.query,keep_blank_values=True)
    buttons=observed.get('buttons') or []
    words=set(observed.get('words') or [])|{observed.get('title') or ''}
    excluded={'恢复上次草稿','检测到未提交的草稿','复制商品乘方计划','新建商品乘方'}
    return (observed.get('formal') is True and parts.path.rstrip('/')=='/create-ad/overall-product' and
            query.get('type')==['edit'] and buttons.count('保存')==1 and '保存修改' not in buttons and
            not set(buttons)&{'发布计划','创建计划','复制计划并创建'} and not excluded&words and '商品乘方' in words)


class DOMEditor:
    def __init__(self,page,ident,mode):
        self.page,self.ident,self.entered=page,ident,False
        if self.is_editor():
            if mode=='fresh_read':raise ValueError('已打开的未保存编辑页不能用作正式回执。')
        elif mode in ('enter','fresh_read'):
            self._enter()
        else:raise ValueError('专用窗口中未找到当前计划的原编辑草稿。')

    def is_editor(self,*,retry_transition=True):
        address=self.page.url()
        if not _edit_url(address,self.ident):return False
        observed=_op(self.page,'identity',self.ident,retry_transition=retry_transition)
        if not observed or self.page.url()!=address:return False
        if _editor_labels(observed['title'],observed['words'],observed['buttons'],self.ident['plan_id']):return True
        return _formal_edit(urlsplit(address),observed)

    def guard(self):
        if not self.is_editor():raise ValueError('专用编辑页的广告账户、计划 ID、编辑标题或保存控件无法核实。')

    def _act(self,op,**args):
        self.guard()
        return _op(self.page,op,self.ident,**args)

    def _enter(self):
        def lst(cmd):
            u=urlsplit(self.page.url())
            if owner(u.geturl())!=self.ident['advertiser_id'] or u.path.rstrip('/')!=PLANS or re.search(r'[?&](?:adId|planId|plan_id)=',u.query and '?'+u.query,re.I):
                raise ValueError('请在专用窗口核对此账户的原计划列表。')
            return _op(self.page,cmd,self.ident)
        state=_wait(lambda:(p if (p:=lst('list')) and (p['plan'] or p['product']) else None),'未能识别正式商品或计划视图。')
        if state['product']:
            if not lst('planTab'):raise ValueError('正式计划视图不可切换。')
            _wait(lambda:lst('list')['plan'],'官方「计划视图」未打开。')
        if not lst('list')['row']:
            if not lst('find'):raise ValueError('未能在专用官方计划列表搜索完整计划 ID。')
            _wait(lambda:lst('list')['row'],'该计划 ID 未出现在当前广告账户列表。')
        # The 2026-12 editor no longer prints the delivery state; keep the exact row's state.
        self.list_state=lst('rowState') or []
        try:
            clicked=lst('edit')
        except PageTransition as exc:
            # The click may have started the route change before the renderer replied.
            # Never click again; only accept it if the exact editor then loads.
            if exc.executed is not None:raise
            clicked=True
        if not clicked:raise ValueError('目标计划行的「编辑」入口或可编辑状态未能唯一核对。')
        deadline=time.monotonic()+20
        while time.monotonic()<deadline:
            try:
                if self.is_editor(retry_transition=False):
                    self.entered=True
                    return
            except PageTransition:
                # Identity is a read. Its missing result can occur on either side of navigation.
                pass
            time.sleep(.12)
        raise PageTransition('等待正式计划编辑页超时，尚未核实计划身份和保存控件。请重新核对回执。',
                             executed=True,code='navigation_timeout')

    def _base(self):
        # Wait for the product rows to appear, then wait an extra pass for lazy-loaded controls
        # (ROI suggestions, 开启智能防停投) so the two reads are comparable.
        first=_wait(lambda:self._act('base'),'原计划的商品、设置或素材总数未完整公开，不能保存追加结果。',timeout=15)
        end=time.monotonic()+6
        while time.monotonic()<end:
            second=self._act('base')
            if second and self._core(second)==self._core(first):return second
            if second:first=second
            time.sleep(.3)
        raise ValueError('原计划内容尚未稳定，请重新核对。')

    @staticmethod
    def _core(b):
        """Fields that must not change between the two base() reads."""
        req={'投放日预算','综合营销ROI目标','计划名称','联盟合作达人自动投','含达人佣金出价'}
        if not b.get('formal'):req.add('开启智能防停投')
        return {'products':b['products'],'values':{k:b['values'][k] for k in req if k in b['values']}}

    def _main(self,pid):
        matches=[p for p in self._base()['products'] if p['pid']==pid]
        if len(matches)!=1:raise ValueError('原计划商品无法唯一核实。')
        return matches[0]

    def signature(self):
        return [self.page.handle()['hwnd'],self.ident['advertiser_id'],self.ident['plan_id'],self._act('signature')]

    def clean_origin(self):
        state=self._act('identity')
        if any(w in ('有未保存的修改','草稿已恢复','检测到未保存修改') for w in state['words']):return False
        return self.entered or not state['save_enabled'] or '无未保存修改' in state['words']

    def _roster(self,pid,append=None,previous=None):
        if not self._act('openRoster',pid=pid):raise ValueError('未能打开该商品的抖音号管理窗。')
        def op(cmd):
            return self._act(cmd,pid=pid)
        def read_all():
            observed=read_picker(op,pid,self.ident['advertiser_id'])
            if not observed['accounts_complete']:
                raise ValueError(observed['message'])
            return observed['accounts']
        try:
            rows=read_all()
            if append:
                originals={r['id'] for r in rows if r['selected']}
                target=next((r for r in rows if r['id']==append),None)
                if originals!=set(previous) or not target or target['selected'] or target['eligible'] is not True:
                    raise ValueError('原勾选名单发生变化，或目标号的本商品授权未生效。')
                current=first_account_page(op)
                seen=set()
                while append not in {r['id'] for r in current['records']}:
                    handles={r['id'] for r in current['records']}
                    if not handles or handles&seen or not current['next'] or not op('nextAccounts'):
                        raise ValueError('未能重新定位该商品的目标抖音号。')
                    seen.update(handles)
                    current=_wait(lambda:(p if (p:=op('read')) and p['records'] and
                                         p['records'][0]['id'] not in seen else None),'抖音号分页没有刷新。')
                if not self._act('choose',pid=pid,handle=append,previous=sorted(originals)):
                    raise ValueError('目标号不可投或原勾选名单已变化。')
                _wait(lambda:(p:=op('read')) and p['selected']==len(originals)+1 and
                      any(r['id']==append and r['selected'] and r['eligible'] is True for r in p['records']),
                      '目标抖音号的勾选状态尚未回显。')
                after=read_all()
                if ({r['id'] for r in rows}!={r['id'] for r in after} or
                    {r['id'] for r in after if r['selected']}!=originals|{append} or
                    not any(r['id']==append and r['eligible'] is True for r in after)):
                    raise ValueError('确认补号前，完整名单或该商品的授权与勾选结果已变化。')
            if not self._act('closeRoster',pid=pid,confirm=bool(append)):raise ValueError('不能核对该商品账号选择器的确认控件。')
            _wait(lambda:not self._act('rosterOpen'),'账号选择器未关闭。')
            return [r for r in rows if r['selected']]
        finally:
            if self._act('rosterOpen'):self._act('closeRoster',pid=pid,confirm=False)

    def snapshot(self):
        base=self._base()
        values=base['values']
        required_fields={'投放日预算','综合营销ROI目标','计划名称','联盟合作达人自动投','含达人佣金出价'}
        if not base.get('formal'):required_fields.add('开启智能防停投')
        if (not required_fields<=values.keys()
                or not values['计划名称']['value'] or any(not re.fullmatch(r'[0-9]+(?:\.[0-9]+)?',str(values[k]['value']))
                for k in ('投放日预算','综合营销ROI目标'))):
            raise ValueError('原计划名称、日预算、ROI、达人联投、含佣及预算追加控件不能全部核实。')
        timing=[k for k,v in values.items() if k in ('从今日起长期投放','设置开始和结束日期','长期投放','长期','自定义时间','指定时间','设置结束日期','指定日期')
                and v['value'] is True]
        if len(timing)!=1:raise ValueError('不能识别原计划日期模式。')
        if timing[0] not in ('从今日起长期投放','长期投放','长期') and any(not re.fullmatch(
                r'\d{4}[-/]\d\d[-/]\d\d(?:\s+\d\d:\d\d(?::\d\d)?)?',str(values.get(k,{}).get('value','')))
                for k in ('请选择开始日期','请选择结束日期')):
            raise ValueError('当前计划的起止日期不能完整核实。')
        state=base['state'] or (getattr(self,'list_state',[]) if base.get('formal') is True else [])
        if len(state)!=1 or state[0] not in _PLAN_STATES:
            raise ValueError('原计划投放/暂停状态没有明确回显。')
        products={}
        for product in base['products']:
            pid=product['pid'];authors=self._roster(pid);materials={}
            for author in authors:
                materials[author['id']]=ProductMaterials(self.page,pid,author,authors,self.guard).assets()
            if product['count']!=sum(len(a[k]) for a in materials.values() for k in ('videos','images','posts')) or product['titles']!=sum(len(a['titles']) for a in materials.values()):
                raise ValueError('原计划各号素材分项与商品主表不一致。')
            products[pid]=materials
        def _stable(b):return self._core(b)
        if _stable(self._base())!=_stable(base):raise ValueError('读取原计划时设置或商品已变化。')
        return dict(products=products,settings=dict(fields=values,sections=base['sections']),state=_PLAN_STATES[state[0]])

    def append_author(self,pid,target,previous):self._roster(pid,target,previous)
    def _material(self,pid,target):
        authors=self._roster(pid)
        matches=[a for a in authors if a['id']==target and a['eligible'] is True]
        if len(matches)!=1:raise ValueError('目标号在该商品下的授权不可核实。')
        return ProductMaterials(self.page,pid,matches[0],authors,self.guard)

    def target_library(self,pid,target):return self._material(pid,target).videos()['video_ids']
    def append_videos(self,pid,target,available,expected):
        result=self._material(pid,target).videos(add=True,expected=available)
        if result['selected_ids']!=expected:raise ValueError('新增作品并集回读失败。')
    def save_button(self):
        if not self._act('identity')['save_enabled']:raise ValueError('当前已有计划的保存修改按钮不可用。')
        return self._act('signature')
    def save(self,control):
        if not control or self.save_button()!=control or not self._act('save',signature=control):raise ValueError('原计划保存控件或会话已发生变化。')


def existing_editor(page):
    def factory(ident,mode):
        if mode=='fresh_read':
            class Formal:
                def snapshot(self):
                    with page.session.page('qianchuan',PLANS,ident['advertiser_id']) as (new_page,_):
                        return DOMEditor(new_page,ident,'fresh_read').snapshot()
            return Formal()
        return DOMEditor(page,ident,mode)
    return ExistingEditor(factory)

