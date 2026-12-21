"""Read candidates for an exact product on a disposable, never-shown official form.

No account checkbox, campaign save/publish button, existing campaign, or
nonpublic data endpoint is used by this adapter.
"""
import re
import time
import uuid
from urllib.parse import urlsplit

from qianchuan_dedicated import PRODUCT,QC,owner
from qianchuan_webview2 import SessionError
from qianchuan_step_progress import report_step

# Vue can keep a freshly opened drawer at its enter-from transform in a hidden WebView.
# Closing drawers may retain the old enter-from token, so the active transition matters.
LAYER_ACTIVE_JS=r"""(e,blocking=false,released=false)=>{
 if(!e || e.closest('[hidden],[aria-hidden=true],[inert]') || !e.getClientRects().length)return false;
 const root=e.closest('.ovui-drawer,.aurora-qc-drawer,.arco-drawer,.auxo-drawer,.ant-drawer,.ovui-modal,.ovui-dialog,.aurora-qc-modal,.arco-modal,.auxo-modal,.ant-modal')||e;
 const style=getComputedStyle(root),r=root.getBoundingClientRect();
 if(root.closest('[hidden],[aria-hidden=true],[inert]') || style.display==='none' || style.visibility==='hidden' ||
    style.visibility==='collapse' || !(r.width>0 && r.height>0))return false;
 const inView=r.left<innerWidth && r.right>0 && r.top<innerHeight && r.bottom>0;
 const classes=[...root.classList];
 const entering=classes.some(s=>s.endsWith('-enter-active'));
 const leaving=classes.some(s=>s.endsWith('-leave-active')||s.endsWith('-leave-to'));
 if(leaving){
   if(!blocking || !inView)return false;
   if(released && style.pointerEvents==='none'){
     const hit=node=>{
       const box=node.getBoundingClientRect(),x=(Math.max(box.left,0)+Math.min(box.right,innerWidth))/2,
             y=(Math.max(box.top,0)+Math.min(box.bottom,innerHeight))/2,target=document.elementFromPoint(x,y);
       return target && root.contains(target);
     };
     if(!hit(root) && ![...root.querySelectorAll('button,[role=button],input')].some(hit))return false;
   }
   return true;
 }
 if(entering)return true;
 return inView;
}"""

# Used by the read-only picker, the new draft and the existing plan editor so that a
# positive result can be rechecked on the same account row immediately before a click.
_AUTHOR_ROW_JS=r"""(row,selectedCount,picker)=>{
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
}"""

AUTHOR_PICKER_JS=r"""(p,a)=>{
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
 const readRow="""+_AUTHOR_ROW_JS+r""";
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
}"""

