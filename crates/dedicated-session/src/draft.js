a=>{
 const url=new URL(location.href);
 if (url.origin!=='https://qianchuan.jinritemai.com' || url.pathname.replace(/\/$/,'')!=='/create-ad/overall-product' ||
     url.hash || [...url.searchParams.keys()].some(k=>k!=='aavid') ||
     url.searchParams.getAll('aavid').length!==1 || url.searchParams.get('aavid')!==a.account)
   return {error:'专用草稿操作期间官方账户或新建地址已改变。'};
 const compact=s=>String(s||'').replace(/\s/g,''), norm=s=>String(s||'').replace(/\s+/g,' ').trim();
 const show=e=>!!e.getClientRects().length && !e.closest('[hidden],[aria-hidden=true]') && getComputedStyle(e).visibility!=='hidden';
 const all=(r,sel)=>Array.from(r.querySelectorAll(sel)).filter(show);
 const one=arr=>arr.length===1?arr[0]:null;
 const text=el=>norm(el.innerText), label=el=>norm(el.getAttribute('aria-label') ||
   (el.getAttribute('aria-labelledby')||'').split(/\s+/).map(id=>document.getElementById(id)?.innerText||'').join(' ').trim() ||
   Array.from(el.labels||[]).map(n=>n.innerText).join(' ') || el.innerText || el.getAttribute('title') || el.placeholder);
 const enabled=el=>el && !el.disabled && !el.closest('[disabled],[aria-disabled=true],.ant-checkbox-disabled,.ant-pagination-disabled');
 const click=el=>{if(!enabled(el))return false;el.click();return true};
 const getbutton=(r,t)=>one(all(r,'button,[role=button]').filter(n=>label(n)===t));
 const flag=e=>!e?null:e.matches('input[type=radio],input[type=checkbox]')?e.checked:
   e.getAttribute('aria-checked')==='true'?true:e.getAttribute('aria-checked')==='false'?false:null;
 const body=document.body;
 const modal='[role=dialog],[role=alertdialog],[aria-modal=true],dialog[open],.ovui-drawer,.aurora-qc-drawer,.arco-drawer,.auxo-drawer,.ant-drawer,'+
   '.ovui-modal,.ovui-dialog,.aurora-qc-modal,.arco-modal,.auxo-modal,.ant-modal';
 const recommendation='[aria-label="猜你喜欢"],[aria-label="推荐商品"],.recommend-product-container,.recommend-product-list';
 const headingSelector='h1,h2,h3,h4,legend,label,span,div,p,[role=heading]';
 const leaves=(root,selector,accept)=>[...root.querySelectorAll(selector)].filter(e=>
   accept(norm(e.textContent))&&show(e)&&accept(text(e))&&![...e.children].some(c=>show(c)&&accept(text(c))));
 const productHeadings=leaves(body,headingSelector,s=>s==='选择要投放的商品').filter(e=>!e.closest(modal+','+recommendation));
 const panelFor=(name,marker)=>{
   const matches=new Set();
   for(const title of leaves(body,headingSelector,s=>s===name).filter(e=>!e.closest('button,[role=button],tr,[role=row]'))){
     const shell=title.closest(modal);
     for(let p=shell||title.parentElement;p&&p!==body;p=shell?null:p.parentElement){
       if(productHeadings.some(h=>p.contains(h)))break;
       const owned=t=>one(all(p,'button,[role=button]').filter(b=>label(b)===t && b.closest(modal)===shell));
       if(marker.test(text(p)) && owned('取消') && owned('确定')){matches.add(p);break}
     }
   }
   return matches;
 };
 const materialPanels=panelFor('添加自选素材',/全部商品共添加\s*[：:]/),videoPanels=panelFor('我的视频',/已选择\s*\d+\s*[：:]/);
 const mediaScopes=[...materialPanels,...videoPanels];
 const outside=e=>!e.closest(modal+','+recommendation)&&!mediaScopes.some(p=>p.contains(e));
 const heading=one(productHeadings.filter(outside));
 if(!heading)return {error:'草稿未回显唯一的「选择要投放的商品」区域。'};
 const countText=s=>/^已添加\s*[:：]\s*\d+\s*\/\s*30$/.test(s);
 const marks=leaves(body,headingSelector+',strong',countText).filter(outside);
 let section=heading.parentElement;
 const candidateRows=area=>all(area,'tr,[role=row]').filter(tr=>{
   if(!outside(tr))return false;
   const region=tr.closest('section,aside,[role=region]');
   if(region && !region.contains(heading) && all(region,'h1,h2,h3,h4,[role=heading]').some(h=>
       ['猜你喜欢','推荐商品','为你推荐'].includes(text(h))))return false;
   return [...tr.children].some(c=>c.matches('td,[role=cell],[role=gridcell]')) &&
     ['管理抖音号','管理手动添加抖音号','手动添加抖音号','添加抖音号','添加自选素材'].some(t=>
       all(tr,'button,[role=button]').some(b=>norm(b.getAttribute('aria-label')||b.innerText||b.title)===t));
 });
 while(section && section!==body && !(marks.some(m=>section.contains(m))&&candidateRows(section).length))
   section=section.parentElement;
 const mark=one(marks.filter(m=>section?.contains(m)));
 if(!mark || !/^已添加[:：]1\/30$/.test(compact(text(mark))))
   return {error:'草稿的已添加商品数尚未回显为 1/30。'};
 const row=one(candidateRows(section));
 if(!row)return {error:'已添加商品区未回显唯一带抖音号管理或自选素材控件的商品行。'};
 const cell=[...row.children].find(c=>c.matches('td,[role=cell],[role=gridcell]'));
 const ids=[...new Set([...text(cell).matchAll(/(?:^|[\s｜|])(?:商品\s*)?ID\s*[:：]\s*([1-9]\d{5,19})(?=$|[\s，,｜|;；）)】])/ig)].map(m=>m[1]))];
 if(ids.length!==1 || ids[0]!==a.pid)return {error:'草稿已添加行的完整商品 ID 与本款不符或无法确认。'};
 const onPage=(e,blocking=false,released=false)=>{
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
};
 const stamp=Symbol.for('aixkom.merchant.chengfang.publish');
 const attempt=window[stamp];
 const deliveryOps=['delivery_probe','delivery_confirm','delivery_cancel','delivery_cancelled'];
 const delivery=deliveryOps.includes(a.op);
 const sameAttempt=delivery && attempt && attempt.token===a.attempt && attempt.doc===document &&
   attempt.row===row && attempt.rowText===compact(text(row)) && attempt.pid===a.pid && attempt.owner===a.account;
 const conflictNotice='为保证乘方投放的唯一性，温馨提示您:乘方投放时，受互斥影响的放量投放-全域投放计划、控成本投放-全域投放计划将被删除（如有）。'+
   '同时小店随心推订单将被终止，终止后不可恢复。若当前商品和抖音号已在全域投放，也可前往全域升级为乘方计划，升级后原有全域计划投放数据不受影响。取消确认发布';
 const exactConflict=panel=>{
   if(!panel||!panel.matches(modal)||compact(text(panel)).replace(/：/g,':')!==conflictNotice)return false;
   const controls=all(panel,'button,[role=button]').filter(b=>b.closest(modal)===panel);
   const actions=controls.filter(b=>label(b)!=='' && !b.matches('.aurora-qc-modal-close'));
   return actions.length===2 && !!getbutton(panel,'取消') && !!getbutton(panel,'确认发布');
 };
 const headings=all(body,'h1,h2,h3,h4,span,div,p').filter(n=>text(n)==='为商品添加抖音号' &&
   onPage(n.closest(modal)||n) &&
   !Array.from(n.children).some(c=>text(c)==='为商品添加抖音号'));
 let picker=null;
 if(headings.length===1)for(let p=headings[0].parentElement;p && p!==body;p=p.parentElement){
   if(/当前商品已选\s*[:：]\s*\d+\s*\/\s*30/.test(text(p)) && p.querySelector('table,[role=table]')){picker=p;break}
 }
 const prompts=[
   {key:'auto_accounts',op:'confirm_auto_off',closed:'auto_off',name:'关闭联盟合作达人自动投确认框',
    title:s=>/^确定要关闭联盟合作达人自动投吗[?？]?$/.test(compact(s)),accept:'确认',cancel:'取消'},
   {key:'smart_coupon',op:'confirm_coupon_off',closed:'coupon_off',name:'关闭智能优惠券平台补贴确认框',
    title:s=>/^确定放弃智能优惠券专属的平台补贴吗[?？]?$/.test(compact(s)),accept:'仍要关闭',cancel:'再想想'}
 ];
 const exactPrompt=(d,s)=>leaves(d,headingSelector,s.title).length===1 && getbutton(d,s.accept) && getbutton(d,s.cancel) &&
   !prompts.some(other=>other!==s && leaves(d,headingSelector,other.title).length>0);
 for(const s of prompts){
   s.panels=new Set();
   for(const title of leaves(body,headingSelector,s.title)){
     const shell=title.closest(modal);
     if(shell){
       if(!shell.contains(row) && onPage(shell) && exactPrompt(shell,s))s.panels.add(shell);
       continue;
     }
     for(let p=title.parentElement;p&&p!==body&&!p.contains(row);p=p.parentElement){
       if(!onPage(p)||!['fixed','absolute'].includes(getComputedStyle(p).position))continue;
       if(exactPrompt(p,s)){s.panels.add(p);break}
     }
   }
 }
 const danger=d=>/发布计划|确认发布|立即发布|确认提交|保存修改|确认支付/.test(text(d));
 const released=d=>{
   if(sameAttempt && attempt.action==='cancel' && attempt.panel===d && exactConflict(d))return true;
   if(danger(d)||!Array.isArray(a.closed))return false;
   const words=text(d);
   return prompts.some(s=>a.closed.includes(s.closed) && exactPrompt(d,s)) ||
     (a.closed.includes('authors') && words.includes('为商品添加抖音号') && /当前商品已选/.test(words)) ||
     (a.closed.includes('material') && words.includes('添加自选素材') && /全部商品共添加/.test(words)) ||
     (a.closed.includes('library') && words.includes('我的视频') && /已选择\s*\d+/.test(words));
 };
 const dialogs=[...new Set([...all(body,modal),...mediaScopes,...prompts.flatMap(s=>[...s.panels])])].filter(n=>onPage(n,true,released(n)));
 const activeDialogs=dialogs.filter(d=>!dialogs.some(other=>other!==d&&d.contains(other)));
 const commitDialog=activeDialogs.find(danger);
 const prompt=one(prompts.filter(s=>{
   const panel=one([...s.panels]),d=activeDialogs[0];
   return panel && !commitDialog && activeDialogs.length===1 && (panel===d||panel.contains(d)||d.contains(panel));
 }));
 const first=activeDialogs[0], overlayTitle=first && (all(first,'h1,h2,h3,h4,[role=heading],.ovui-modal__title')[0]?.innerText||'');
 let overlay=commitDialog?'发布或保存确认弹窗':prompt?prompt.name:picker?'为商品添加抖音号':
   first?(materialPanels.has(first)?'添加自选素材':/已选\s*[：:]?\s*\d+\s*\/\s*\d+/.test(text(first))&&getbutton(first,'下一步')?'选品抽屉':
          /我的视频/.test(text(first))?'我的视频':compact(overlayTitle).slice(0,40)||'尚未识别的弹窗'):'';
 if(a.op==='guard')return commitDialog?{error:'官方页面出现发布或保存确认弹窗，已停止草稿操作。'}:{ok:true};
 const otherOverlay=activeDialogs.find(d=>!mediaScopes.includes(d));
 if(a.op==='materials_guard'){
   return !commitDialog&&!otherOverlay?{ok:true}:{error:'核对主页视频时遇到「'+overlay+'」，未操作该弹窗。'};
 }
 if(a.op==='materials_ready'){
   const libraryOpen=[...videoPanels].some(n=>onPage(n,true,released(n)));
   return {ok:a.parent_verified===true&&!libraryOpen&&!commitDialog&&!otherOverlay,
     overlay,library_open:libraryOpen,foreign_overlay:!!otherOverlay,commit_dialog:!!commitDialog,
     blocker:otherOverlay && (text(otherOverlay).slice(0,45)||'未识别的弹窗')};
 }
 if(a.op==='main_ready')return {ok:!overlay,overlay,prompt_key:prompt?.key||'',auto_prompt:prompt?.key==='auto_accounts',commit_dialog:!!commitDialog};
 if(a.op==='scope')return picker ? {labels:picker.innerText.split(/\n+/).map(norm)}:null;
 if(['choose','accept','cancel'].includes(a.op)){
   if(!picker || commitDialog || prompt)return {error:'当前页面未处于本款可操作的抖音号选择器。'};
   const foreign=activeDialogs.find(d=>!d.contains(headings[0]));
   if(foreign){
     if(/申请(?:托管)?授权|发起(?:托管)?授权|授权申请/.test(text(foreign)))
       return {error:'选择本款抖音号时千川要求申请新授权，请核对该号现有授权。',code:'author_grant_required'};
     return {error:'本款抖音号选择器上方还有其他弹窗，请核对专用窗口。'};
   }
   if(a.op==='choose'){
     const apply=(p,a)=>{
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
     return {ok:apply(picker,a)===true};
   }
   return {ok:click(getbutton(picker,a.op==='accept'?'确定':'取消'))};
 }
 if(prompts.some(s=>s.op===a.op))return {ok:!!prompt && prompt.op===a.op && !picker && a.key===prompt.key &&
   a.previous===true && a.val===false && click(getbutton(one([...prompt.panels]),prompt.accept))};
 if(overlay&&!delivery)return {error:'草稿当前仍有面板或弹窗「'+overlay+'」，未操作主表。',code:'draft_overlay'};
 const fields={budget:'投放日预算',roi:'综合营销ROI目标',plan_name:'计划名称'};
 const flags={auto_accounts:['联盟合作达人自动投'],auto_budget:['开启智能防停投'],commission:['含达人佣金出价'],
   smart_coupon:['智能优惠券','开启智能优惠券','启用智能优惠券'],aigc_creative:['AIGC动态创意','开启AIGC动态创意','启用AIGC动态创意']};
 const field=k=>one(all(body,'input:not([type=checkbox]):not([type=radio]),textarea').filter(n=>outside(n)&&compact(label(n))===fields[k]));
 // The unnamed switches precede their option text. The content block follows its own section header.
 const sectionFor={smart_coupon:'增值权益',aigc_creative:'素材创意'};
 const toggles='input[type=checkbox],[role=switch],[role=checkbox]';
 const adjacentOption=(n,k)=>{
   if(!sectionFor[k] || !n.matches('[role=switch]') || compact(label(n)))return null;
   for(let part=n,depth=0;part&&depth<=3;part=part.parentElement,depth++){
     const next=part.nextElementSibling;
     if(next&&show(next)&&flags[k].includes(compact(text(next)))){
       const group=part.parentElement,labels=leaves(group,headingSelector,s=>flags[k].includes(compact(s)));
       return {group,unique:one(all(group,toggles))===n && labels.length===1 && next.contains(labels[0])};
     }
   }
   return null;
 };
 const inSection=(group,k)=>{
   const region=group.closest('section,fieldset,[role=region],[role=group],form')||body;
   for(let content=group;content&&content!==region;content=content.parentElement){
     const header=content.previousElementSibling;
     if(!header||!show(header)||!outside(header)||header.closest('nav,[role=navigation],a'))continue;
     if(!header.matches('header,h1,h2,h3,h4,legend,[role=heading]') &&
        !(content.parentElement===region && region.matches('section,fieldset,[role=region],[role=group]')))continue;
     const isSection=s=>Object.values(sectionFor).includes(s);
     const titles=(isSection(text(header))&&!header.children.length?[header]:leaves(header,headingSelector,isSection))
       .filter(e=>!e.closest('a,nav,[role=navigation]'));
     if(titles.length)return titles.length===1 && text(titles[0])===sectionFor[k];
   }
   return false;
 };
 const sw=k=>{
   const matches=[];
   for(const n of all(body,toggles).filter(outside)){
     if(sectionFor[k] && n.closest('nav,[role=navigation],a'))continue;
     if(Array.from(n.querySelectorAll('input[type=checkbox]')).some(c=>show(c)&&flags[k].includes(compact(label(c)))))continue;
     if(flags[k].includes(compact(label(n))))matches.push(n);
     else{
       const adjacent=adjacentOption(n,k);
       if(adjacent)matches.push(adjacent.unique && inSection(adjacent.group,k)?n:null);
     }
   }
   return one(matches);
 };
 if(a.op==='switch_state')return {value:Object.hasOwn(flags,a.key)?flag(sw(a.key)):null};
 if(a.op==='field'){
   if(!Object.hasOwn(fields,a.key))return {ok:false};
   const e=field(a.key);
   if(!enabled(e)||e.readOnly)return {ok:false};
   const proto=e.matches('textarea')?HTMLTextAreaElement.prototype:HTMLInputElement.prototype;
   Object.getOwnPropertyDescriptor(proto,'value').set.call(e,String(a.val));
   e.dispatchEvent(new Event('input',{bubbles:true}));e.dispatchEvent(new Event('change',{bubbles:true}));
   return {ok:true};
 }
 if(a.op==='switch'){
   if(!Object.hasOwn(flags,a.key) || typeof a.val!=='boolean')return {ok:false};
   const e=sw(a.key),now=flag(e);
   if(now===a.val)return {ok:true,changed:false,previous:now};
   if(now!==null && !enabled(e))return {ok:false,changed:false,previous:now,disabled:true};
   const changed=now!==null && click(e);
   return {ok:changed,changed,previous:now};
 }
 if(!['settings','ready','publish'].includes(a.op)&&!delivery)return {error:'不支持本次未提交草稿操作。'};
 const result={};
 for(const k of Object.keys(fields))result[k]=field(k)?.value??null;
 for(const k of Object.keys(flags))result[k]=flag(sw(k));
 const radios=all(body,'input[type=radio],[role=radio]');
 const selected=t=>flag(one(radios.filter(n=>compact(label(n))===t)));
 const l=selected('从今日起长期投放'),r=selected('设置开始和结束日期');
 result.timing=l===true && r===false?'long':r===true && l===false?'range':null;
 const words=new Set(body.innerText.split(/\n+/).map(norm));
 result.smart_assets_required=words.has('必选') && words.has('智能优选素材');
 const mids=Array.from(text(row).matchAll(/共\s*(\d+)\s*条自选素材\s*0\s*条标题/g),m=>Number(m[1]));
 result.material_count=mids.length===1?mids[0]:null;
 const sameSettings=expected=>expected && Object.keys(result).every(k=>Object.hasOwn(expected,k)&&expected[k]===result[k]);
 if(delivery){
   if(!sameAttempt || !sameSettings(attempt.exact))return {state:'unknown'};
   if(a.op==='delivery_cancelled'){
     const panel=attempt.panel;
     if(attempt.action!=='cancel'||!panel||activeDialogs.length||overlay)return {state:'unknown'};
     const left=!panel.isConnected||panel.closest('[inert],[aria-hidden=true],[hidden]')||!show(panel)||
       [...panel.classList].some(s=>s.endsWith('-leave-to')||s.endsWith('-leave-active'))&&!onPage(panel,true,true);
     const btn=getbutton(body,'发布计划');
     return {state:left&&btn===attempt.button&&enabled(btn)?'cancelled':'unknown'};
   }
   const panel=one(activeDialogs);
   if(attempt.action||dialogs.length!==1||!exactConflict(panel)||!onPage(panel)||attempt.before.has(panel)||
       (attempt.panel && panel!==attempt.panel))return {state:'unknown'};
   if(a.op==='delivery_probe'){attempt.panel=panel;return {state:'conflict'}}
   if(attempt.panel!==panel)return {state:'unknown'};
   const confirm=a.op==='delivery_confirm';
   if(attempt.allowed!==confirm||a.allowed!==confirm)return {state:'unknown'};
   const button=getbutton(panel,confirm?'确认发布':'取消');
   if(!enabled(button))return {state:'unknown'};
   attempt.action=confirm?'confirm':'cancel';
   return {state:click(button)?'dispatched':'unknown'};
 }
 if(a.op!=='settings'){
   const btn=getbutton(body,'发布计划');
   if(!enabled(btn) || overlay ||
      (btn.closest('form') && !btn.closest('form').contains(row)))
     return {error:'当前专用表单的唯一发布控件未能确认，或仍有待处理的弹窗。',
       code:overlay?'draft_overlay':'draft_read_unverified'};
   if(a.op==='publish'){
     if(!sameSettings(a.exact) || !/^[0-9a-f]{32}$/.test(a.attempt||'') || attempt?.token===a.attempt)
       return {error:'官方发布前商品、设置或素材已改变。'};
     window[stamp]={token:a.attempt,doc:document,owner:a.account,pid:a.pid,row,rowText:compact(text(row)),button:btn,exact:result,
       allowed:a.allowed===true,before:new Set(all(body,modal)),action:'',panel:null};
     return {issued:click(btn)};
   }
 }
 return result
}