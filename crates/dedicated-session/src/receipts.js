a=>{
  if(a.op==='draft_success'){
    const u=new URL(location.href),path=u.pathname.replace(/\/$/,'');
    if(u.origin!=='https://qianchuan.jinritemai.com'||u.searchParams.getAll('aavid').join(',')!==a.account||
       !['/create-ad/overall-product','/overall-prom'].includes(path)||
       u.hash&&(path!=='/overall-prom'||u.hash!=='#?overallPromViewTab=plan'))return [];
    return Array.from(document.querySelectorAll('[role=dialog],[role=alert],dialog[open]'))
      .filter(n=>n.getClientRects().length&&!n.closest('[hidden],[aria-hidden=true]'))
      .map(n=>n.innerText.split(/\n+/).map(s=>s.trim()).filter(Boolean));
  }
  const url=new URL(location.href),q=url.searchParams,h=new URLSearchParams(url.hash.slice(2));
  const identity=/^(?:aavid|advertiser_?id|ad_?id|plan_?id|promotion_?id)$/i;
  if(url.origin!=='https://qianchuan.jinritemai.com'||url.pathname.replace(/\/$/,'')!=='/overall-prom'||
     q.getAll('aavid').length!==1||q.get('aavid')!==a.account||
     [...q.keys()].some(k=>k!=='aavid'&&identity.test(k))||
     url.hash&&(!url.hash.startsWith('#?')||h.getAll('overallPromViewTab').join(',')!=='plan'||[...h.keys()].some(k=>identity.test(k))))
    throw Error('回执页的账户或计划视图已变。');
  const visible=e=>e.getClientRects().length&&!e.closest('[hidden],[aria-hidden=true],[inert]')&&getComputedStyle(e).visibility!=='hidden';
  const all=(r,s)=>Array.from(r.querySelectorAll(s)).filter(visible);
  const text=e=>(e.innerText||'').trim().replace(/\s+/g,' ');
  const name=e=>(e.getAttribute('aria-label')||e.title||text(e)).trim();
  const unique=xs=>[...new Set(xs)];
  const layerSelector='.aurora-qc-modal,.ovui-modal,.ant-modal,[role=dialog],dialog[open],[aria-modal=true]';
  const nativeLayer='.aurora-qc-modal,.ovui-modal,.ant-modal';
  const layers=()=>unique([...document.querySelectorAll(layerSelector)].map(el=>
    el.closest(nativeLayer)||el.querySelector(nativeLayer)||el.closest('[role=dialog],dialog[open]')||el));
  const activeLayer=(e,blocking=false,released=false)=>{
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
  const active=layers().filter(el=>visible(el)&&activeLayer(el));
  const checkingPause=['pause_result','confirm_pause','recheck_pause'].includes(a.op);
  if(active.length&&!checkingPause)throw Error('专用回执页有尚待核对的弹窗。');
  const selected=(wanted,peer)=>{
    const matched=all(document,'[role=tablist]').filter(g=>all(g,'[role=tab]').some(t=>text(t)===peer)&&
      all(g,'[role=tab]').some(t=>text(t)===wanted&&t.getAttribute('aria-selected')==='true'));
    return matched.length===1;
  };
  if(!selected('商品','直播')||!selected('计划视图','商品视图'))throw Error('回执页尚未选中商品及计划视图。');
  if(a.pid&&h.has('searchValue')&&(h.getAll('searchValue').join(',')!==a.pid||h.getAll('searchOption').join(',')!=='3'))
    throw Error('回执页的商品筛选已改变。');
  if(a.op==='read_restart'){
    const claim=window[Symbol.for('aixkom.merchant.pause')];
    const products=['product_id','product_ids','productId','productIds'].flatMap(key=>[...q.getAll(key),...h.getAll(key)]).filter(Boolean);
    if(!a.pid || products.some(id=>id!==a.pid) || claim&&!claim.completed)
      throw Error('回执页的商品或暂停动作仍待核对，未重新打开页面。');
    if(all(document,'input[type=password],input[autocomplete=one-time-code],[role=alertdialog]').length||
       all(document,'[role=alert],.ovui-message--error,.aurora-qc-message-notice-error,.oc-msg-error').some(n=>
         !n.closest('table,[role=table]')&&/登录|网络异常|网络错误|服务繁忙|请求频繁|无权限/.test(text(n))))
      throw Error('回执页出现登录、服务异常或其他确认提示，未重新打开页面。');
    return true;
  }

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

  const heading=['计划','计划名称','计划信息','计划名称/ID'],status=['投放状态','计划状态','状态'];
  const plans=tables(document).filter(t=>t.headers.some(k=>heading.includes(k))&&t.headers.some(k=>status.includes(k)));
  if(!plans.length&&a.op==='read'&&a.direct_probe===true)return [];
  if(plans.length!==1)throw Error('未能识别唯一的官方计划及投放状态表。');
  const table=plans[0],ii=table.headers.findIndex(k=>heading.includes(k)),si=table.headers.findIndex(k=>status.includes(k));
  const eligible=e=>!e.disabled&&e.getAttribute('aria-disabled')!=='true';
  const hits=[];
  for(const {r,c} of table.rows){
    if(c.length!==table.headers.length)continue;
    const cell=c[ii],stateCell=c[si];
    const ident=text(cell).match(/^(.+?)\s+(?:计划\s*)?ID\s*[:：]\s*([1-9]\d{5,19})(?=\s|$)/i);
    if(!ident||ident[1]!==a.name||(a.id&&a.id!==ident[2]))continue;
    const rowWords=unique([r,...all(r,'span,a,p,div,button,td,[role=cell],[role=gridcell]')].flatMap(n=>(n.innerText||'').split(/\n+/).map(s=>s.trim()).filter(Boolean)));
    const words=unique((stateCell.innerText||'').split(/\s+/).filter(Boolean));
    const explicit=all(r,'button,[role=button]').filter(e=>eligible(e)&&name(e)==='暂停计划');
    // The native delivery switch sits next to the plan's name. Other row switches can govern unrelated features.
    const deliverySwitches=unique([...all(stateCell,'[role=switch]'),...all(cell,'[class^="switchWrap-"] [role=switch],[class*=" switchWrap-"] [role=switch]')]);
    const switches=deliverySwitches.filter(e=>eligible(e)&&e.getAttribute('aria-checked')==='true');
    const controls=explicit.length?explicit:switches;
    const switchOff=deliverySwitches.length===1&&deliverySwitches[0].getAttribute('aria-checked')==='false';
    const paused=words.some(w=>['已暂停','计划暂停','计划已暂停','已关闭','计划已关闭','暂停投放','投放关闭'].includes(w));
    const live=words.some(w=>['投放中','投放开启'].includes(w))||
      !paused&&controls.length===1&&words.some(w=>['待投放','审核中','计划审核中','新建审核中','修改审核中'].includes(w));
    const state=live===paused||paused&&deliverySwitches.length&&!switchOff?'unknown':live?'active':'paused';
    const protectedWords=rowWords.filter(w=>/^(?:已选主页视频|所选抖音号\s*ID|商品\s*ID|(?:计划)?创建时间)\s*[：:]/.test(w)).sort();
    hits.push({id:ident[2],state,words:rowWords,control:controls.length===1,button:controls[0],node:r,protectedWords,
      hasSwitch:!!deliverySwitches.length,switchOff,
      signature:JSON.stringify([ident[1],ident[2],state,words,protectedWords,explicit.length?'button':'switch'])});
  }
  const key=Symbol.for('aixkom.merchant.pause');
  const hit=hits.length===1&&hits[0];
  const publicRow=({button,node,protectedWords,hasSwitch,switchOff,...rest})=>rest;
  const filter=JSON.stringify([h.getAll('searchOption'),h.getAll('searchValue')]);
  if(a.op==='pause'){
    if(!hit||!a.id||hit.id!==a.id||hit.state!=='active'||!hit.control||hit.signature!==a.signature||
       !a.token||!a.product||!a.actors?.length||window[key]&&!window[key].completed)
      throw Error('暂停前计划、投放状态、素材或投放开关已改变。');
    window[key]={token:a.token,account:a.account,id:a.id,name:a.name,product:a.product,actors:JSON.stringify(a.actors),
      doc:document,filter,row:hit.node,hasSwitch:hit.hasSwitch,fields:JSON.stringify(hit.protectedWords),before:new Set(layers()),confirmed:false,panel:null};
    hit.button.click();return true;
  }
  if(checkingPause){
    const claim=window[key];
    if(a.op==='recheck_pause'&&!claim?.completed)return null;
    if(!claim||claim.token!==a.token||claim.id!==a.id||claim.account!==a.account||claim.name!==a.name||
       claim.doc!==document||claim.filter!==filter||claim.product!==a.product||claim.actors!==JSON.stringify(a.actors))
      throw Error('此页面没有本次暂停动作的确认记录。');
    if(!hit||claim.fields!==JSON.stringify(hit.protectedWords))throw Error('暂停期间，原计划行或其素材与账号信息已变化。');
    const panel=active.length===1&&active[0],normal=s=>s.replace(/\s/g,'');
    const warning='确定关闭乘方投放吗？关闭后，该抖音号下同商品的其他推商品计划投放需手动恢复（包括：全域投放、标准投放），小店随心推订单终止后不可恢复再想想';
    const ended=hit.state==='paused'&&(!claim.hasSwitch||hit.switchOff);
    const exiting=panel&&panel===claim.panel&&claim.confirmed&&[...panel.classList].some(c=>/-(?:leave|leave-(?:start|active|to))$/.test(c))&&
      [warning,warning+'确定'].includes(normal(text(panel)));
    if(a.op==='recheck_pause'){
      if(active.length&&!exiting)throw Error('回读暂停状态时出现了其他弹窗，请核对官方页面。');
      return ended?publicRow(hit):null;
    }
    if(!active.length||exiting){
      if(ended){
        claim.pausedAt??=performance.now();
        if(performance.now()-claim.pausedAt>=400){claim.completed=true;return {state:'paused'}}
      }else{claim.pausedAt=null}
      return {state:'waiting'};
    }
    claim.pausedAt=null;
    const options=panel&&all(panel,'button,[role=button]');
    if(!panel||claim.before.has(panel)||claim.panel&&claim.panel!==panel||claim.row!==hit.node)
      throw Error('已请求暂停，当前弹窗或计划行与本次操作不符，请核对官方页面。');
    claim.panel=panel;
    if(claim.confirmed)return {state:'waiting'};
    if(!text(panel))return {state:'waiting'};
    if(normal(text(panel))!==warning+'确定'||options.length!==2||text(options[0])!=='再想想'||text(options[1])!=='确定')
      throw Error('已请求暂停，当前弹窗或计划行与本次操作不符，请核对官方页面。');
    if(!eligible(options[1])||hit.state==='unknown')
      return {state:'waiting'};
    // Hidden WebView2 can retain the appear-prep class for the entire transaction.
    // Require the same complete, enabled official button on consecutive observations.
    if(claim.button!==options[1]){
      claim.button=options[1];return {state:'waiting'};
    }
    if(a.op==='confirm_pause'){
      claim.confirmed=true;options[1].click();return {state:'confirmed'};
    }
    return {state:'confirm'};
  }
  return hits.map(publicRow);
}