_DOM=r"""a=>{
 if(a.search_key){
   const url=new URL(location.href),owners=url.searchParams.getAll('aavid');
   if(url.origin!==a.origin||url.pathname.replace(/\/$/,'')!==a.route||owners.length!==1||owners[0]!==a.account)
     return {wrong_surface:true};
 }
 const show=e=>e&&e.getClientRects().length&&!e.closest('[hidden],[aria-hidden=true],[inert]')&&getComputedStyle(e).visibility!=='hidden';
 const overlay='[role=dialog],[role=alertdialog],[aria-modal=true],dialog[open],.ovui-drawer,.aurora-qc-drawer,.arco-drawer,.ant-drawer';
 const mainElement=e=>!e.closest(overlay+',.recommend-product-container,.recommend-product-list,[aria-label="推荐商品"],[aria-label="猜你喜欢"]');
 const layerActive="""+LAYER_ACTIVE_JS+r""";
 const openSurface=e=>{
   const root=e.closest(overlay);
   return !root||layerActive(root);
 };
 const get=(r,s)=>[...r.querySelectorAll(s)].filter(show);
 const norm=s=>(s||'').replace(/\s+/g,' ').trim();
 const text=e=>norm(e.innerText||e.textContent);
 const compact=s=>norm(s).replace(/\s+/g,'');
 const lines=e=>(e.innerText||'').split(/\n+/).map(norm).filter(Boolean);
 const name=e=>norm(e.getAttribute('aria-label')||e.innerText||e.getAttribute('title')||'');
 const enabled=e=>!!e&&!e.disabled&&e.getAttribute('aria-disabled')!=='true'&&
    !e.closest('[disabled],[aria-disabled=true],.ant-pagination-disabled,.ant-checkbox-disabled,.arco-checkbox-disabled,.auxo-checkbox-disabled,.ovui-checkbox--disabled');
 const unique=es=>es.length===1?es[0]:null;
 const buttons=(root,label)=>get(root,'button,[role=button]').filter(e=>name(e)===label);
 const exact=(root,word)=>get(root,'h1,h2,h3,h4,span,div,label,p,strong,th,legend,[role=heading]')
      .filter(e=>text(e)===word&&!Array.from(e.children).some(c=>text(c)===word));
 const boxes=row=>{
   const inputs=[...row.querySelectorAll('input[type=checkbox]')].filter(e=>show(e)||
     Array.from(e.labels||[]).some(label=>row.contains(label)&&show(label)));
   return inputs.length?inputs:get(row,'[role=checkbox]')
 };
 const checked=e=>e.matches('input')?e.checked:e.getAttribute('aria-checked')==='true'?true:e.getAttribute('aria-checked')==='false'?false:null;
 const rows=r=>get(r,'tr,[role=row]');
 const cells=r=>[...r.children].filter(e=>e.matches('td,[role=cell],[role=gridcell]'));
 const body=document.body,countMatches=(s,re)=>[...s.matchAll(re)].map(m=>Number(m[1].replace(/,/g,'')));
 const ids=s=>Array.from(s.matchAll(/(?:^|[\s｜|])(?:商品\s*)?ID\s*[:：]\s*([1-9]\d{5,19})(?![a-z0-9_.．…])/ig),m=>m[1]);
 const productTableRow=()=>unique(rows(body).filter(r=>mainElement(r)&&cells(r).length&&[...new Set(ids(text(cells(r)[0])))].join(',')===a.product
    && ['添加自选素材','管理抖音号','管理手动添加抖音号','手动添加抖音号'].some(b=>buttons(r,b).length===1)));
 const fieldLabel=e=>compact(e.placeholder||e.getAttribute('aria-label')||'').toLowerCase();
 const modeText=e=>compact(e?.getAttribute('aria-valuetext')||e?.textContent||e?.value||'').toLowerCase();
 const idMode=e=>['商品id','id'].includes(modeText(e)),nameMode=e=>['商品名称','名称'].includes(modeText(e));
 const pickerFor=f=>{
   for(let p=f?.parentElement;p&&p!==body;p=p.parentElement){
     if(/已选\s*[:：]?\s*\d+\s*\/\s*30/.test(p.innerText)&&buttons(p,'下一步').length===1)return p
   }
   return null
 };
 const openSlot=Symbol.for('aixkom.qianchuan.goodsOpening');
 const opening=document[openSlot],sameOpening=!!a.search_key&&opening?.key===a.search_key&&
   opening.product===a.product&&opening.account===a.account;
 const enteringProductField=field=>{
   if(openSurface(field))return true;
   const shell=field.closest(overlay);
   // A background WebView can mount the complete picker outside its viewport and
   // never run the entrance animation. Only accept the drawer from this exact click.
   return !!(sameOpening&&shell&&!opening.before.has(shell)&&!Array.from(shell.classList).some(c=>/-leave(?:-|$)/.test(c))&&
     pickerFor(field)&&shell.contains(pickerFor(field)));
 };
 const productField=()=>{
   const fields=get(body,'input').filter(enteringProductField).filter(e=>{
     const label=fieldLabel(e);
     if(/(?:商品名称(?:[\/／]|或)(?:商品)?id|商品id(?:[\/／]|或)名称|^(?:请输入|输入|搜索)?商品(?:名称|id)(?:搜索|查询|[，,]?回车搜索)?$)/.test(label))return true;
     if(!/^(?:请输入(?:关键词|关键字|商品信息|搜索内容|id)?|搜索关键词)$/.test(label))return false;
     const p=pickerFor(e);
     return p && (get(p,'select').some(s=>Array.from(s.options).some(idMode)&&Array.from(s.options).some(nameMode))||
       get(p,'[role=combobox],button[aria-haspopup=listbox]').some(t=>t!==e&&(idMode(t)||nameMode(t))));
   });
   return unique(fields.filter(pickerFor))||unique(fields)
 };
 const heading=unique(exact(body,'选择要投放的商品').filter(mainElement)),hasMain=!!heading;
 const format=/^已添加[：:](\d+)\/30$/;
 const countNodes=get(body,'p,span,div,strong,small').filter(e=>mainElement(e)&&format.test(compact(e.textContent))
    &&format.test(compact(text(e)))&&![...e.children].some(c=>show(c)&&format.test(compact(text(c)))));
 let group=heading?.parentElement;
 while(group&&group!==body&&!countNodes.some(n=>group.contains(n)))group=group.parentElement;
 const scopedCounts=countNodes.filter(n=>group?.contains(n));
 const added=scopedCounts.map(n=>Number(compact(text(n)).match(format)[1]));
 const empty=hasMain&&added.length===1&&added[0]===0;
 const onlyOne=hasMain&&added.length===1&&added[0]===1&&!!productTableRow();
 const panel=(heading,condition)=>{
  const anchor=unique(exact(body,heading).filter(openSurface));if(!anchor)return null;
  for(let p=anchor.parentElement;p&&p!==body;p=p.parentElement){
    if(condition(p))return p;
  }
  return null
 };
 const goodsPanel=()=>pickerFor(productField());
 const authors=()=>panel('为商品添加抖音号',p=>/当前商品已选\s*[：:]\s*\d+\s*\/\s*30/.test(p.innerText)
     && get(p,'table,[role=table],[role=grid]').length>0);
 const count=(p,re)=>{const s=countMatches(norm(p.innerText),re);return s.length===1?s[0]:null};
 const searchSlot=Symbol.for('aixkom.qianchuan.goodsSearch');
 const prior=document[searchSlot];
 const sameSearch=!!a.search_key&&prior?.key===a.search_key&&prior.product===a.product;
 const serviceAlert=()=>get(body,'[role=alert],.oc-msg-error,.ovui-message--error,.aurora-qc-message-notice-error').find(e=>
   !e.closest('.card-product-item,tr,[role=row]')&&/网络(?:异常|错误|连接失败)|服务(?:暂不可用|繁忙)|请求(?:频繁|过于频繁|失败)|登录(?:已过期|失效)/.test(text(e)));
 const blockedOutside=field=>get(body,overlay+',.ovui-modal,.ovui-dialog,.aurora-qc-modal,.arco-modal,.auxo-modal,.ant-modal,.auxo-drawer')
    .some(layer=>layerActive(layer,true)&&!(field&&layer.contains(field)))||
    !!get(body,'input[type=password],input[autocomplete=one-time-code]').length;
 const mainHasProducts=()=>rows(body).some(row=>mainElement(row)&&cells(row).length&&ids(text(cells(row)[0])).length);
 const entryButton=()=>empty&&!mainHasProducts()&&unique(buttons(body,'添加商品').filter(mainElement));
 const emptyFormButton=()=>sameSearch&&!productField()&&!authors()&&!serviceAlert()&&!blockedOutside(null)&&entryButton();
 const allLayers=()=>get(body,overlay+',.ovui-modal,.ovui-dialog,.aurora-qc-modal,.arco-modal,.auxo-modal,.ant-modal,.auxo-drawer');
 const newLayers=()=>sameOpening?allLayers().filter(p=>!opening.before.has(p)): [];
 const openingState=()=>{
   const alert=serviceAlert();
   if(alert)return {kind:'service_failure',reason:text(alert).slice(0,110)};
   if(get(body,'input[type=password],input[autocomplete=one-time-code]').length)return {kind:'login_required'};
   const field=productField(),panel=pickerFor(field);
   if(blockedOutside(field))return {kind:'blocked'};
   if(!empty||mainHasProducts())return {kind:'changed'};
   if(field&&panel&&enabled(field)&&!field.readOnly&&count(panel,/已选\s*[:：]?\s*(\d+)\s*\/\s*30/g)===0&&
      !newLayers().some(layer=>!layer.contains(field)&&!layer.contains(panel)))return {kind:'ready'};
   const button=entryButton();
   if(!sameOpening||opening.button!==button||opening.heading!==heading||opening.counter!==scopedCounts[0]||
      !enabled(button))return {kind:'changed'};
   if(field||newLayers().length||get(group||body,'[aria-busy=true],[role=progressbar],.ant-spin-spinning,.arco-spin-loading,.auxo-spin-spinning').length)
     return {kind:'pending'};
   return {kind:'unchanged',repeat:opening.repeat};
 };
 const openEntry=(button,repeat)=>{
   if(!a.search_key||!enabled(button))return false;
   document[openSlot]={key:a.search_key,product:a.product,account:a.account,button,heading,
     counter:scopedCounts[0],before:new Set(allLayers()),repeat};
   return fire(button);
 };
 const identity=e=>text(e).match(/^(?:商品\s*)?ID\s*[:：]\s*([1-9]\d{5,19})$/i)?.[1];
 const idLabels=p=>get(p,'span,div,p,td,dd,a,label,[role=cell]').filter(e=>
   identity(e)&&!Array.from(e.children).some(c=>show(c)&&identity(c)));
 const goodsFilter=(p,caption)=>{
   const label=unique(get(p,'label').filter(e=>compact(e.innerText)===caption));
   return label&&unique(boxes(label));
 };
 const candidate=(p,onlyEligible,onlyRecommended)=>{
   const selected=count(p,/已选\s*[:：]?\s*(\d+)\s*\/\s*30/g);
   const total=count(p,/共\s*([\d,]+)\s*条(?:记录|数据)?/g);
   const loading=!!get(p,'[aria-busy=true],[role=progressbar],.ant-spin-spinning,.arco-spin-loading,.auxo-spin-spinning').length||
      get(p,'.oc-loading.loading-image .oc-loading-icon').some(icon=>{
        const wrap=icon.closest('.oc-loading');
        return wrap.matches('.loading-image')&&/共\s*[\d,]+\s*条记录/.test(text(wrap));
      });
   if(loading)return {kind:'loading',selected,total};
   const cards=get(p,'.card-container > .card-product-item');
   const source=cards.length?cards:get(p,'tr,[role=row],[role=listitem],[data-row-key]');
   const records=source.map(row=>{
     if(cards.length){
       const fields=get(row,'.product-info .product-id');
       return {row,values:fields.map(identity),controls:unique(get(row,'.product-info .radio'))};
     }
     const labels=idLabels(row);
     return {row,values:labels.length?labels.map(identity):ids(text(row)),controls:row};
   }).filter(r=>r.values.length);
   const entries=records.filter(r=>!records.some(child=>child!==r&&r.row.contains(child.row)));
   const found=entries.filter(r=>r.values.includes(a.product));
   if(found.length>1)return {kind:'duplicate',selected,total};
   if(!found.length){
      if(total===0&&selected===0&&onlyEligible===false&&onlyRecommended===false&&!cards.length&&!entries.length){
        const notice=unique(get(p,'.list-empty-update.list-empty-update-qianchuan .empty-content').filter(
          e=>!e.closest('.card-product-item,tr,[role=row],[role=listitem]')));
        const parts=notice?lines(notice):[];
        const id=parts[0]?.match(/^未找到商品[（(]ID[：:]\s*([1-9]\d{18})[）)][，,]\s*原因如下[：:]$/)?.[1];
        if(id&&id!==a.product)return {kind:'notice_mismatch',selected,total};
        if(id===a.product){
          const body=parts.slice(1);
          const numbered=body.length>=2&&body.length%2===0&&body.every(
            (line,i)=>i%2!==0||line===String(i/2+1)+'、');
          const reasons=numbered?body.filter((_,i)=>i%2===1):body.length===1?body:[];
          const officialDenial=line=>/^商品为(?:非卖品|奖品)[，,]\s*暂不支持投放[。！]?$/.test(line)||
            /^商品详情内容缺失[，,]\s*暂不支持推广[，,]\s*请前往「抖店-商品管理」中进行补充[。！]?$/.test(line);
          const confirmed=reasons.length>0&&reasons.every(officialDenial)&&new Set(reasons).size===reasons.length;
          const reason=(numbered?reasons.map((r,i)=>body[2*i]+r):body).join(' ').slice(0,250);
          return {kind:confirmed?'unavailable':'notice_unverified',selected,total,reason};
        }
      }
      const emptyMarker=/^(?:暂无数据|暂无(?:可选|可投放|符合条件的|匹配的)?商品|暂无搜索结果|没有搜索结果|未找到(?:相关|匹配的|符合条件的)?商品)[。！]?$/;
      const officialText='暂无可选择的商品，可点击查看全部可投商品';
      const official=get(p,'.recommend-product-empty-container').some(e=>compact(text(e))===officialText);
      const marker=official?officialText:lines(p).find(s=>emptyMarker.test(s));
      return {kind:total===0&&!cards.length&&!entries.length&&marker?'empty':total>0&&entries.length?'different':'unread',
              selected,total,marker:marker||''};
   }
   const {row:r,values,controls}=found[0];
   if(values.length!==1||values[0]!==a.product)return {kind:'ambiguous',selected,total};
   // The drawer briefly shows zero or the unfiltered store total before the exact query resolves.
   if(total!==1||entries.length!==1||(cards.length&&cards.length!==1))return {kind:'unread',selected,total,
      reason:'已看到本款完整 ID，官方结果总数为'+(total===null?'待回显':total)+'，当前可识别商品行有 '+entries.length+' 条'};
   const box=controls&&unique(boxes(controls));
   const reason=lines(r).find(s=>/^(?:商品不可投放|商品不可投|不可投放|不可投|该商品暂不可投放|商品已下架|已下架|库存不足|无货)(?:[：:].{1,60})?$/.test(s));
   if((box&&!enabled(box))||(!box&&reason&&r.getAttribute('aria-disabled')==='true'))
      return {kind:'unavailable',selected,total,reason:reason||'商品勾选框已禁用'};
   if(!box||typeof checked(box)!=='boolean')return {kind:'unread',selected,total,
      reason:'已找到本款唯一的商品行，尚未读到该行明确的勾选框和状态'};
   return {kind:'match',selected,total,box,checked:checked(box),enabled:true}
 };
 const fire=e=>{if(!enabled(e))return false;e.click();return true};
 const prepareMode=(p,f)=>{
   const selects=get(p,'select').filter(e=>Array.from(e.options).some(idMode)&&Array.from(e.options).some(nameMode));
   if(selects.length){
     const s=unique(selects),option=s&&unique(Array.from(s.options).filter(idMode));
     if(!s||!option)return 'unknown';
     if(s.selectedOptions[0]===option)return 'ready';
     if(!enabled(s)||option.disabled)return 'unknown';
     Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype,'value').set.call(s,option.value);
     s.dispatchEvent(new Event('change',{bubbles:true}));return 'changing';
   }
   const toggles=get(p,'[role=combobox],button[aria-haspopup=listbox]').filter(e=>e!==f&&(idMode(e)||nameMode(e)));
   if(toggles.length){
     const toggle=unique(toggles);if(!toggle)return 'unknown';
     if(idMode(toggle))return 'ready';
     const linked=document.getElementById(toggle.getAttribute('aria-controls')||'');
     const list=linked&&show(linked)?linked:unique(get(p,'[role=listbox]'));
     if(list){const option=unique(get(list,'[role=option]').filter(idMode));return option&&fire(option)?'changing':'unknown'}
     if(toggle.getAttribute('aria-expanded')!=='true'&&enabled(toggle))toggle.click();
     return 'changing';
   }
   return fieldLabel(f).includes('id')?'ready':'unknown';
 };
 if(a.op==='state'){return {empty,hasMain,onlyOne,products:!!goodsPanel(),accounts:onlyOne&&!!authors()}}
 if(a.op==='opening')return openingState();
 if(a.op==='openProducts'){
   if(productField()||authors()||serviceAlert()||blockedOutside(null))return false;
   return openEntry(entryButton(),false);
 }
 if(a.op==='retryOpening'){
   if(!sameOpening||opening.repeat||openingState().kind!=='unchanged')return false;
   return openEntry(opening.button,true);
 }
 if(a.op==='reopenProducts')return openEntry(emptyFormButton(),true);
 if(a.op==='prepareMode'){
   const p=goodsPanel(),f=productField();
   return empty&&p&&f?prepareMode(p,f):'unknown';
 }
 if(a.op==='setProduct'){
   const f=productField();if(!empty||!goodsPanel()||!enabled(f)||f.readOnly)return false;
   const set=Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set;
   set.call(f,a.product);f.dispatchEvent(new Event('input',{bubbles:true}));f.dispatchEvent(new Event('change',{bubbles:true}));
   return f.value===a.product
 }
 if(a.op==='submitSearch'){
   const p=goodsPanel(),f=productField();
   if(!empty||!p||!f||f.value!==a.product)return false;
   const remember=()=>{if(a.search_key)document[searchSlot]={key:a.search_key,product:a.product,field:f,drawer:f.closest(overlay)}};
   for(let root=f.parentElement;root&&p.contains(root);root=root.parentElement){
     const controls=get(root,'button,[role=button]').filter(e=>['搜索','查询','搜索商品','search'].includes(name(e).toLowerCase())||
       (!name(e)&&e.querySelector('[data-icon=search],[aria-label=search],[aria-label=搜索]')));
     if(controls.length){const control=unique(controls);if(!enabled(control))return false;remember();return fire(control)}
     if(root===p)break
   }
   if(f.form&&!p.contains(f.form))return false;
   remember();
   for(const type of ['keydown','keyup'])f.dispatchEvent(new KeyboardEvent(type,
     {key:'Enter',code:'Enter',keyCode:13,which:13,bubbles:true,cancelable:true}));
   return true
 }
 if(['baseline','result','candidate','selectProduct','next','expandProducts','restoreProductFilter'].includes(a.op)){
   const f=productField(),p=pickerFor(f);
   if(a.op==='result'){
     const service=serviceAlert();
     if(service)return {kind:'service_failure',reason:text(service).slice(0,110)};
     if(sameSearch&&f&&p&&blockedOutside(f))return {kind:'scope_lost'};
     if(!empty||!p||!f){
       const add=emptyFormButton();
       if(add&&enabled(add))return {kind:'picker_closed'};
       const original=sameSearch&&prior.field,drawer=original&&prior.drawer;
       if(drawer?.isConnected&&original?.isConnected&&drawer.contains(original)&&show(original)&&layerActive(drawer)&&
          original.value===a.product&&hasMain&&!added.some(n=>n>0)&&!mainHasProducts()&&!blockedOutside(original)&&
          count(drawer,/已选\s*[:：]?\s*(\d+)\s*\/\s*30/g)===0)
         return {kind:'bound_drawer_changed',query_bound:true,selected:0};
       return {kind:'scope_lost'};
     }
     if(f.value!==a.product)return {kind:f.value===''&&count(p,/已选\s*[:：]?\s*(\d+)\s*\/\s*30/g)===0?'input_reset':'scope_changed'};
   }
   if(!empty||!p||!f||(a.op!=='baseline'&&f.value!==a.product))return null;
   if(sameSearch&&['selectProduct','next'].includes(a.op)&&blockedOutside(f))return false;
   const eligible=goodsFilter(p,'只看可投商品'),recommended=goodsFilter(p,'只看跑量优选商品');
   const onlyEligible=eligible?checked(eligible):null,onlyRecommended=recommended?checked(recommended):null;
   const {box,...data}=candidate(p,onlyEligible,onlyRecommended);
   if(a.op==='baseline'||a.op==='result')return {...data,onlyEligible,onlyRecommended,query_bound:f.value===a.product};
   if(a.op==='expandProducts')return data.kind==='empty'&&data.total===0&&data.selected===0&&onlyEligible===true&&onlyRecommended===false&&fire(eligible);
   if(a.op==='restoreProductFilter')return data.selected===0&&onlyEligible===false&&onlyRecommended===false&&fire(eligible);
   if(a.op==='candidate')return data.kind==='match'?data:null;
   if(data.kind!=='match')return false;
   if(a.op==='selectProduct')return data.selected===0&&data.checked===false&&fire(box);
   return data.selected===1&&data.checked===true&&fire(unique(buttons(p,'下一步')))
 }
 if(a.op==='openAccounts'){
    if(!onlyOne||authors())return false;
    const row=productTableRow();
    const allowed=['管理抖音号','管理手动添加抖音号','手动添加抖音号','添加抖音号'];
    return fire(unique(get(row,'button,[role=button]').filter(b=>allowed.includes(name(b)))))
 }
 if(['read','nextAccounts','firstAccounts'].includes(a.op)){
   const picker="""+AUTHOR_PICKER_JS+r""";
   return onlyOne?picker(authors(),a):null;
 }
 return null
}"""


