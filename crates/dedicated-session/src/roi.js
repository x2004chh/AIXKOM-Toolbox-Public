arg => {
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
}