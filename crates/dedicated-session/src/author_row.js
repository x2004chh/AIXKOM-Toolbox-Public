(row,selectedCount,picker)=>{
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
}