PRODUCT_SEARCH_TIMEOUT=10
PRODUCT_PICKER_OPEN_WAIT=7


def _opening_state(op):
    state=op('opening') or {}
    if state.get('kind')=='service_failure':
        raise SessionError('千川选品服务返回异常。'+state['reason'],code='picker_service_error',kind='qianchuan')
    if state.get('kind')=='login_required':
        raise SessionError('打开选品面板时，千川要求重新登录。',code='login_required',kind='qianchuan')
    return state


def _await_product_drawer(op,product,account):
    for attempt in range(2):
        deadline=time.monotonic()+PRODUCT_PICKER_OPEN_WAIT
        unchanged_since=None
        while True:
            state=_opening_state(op)
            kind=state.get('kind')
            if kind=='ready':
                return
            now=time.monotonic()
            if kind!='unchanged':
                unchanged_since=None
            elif unchanged_since is None:
                unchanged_since=now
            if now>=deadline:
                break
            time.sleep(.15)
        stable=unchanged_since is not None and now-unchanged_since>=min(.45,PRODUCT_PICKER_OPEN_WAIT/2)
        if stable and state.get('repeat') is True:
            error=SessionError(f'商品 {product} 的选品面板在同一投放户的空白草稿中两次未打开，本款尚未提交。',
                               code='product_search_unverified',kind='qianchuan')
            error.account_id,error.product_id=account,product
            raise error
        if attempt or not stable or not op('retryOpening'):
            break
    reason={'blocked':'页面出现其他尚未核实的面板或弹窗',
            'pending':'选品面板仍在加载，搜索控件尚未就绪'}.get(kind,'原空白商品表单或入口已变化')
    raise SessionError('打开选品面板后，'+reason+'，请核对专用窗口。',
                       code='product_search_unverified',kind='qianchuan')


