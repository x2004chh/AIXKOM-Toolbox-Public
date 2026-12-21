a=>{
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
 const picker=(p,a)=>{
 if(!p)return null;
 const visible=e=>!!e.getClientRects().length&&!e.closest('[hidden],[aria-hidden=true]')&&getComputedStyle(e).visibility!=='hidden';
 const get=(root,selector)=>[...root.querySelectorAll(selector)].filter(visible);
 const one=items=>items.length===1?items[0]:null;
 const text=e=>(e.innerText||'').trim();
 const field=one(get(p,'input').filter(e=>/抖音号名称或ID搜索/.test((e.placeholder||e.getAttribute('aria-label')||'').replace(/\s/g,''))));
 if(!field||field.value!==''||get(p,'[aria-busy=true],[role=progressbar],.ant-spin-spinning,.arco-spin-loading,.auxo-spin-spinning').length)return null;
 const count=re=>{const m=one([...p.innerText.matchAll(re)]);return m?Number(m[1].replace(/,/g,'')):null};
 const total=count(/共\s*([\d,]+)\s*条记录/g),selected=count(/当前商品已选\s*[：:]\s*(\d+)\s*\/\s*30/g);
 if(total===null||selected===null||selected>total||selected>30)return null;
 const enabled=e=>e&&!e.disabled&&!e.closest('[disabled],[aria-disabled=true],.ant-pagination-disabled,.arco-pagination-item-disabled,.ovui-page-turner__item--disabled,.ovui-checkbox--disabled');
 const click=e=>{if(!enabled(e))return false;e.click();return true};
 const matches=get(p,'button,li,a,[role=button]').filter(e=>
    /^(下一页|next page)$/i.test(e.getAttribute('title')||e.getAttribute('aria-label')||'')||e.matches('li.ant-pagination-next,.arco-pagination-item-next')||
    (e.matches('ul.ovui-page-turner>li.ovui-page-turner__item')&&e.querySelector(':scope > .ovui-page-turner__next-icon')));
 const next=one(matches.filter(e=>!matches.some(parent=>parent!==e&&parent.contains(e))));
 const active=one(get(p,'[aria-current=page],.ant-pagination-item-active,.arco-pagination-item-active,.ovui-pagination__item--active,ul.ovui-page-turner>li.ovui-page-turner__item--active'));
 const pager=active?.closest('ul,nav,[role=navigation],.ant-pagination,.arco-pagination,.ovui-pagination');
 const page=active&&/^[1-9]\d*$/.test(text(active))?Number(text(active)):null;
 if(a.op==='nextAccounts')return click(next);
 if(a.op==='firstAccounts'){
   const first=pager?get(pager,'button,li,a,[role=button]').filter(e=>text(e)==='1'):[];
   return page===1||click(one(first.filter(e=>!first.some(child=>child!==e&&e.contains(child)))));
 }
 const readRow=(row,selectedCount,picker)=>{
 const visible=e=>e&&e.getClientRects().length&&!e.closest('[hidden],[aria-hidden=true]')&&getComputedStyle(e).visibility!=='hidden';
 const one=items=>items.length===1?items[0]:null;
 const norm=s=>(s||'').replace(/\s+/g,' ').trim();
 const lines=e=>(e.innerText||'').split(/\n+/).map(norm).filter(Boolean);
 const cells=[...row.children].filter(e=>e.matches('td,[role=cell],[role=gridcell]')&&visible(e));
 const identities=[];
 for(const cell of cells){
   const words=lines(cell);
   const found=[];
   for(let n=1;n<words.length;n++){
     const hit=words[n].match(/^ID\s*[：:]\s*([^\s，,；;:：]{1,80})$/i);
     if(hit)found.push({id:hit[1],name:words[n-1],cell});
   }
   if(!found.length){
     const hit=norm(cell.innerText).match(/^(.+?)\s+ID\s*[：:]\s*([^\s，,；;:：]{1,80})$/i);
     if(hit)found.push({id:hit[2],name:hit[1],cell});
   }
   identities.push(...found);
 }
 const actor=one(identities);
 if(!actor||/…|\.\.\./.test(actor.id))return null;
 const inputs=[...row.querySelectorAll('input[type=checkbox]')].filter(e=>visible(e)||
    [...e.labels||[]].some(label=>row.contains(label)&&visible(label)));
 const box=one(inputs.length?inputs:[...row.querySelectorAll('[role=checkbox]')].filter(visible));
 const selected=box?.matches('input')?box.checked:box?.getAttribute('aria-checked')==='true'?true:box?.getAttribute('aria-checked')==='false'?false:null;
 const disabled=box&&(box.disabled||box.closest('[disabled],[aria-disabled=true],.ant-checkbox-disabled,.arco-checkbox-disabled,.auxo-checkbox-disabled,.ovui-checkbox--disabled'));
 // The official table also contains an authorization *type*, commission and channel
 // columns. Only the "授权状态" column describes whether this exact handle is authorized.
 const headerIndexes=root=>root?[...root.querySelectorAll('tr,[role=row]')].filter(visible).flatMap(r=>{
   const labels=[...r.children].filter(c=>c.matches('th,td,[role=columnheader],[role=cell],[role=gridcell]')).map(c=>norm(c.innerText));
   if(labels.length!==cells.length||!labels.includes('抖音号'))return [];
   return labels.flatMap((s,i)=>s==='授权状态'||s==='授权'?[i]:[]);
 }):[];
 const table=row.closest('table,[role=table],[role=grid]');
 const local=headerIndexes(table);
 const columns=[...new Set(local.length?local:headerIndexes(picker))];
 // Earlier small tables had an identity column and an unlabeled authorization column.
 const legacy=cells.length<=3&&!table?.querySelector('th,[role=columnheader]');
 const otherCells=cells.filter(c=>c!==actor.cell&&norm(c.innerText));
 const info=columns.length===1?[cells[columns[0]]]:
     !columns.length&&legacy&&otherCells.length===1?otherCells:[];
 const words=new Set(info.flatMap(c=>[
    ...lines(c),
    ...[...c.querySelectorAll('span,div,label,a,button,[role=status],[title],[aria-label]')].filter(visible).flatMap(n=>
        [norm(n.innerText),norm(n.getAttribute('title')),norm(n.getAttribute('aria-label'))])
 ]));
 const grantActions=[...words].some(s=>/^(?:可申请|申请(?:托管)?授权|发起(?:托管)?授权(?:申请)?|去申请|去授权|重新申请|申请中)$/.test(s));
 const denied=['无权限','授权失效','授权过期','未授权'].filter(w=>words.has(w));
 const needsGrant=grantActions||['未开启托管授权','待授权','授权申请中'].some(w=>words.has(w));
 const granted=words.has('授权生效');
 const deferred=words.has('投放即生效');
 const managed=words.has('已开启托管授权');
 const statusText=info.map(c=>lines(c).join(' / ')).filter(Boolean).join(' / ').slice(0,70);
 let eligible=null,authorization_status='unverified',reason=statusText?
   '此号的官方授权状态为「'+statusText+'」，尚未核实本商品可投。':'未读到此号在本商品下的官方授权状态。';
 if(granted&&(deferred||denied.length||needsGrant)||deferred&&managed&&(denied.length||needsGrant)){
   reason='此号的官方授权状态栏出现互相矛盾的状态。';
 }else if(needsGrant){
   eligible=false;authorization_status='requires_authorization';reason='此号仍需申请或完成授权。'+statusText+'。';
 }else if(denied.length){
   eligible=false;authorization_status='denied';reason='官方授权状态为「'+denied.join(' / ')+'」。';
 }else if(!box||selected===null){
   reason='未能核实此号的唯一勾选框及勾选状态。';
 }else if(disabled&&selectedCount>=30&&!selected){
   reason='当前商品已选满 30 个，无法核实此号是否可单独添加。';
 }else if(disabled&&!selected){
   eligible=false;authorization_status='unselectable';reason='官方已禁用此号在本商品下的勾选框。';
 }else if(granted||deferred&&managed){
   eligible=true;authorization_status=granted?'active':'managed';
   reason=(granted?'此号授权生效':'此号已开启托管授权，投放即生效')+(selected?'，已勾选用于本商品。':'，本商品的勾选框可用。');
 }else if(deferred){
   authorization_status='on_delivery';
   reason='官方显示「投放即生效」，尚未核实此号已有托管授权。';
 }
 return {id:actor.id,name:actor.name,eligible,authorization_status,reason,selected,box,mall:words.has('可投商城')};
};
 const records=get(p,'tr,[role=row]').map(row=>readRow(row,selected,p)).filter(Boolean);
 // The official count applies to the whole product. Once every selected handle is
 // visible on this page, any row with no checkbox here is necessarily unselected.
 if(records.filter(r=>r.selected===true).length===selected){
   for(const r of records)if(r.selected===null)r.selected=false;
 }
 if(a.op==='choose'){
   const target=one(records.filter(r=>r.id===a.handle));
   if(!target||target.eligible!==true||target.selected!==false||selected>=30)return false;
   if(!Array.isArray(a.previous)||a.previous.length!==selected||records.some(r=>r.selected!==a.previous.includes(r.id)))return false;
   return click(target.box);
 }
 if(a.op!=='read')return null;
 const bar=one(get(p,'.aweme-table-container .filter-bar-container'));
 const filtered=!!bar&&(/只看可投抖音号/.test(text(bar))&&get(bar,'input[type=checkbox],[role=checkbox]').some(
    e=>e.checked===true||e.getAttribute('aria-checked')==='true') ||
    !!text(bar).replace(/\s+|授权类型[:：]|授权状态[:：]|只看可投抖音号|请选择|全部/g,''));
 return {total,selected,records:records.map(({box,...record})=>record),next:next?enabled(next):null,page,filtered,
         empty:p.innerText.split(/\n+/).some(s=>['暂无数据','暂无抖音号'].includes(s.trim()))};
};
 return picker(p,a)
}