def _find_product(op,pid,before,submitted,*,expanded=False):
    started=time.monotonic()
    deadline=started+PRODUCT_SEARCH_TIMEOUT
    slow_deadline=deadline+PRODUCT_SEARCH_TIMEOUT
    restored=False
    observed_loading=expanded and (before or {}).get('kind')=='loading'
    saw_goods=bool((before or {}).get('total'))
    last=None
    since=time.monotonic()
    while True:
        state=op('result') or {}
        if expanded and state.get('kind') not in ('service_failure','picker_closed','scope_lost','bound_drawer_changed') and (
                state.get('onlyEligible') is not False or state.get('onlyRecommended') is not False):
            state={'kind':'scope_changed'}
        now=time.monotonic()
        if state!=last:
            last=state
            since=now
        kind=state.get('kind')
        if kind=='service_failure' or kind=='notice_unverified' and re.search(r'网络异常|(?:查询|服务)繁忙|请求频繁',state.get('reason','')):
            raise SessionError('千川选品服务返回异常。'+state['reason'],code='picker_service_error',kind='qianchuan')
        if kind=='picker_closed' and submitted and now-since>=.45:
            error=SessionError(f'商品 {pid} 的选品抽屉在搜索后已关闭，已回读本投放户的空白商品表单。',
                               code='product_search_unverified',kind='qianchuan')
            error.picker_closed=True
            raise error
        if kind=='input_reset' and not expanded and not restored and submitted and now-since>=.6:
            # The initial catalogue render can replace a just-filled input. Restore only
            # the same ID in the still-empty form, once. A different search is never overwritten.
            restored=True
            if op('prepareMode')=='ready' and op('setProduct'):
                submitted=op('submitSearch')
                deadline=min(slow_deadline,now+PRODUCT_SEARCH_TIMEOUT)
                continue
        if kind=='loading':
            observed_loading=True
        if state.get('total'):
            saw_goods=True
        if now-since>=.15:
            if kind=='match':
                return state
            if kind=='unavailable' and state.get('selected')==0:
                raise SessionError(f"商品 {pid} 在本投放户的选品列表中不可选。{state['reason']}。",
                                   code='product_unavailable',kind='qianchuan')
        if now>=deadline:
            # The official drawer can move through zero, the full store and loading again
            # before returning one item. Wait for that existing query without issuing it twice.
            index_visible=kind in ('different','unread') and state.get('query_bound') is True and (state.get('total') or 0)>1
            if deadline<slow_deadline and (kind=='loading' or index_visible or observed_loading and
                    kind not in ('empty','match') and now-since<min(3,PRODUCT_SEARCH_TIMEOUT)):
                deadline=slow_deadline
            else:
                break
        time.sleep(.15)
    if kind=='empty' and state.get('selected')==0 and now-since>=.45 and submitted and (observed_loading or saw_goods):
        return state
    reason={'duplicate':'同一完整商品 ID 出现了多个候选行','ambiguous':'同一候选项包含多个商品 ID',
            'different':'选品列表只显示了其他商品 ID','loading':'官方选品列表仍在加载',
            'notice_mismatch':'官方空结果说明中的商品 ID 与本次查询不同',
            'notice_unverified':'官方对本商品的说明为「'+str(state.get('reason') or '')+'」，本款当前可投状态仍待确认',
            'scope_changed':'选品筛选开关或搜索框中的完整商品 ID 已变化',
            'scope_lost':'官方表单或当前选品抽屉已变化，无法确认原搜索仍然有效',
            'bound_drawer_changed':'本款完整商品 ID 仍在原选品抽屉中，抽屉已选 0 款，但本商品的搜索控件或主表计数暂未读全',
            'input_reset':'官方已清空商品 ID 输入框，未取得对应搜索结果',
            'empty':'选品列表显示 0 条，但尚未核实本次查询已完成','unread':state.get('reason')}.get(kind)
    if not reason:
        total=state.get('total')
        reason=('官方计数为 0，未读到可核实的空结果文案' if total==0 else
                f'官方显示 {total} 条，未能同时核实目标商品和它的唯一勾选框' if total is not None else
                '未能同时核实目标商品、对应勾选框和结果数量')
    error=SessionError(f'商品 {pid} 的搜索结果待核对。{reason}。',code='product_search_unverified',kind='qianchuan')
    # Only a search still bound to this ID in the empty, identified product drawer can
    # be carried as a per-product failure. A changed route, login or stuck loader stays global.
    error.query_bound=bool(submitted) and state.get('query_bound') is True and kind in {
        'unread','empty','different','ambiguous','duplicate','notice_unverified','notice_mismatch','bound_drawer_changed'}
    raise error


def _explain_empty_product(op,pid,initial):
    if initial.get('onlyRecommended') is True:
        raise SessionError(f'商品 {pid} 在「只看跑量优选商品」筛选下为 0 条，全部商品范围尚未核实。',
                           code='product_search_unverified',kind='qianchuan')
    narrow=initial.get('onlyEligible') is True
    scope='「只看可投商品」' if narrow else '当前选品范围'
    summary=f'商品 {pid} 在{scope}中为 0 条。'
    if not narrow:
        raise SessionError(summary+f"官方显示「{initial['marker']}」。",code='product_no_match',kind='qianchuan')
    if initial.get('onlyRecommended') is not False or not op('expandProducts'):
        raise SessionError(summary+'尚未核实取消筛选后的商品状态。',code='product_search_unverified',kind='qianchuan')
    try:
        try:
            before=wait(lambda:(s if (s:=op('result')) and s.get('onlyEligible') is False and
                                s.get('onlyRecommended') is False else None),
                        '切换后未回显原商品 ID 或筛选开关。',timeout=3,code='product_search_unverified')
            # The filter change initiates a new search. Keep the exact ID in place and
            # also submit the search field, without clicking any result or "next".
            submitted=op('submitSearch')
            row=_find_product(op,pid,before,submitted,expanded=True)
        except SessionError as exc:
            if exc.code in ('product_unavailable','picker_service_error') or getattr(exc,'picker_closed',False):
                raise
            detail=SessionError(summary+str(exc),code='product_search_unverified',kind='qianchuan')
            detail.query_bound=getattr(exc,'query_bound',False)
            raise detail from exc
        if row['kind']=='empty':
            raise SessionError(summary+f"取消「只看可投商品」后按同一 ID 搜索仍为 0 条，官方显示「{row['marker']}」。",
                               code='product_no_match',kind='qianchuan')
        detail=SessionError(summary+'取消筛选后找到了完整商品 ID，官方尚未明确说明本款限制。',
                            code='product_search_unverified',kind='qianchuan')
        detail.query_bound=row.get('query_bound') is True
        raise detail
    finally:
        op('restoreProductFilter')


def open_account_picker(page,product_id,account,*,allow_existing=False,report=None):
    product=str(product_id)
    if not re.fullmatch(r'[1-9][0-9]{5,19}',product):raise ValueError('商品须提供完整数字 ID。')
    search_key=uuid.uuid4().hex
    def op(cmd):
        url=page.url()
        if owner(url)!=account or urlsplit(url).path.rstrip('/')!=PRODUCT:
            raise SessionError('专用页面的广告账户或商品乘方新建路径发生变化。')
        result=page.evaluate(_DOM,dict(op=cmd,product=product,search_key=search_key,account=account,origin=QC,route=PRODUCT))
        if isinstance(result,dict) and result.get('wrong_surface'):
            raise SessionError('专用页面的广告账户或商品乘方新建路径发生变化。')
        return result
    report_step(report,'opening_product')
    state=wait(lambda:(s if (s:=op('state')) and s.get('hasMain') else None),'专用页面未加载商品乘方选品控件，请核对广告账户权限。',
               code='product_search_unverified')
    if allow_existing and state['onlyOne']:
        report_step(report,'reading_accounts')
        if not state['accounts'] and not op('openAccounts'):
            raise SessionError('专用草稿已选中本商品，但未找到其抖音号选择器。',code='author_picker_unverified',kind='qianchuan')
        wait(lambda:op('state')['accounts'],'未能回读该商品的账号选择器。',code='author_picker_unverified')
        return op
    if not state['empty']:
        raise SessionError('千川在专用页面恢复了已有草稿，请从空白商品表单核对。',code='product_search_unverified',kind='qianchuan')
    if not state['products'] and not op('openProducts'):
        _opening_state(op)
        raise SessionError('未能在空白专用表单找到唯一「添加商品」入口。',code='product_search_unverified',kind='qianchuan')
    for attempt in range(2):
        _await_product_drawer(op,product,account)
        report_step(report,'searching_product')
        wait(lambda:op('prepareMode')=='ready','未能在官方选品框核实或选中「商品 ID」搜索方式。',code='product_search_unverified')
        before=op('baseline')
        if not op('setProduct'):
            raise SessionError('专用页面没有回显要查询的完整商品 ID。',code='product_search_unverified',kind='qianchuan')
        submitted=op('submitSearch')
        try:
            row=_find_product(op,product,before,submitted)
            if row['kind']=='empty':
                _explain_empty_product(op,product,row)
            break
        except SessionError as exc:
            if getattr(exc,'picker_closed',False):
                if attempt==0:
                    if op('reopenProducts'):
                        continue
                    raise SessionError('选品抽屉关闭后，原投放户的空白表单或可用入口发生变化，请核对当前页面。',
                                       code='product_search_unverified',kind='qianchuan') from exc
                exc=SessionError(f'商品 {product} 在同一空白表单重新搜索后，选品抽屉再次关闭，本款仍待核对。',
                                 code='product_search_unverified',kind='qianchuan')
                exc.query_bound=True
                exc.account_id,exc.product_id=account,product
                raise exc
            if exc.code in ('product_no_match','product_unavailable') or exc.code=='product_search_unverified' and getattr(exc,'query_bound',False):
                exc.account_id=account
                exc.product_id=product
            raise
    report_step(report,'selecting_product')
    if row['selected']!=0 or row['checked'] is not False or not op('selectProduct'):
        raise SessionError('商品的勾选状态或当前选择范围发生了变化。',code='product_search_unverified',kind='qianchuan')
    wait(lambda:(c:=op('candidate')) and c['checked'] and c['selected']==1,'本商品勾选未回读。',code='product_search_unverified')
    report_step(report,'reading_accounts')
    if not op('next'):
        raise SessionError('本商品的下一步选号入口不可用。',code='author_picker_unverified',kind='qianchuan')
    state=wait(lambda:(s if (s:=op('state')) and (s['accounts'] or s['onlyOne']) else None),
               '专用表单未回显唯一商品或抖音号选择器。',code='author_picker_unverified')
    if not state['accounts']:
        if not op('openAccounts'):
            raise SessionError('所选商品未公开可确认的抖音号选择入口。',code='author_picker_unverified',kind='qianchuan')
    wait(lambda:op('state')['accounts'],'本商品账号选择器未打开。',code='author_picker_unverified')
    return op


def wait(check,msg,timeout=7,*,code=''):
    deadline=time.monotonic()+timeout
    while time.monotonic()<deadline:
        value=check()
        if value:return value
        time.sleep(.15)
    raise SessionError(msg,code=code,kind='qianchuan' if code else '')


def read_accounts(page,product_id,account):
    op=open_account_picker(page,product_id,account)
    return read_picker(op,product_id,account)


def _account_page(op,previous=None,timeout=15,*,expected_page=None):
    deadline=time.monotonic()+timeout
    pending=None
    prior_handles=[r['id'] for r in previous['records']] if previous else None
    while time.monotonic()<deadline:
        data=op('read')
        if data and (expected_page is None or data.get('page')==expected_page):
            handles=[r['id'] for r in data['records']]
            if handles!=prior_handles:
                pending=data
                if handles:
                    return data
            else:
                # Changing the page indicator alone does not replace the previous rows.
                pending=None
        else:
            pending=None
        time.sleep(.25)
    # The picker can initially show a zero count and an empty placeholder while fetching the roster.
    if pending is not None and previous is None:
        return pending
    raise SessionError('抖音号候选分页没有刷新。' if previous else '未能核对账号候选总数、商品或当前筛选。',
                       code='author_picker_unverified',kind='qianchuan')


def first_account_page(op):
    current=_account_page(op)
    if not current.get('page') or current['page']==1:
        return current
    if not op('firstAccounts'):
        raise SessionError('抖音号选择器无法回到第 1 页核实完整名单。',code='author_picker_unverified',kind='qianchuan')
    return _account_page(op,current,expected_page=1)


def next_account_page(op,current):
    if not op('nextAccounts'):
        raise SessionError('专用选号面板无法翻到下一页。',code='author_picker_unverified',kind='qianchuan')
    expected=current['page']+1 if current.get('page') else None
    return _account_page(op,current,expected_page=expected)


def read_picker(op,product,account):
    page_data=first_account_page(op)
    total,selected=page_data['total'],page_data['selected']
    result={}
    by_handle={}
    duplicates=set()
    filtered=False
    reason='官方账号列表未读全。'
    while True:
        batch=page_data['records']
        filtered=filtered or page_data.get('filtered') is True
        if page_data['total']!=total or page_data['selected']!=selected:
            reason='翻页期间本商品的候选总数或已选数量发生变化，请重新读取。'
            for record in result.values():
                record.update(eligible=None,authorization_status='unverified',reason=reason)
            break
        for record in batch:
            handle=record['id']
            key=handle.casefold()
            if key in by_handle:
                duplicates.add(handle)
                result[by_handle[key]].update(eligible=None,authorization_status='unverified',reason='本商品的候选列表出现了重复抖音号 ID。')
            else:
                by_handle[key]=handle
                result[handle]=dict(record)
        if duplicates:
            reason='本商品的候选列表出现了重复抖音号 ID：'+'、'.join(sorted(duplicates))+'。'
            break
        if page_data['next'] is not True:
            roster_complete=not filtered and len(result)==total and (total!=0 or page_data.get('empty') is True)
            counted=sum(r['selected'] is True for r in result.values())
            missing=[r for r in result.values() if r['selected'] is None]
            if roster_complete and missing and selected-counted in (0,len(missing)):
                for record in missing:
                    record['selected']=selected>counted
                counted=selected
                missing=[]
            complete=roster_complete and counted==selected and not missing
            if filtered:
                reason='当前抖音号列表带有授权筛选，仅能核实出现在筛选结果中的候选号。'
            elif not total and not roster_complete:
                reason='官方计数暂为 0，账号选择器尚未回显空名单。'
            elif not roster_complete:
                reason=f'官方列出 {total} 个候选号，已辨认 {len(result)} 个不同的完整抖音号。'
                if len(result)<total:
                    reason+=' 仅以本次已读到的账号为准。'
            elif not complete:
                reason=f'已读完 {total} 个候选号，官方显示已选 {selected} 个，逐行确认勾选 {counted} 个。'
            return dict(product_id=product,account_id=account,accounts=list(result.values()),accounts_complete=complete,
                        roster_complete=roster_complete,selection_complete=complete,
                        message='已读完本商品的候选抖音号名单。' if complete else reason)
        if not batch or len(result)>=total:
            reason=f'账号列表显示共 {total} 个，已辨认 {len(result)} 个，数量与下一页状态不一致。'
            break
        try:
            page_data=next_account_page(op,page_data)
        except SessionError as exc:
            reason=str(exc)
            break
    return dict(product_id=product,account_id=account,accounts=list(result.values()),accounts_complete=False,
                roster_complete=False,selection_complete=False,message=reason)

