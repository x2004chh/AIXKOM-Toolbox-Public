a=>{
 if(location.pathname+location.search+location.hash!==a.document)return null;
 const visible=e=>e&&e.getClientRects().length&&!e.closest('[hidden],[aria-hidden=true],[inert]')&&getComputedStyle(e).visibility!=='hidden';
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
 const all=(root,s)=>[...root.querySelectorAll(s)].filter(visible);
 const name=e=>(e.getAttribute('aria-label')||e.innerText||e.getAttribute('title')||'').trim();
 const words=e=>(e.innerText||'').split(/\n+/).map(s=>s.trim()).filter(Boolean);
 const one=xs=>xs.length===1?xs[0]:null;
 const buttons=(r,t)=>all(r,'button,[role=button]').filter(e=>name(e)===t);
 const enable=e=>e&&!e.disabled&&e.getAttribute('aria-disabled')!=='true'&&!e.closest('[aria-disabled=true],.ant-pagination-disabled,.ant-checkbox-disabled');
 const click=e=>{if(!enable(e))return false;e.click();return true};
 const labels=(r,t)=>all(r,'h1,h2,h3,h4,span,div,p,strong,label,legend,button,[role=tab]').filter(e=>name(e)===t&&
     ![...e.children].some(n=>name(n)===t));
 const layers='[role=dialog],[aria-modal=true],.ovui-drawer,.aurora-qc-drawer,.ovui-modal,.aurora-qc-modal';
 const ownedButtons=(p,t)=>buttons(p,t).filter(b=>b.closest(layers)===p.closest(layers));
 const regions=(t,mark)=>{
  const candidates=[];
  for(const h of labels(document.body,t).filter(e=>!e.closest('button,[role=button],td,[role=cell]'))){
   const shell=h.closest(layers);
   for(let p=shell||h.parentElement;p&&p!==document.body;p=shell?null:p.parentElement){
    if(mark.test(p.innerText)&&ownedButtons(p,'取消').length===1&&ownedButtons(p,'确定').length===1){candidates.push(p);break}
   }
  }
  return [...new Set(candidates)]
 };
 const material=regions('添加自选素材',/全部商品共添加\s*[：:]/);
 const library=regions('我的视频',/已选择\s*\d+\s*[：:]/);
 const key=Symbol.for('aixkom.merchant.material-picker');
 if(window[key]?.token!==a.session)window[key]={token:a.session,retiredMaterial:window[key]?.retiredMaterial,
   videoCatalog:window[key]?.videoCatalog||new Map()};
 const worker=window[key];
 const catalogKey=JSON.stringify([a.document,a.pid,a.aid]);
 const coverKey=card=>{
   const img=one(all(card,'.oc-create-material-card-content-show-img img'));
   if(!img)return '';
   try{
     const url=new URL(img.currentSrc||img.src);
     return url.protocol==='https:'&&/(?:^|\.)douyinpic\.com$/.test(url.hostname)?url.pathname.split('~')[0]:'';
   }catch{return ''}
 };
 const retired=p=>!p||!p.isConnected||!visible(p);
 const boundary=(panels,kind)=>{
  const opening=worker[kind];
  const roots=panels.filter(p=>{
   if(onPage(p))return true;
   // A drawer in a hidden WebView or a library below the fold can stay off screen.
   // Only a panel that appeared on this verified opening may be retained there.
   return opening&&visible(p)&&
     ![...p.classList].some(c=>c.includes('-leave-'))&&(opening.mounted===p||!opening.before.has(p));
  });
  const current=one(roots);
  if(current&&opening)opening.mounted=current;
  return current
 };
 const m=boundary(material,'material'),v=boundary(library,'library');
 const open=(kind,panels,button)=>{
  if(!enable(button))return false;
  const last=worker.retiredMaterial;
  const sameOld=kind==='material'&&last?.button===button&&last.pid===a.pid&&last.document===a.document;
  worker[kind]={before:new Set(panels),mounted:null,button,pid:a.pid,aid:a.aid,document:a.document,
    layers:new Set(all(document.body,layers)),departing:sameOld&&!retired(last.panel)?last.panel:null,retried:a.retry===true};
  if(kind==='library'&&worker.savedVideos?.parent===worker.material?.mounted&&worker.savedVideos?.scope===catalogKey)
    worker.library.existingIds=new Set(worker.savedVideos.ids);
  return click(button)
 };
 const close=(kind,panel)=>{
  const parent=kind==='library' && worker.material?.mounted;
  const button=worker[kind]?.button;
  const target=one(ownedButtons(panel,a.confirm?'确定':'取消'));
  if(!click(target))return false;
  if(kind==='library')worker.closedLibrary={panel,parent,pid:a.pid,aid:a.aid,route:a.document};
  else if(button)worker.retiredMaterial={panel,button,pid:a.pid,document:a.document};
  delete worker[kind];return true
 };
 const materialEntry=r=>r&&one([...buttons(r,'添加自选素材'),...buttons(r,'管理自选素材')]);
 const row=()=>one(all(document.body,'tr,[role=row]').filter(r=>{
   const c=[...r.children].find(e=>e.matches('td,[role=cell],[role=gridcell]'));
   return c&&new RegExp('(?:^|\\s)(?:商品\\s*)?ID\\s*[：:]\\s*'+a.pid+'(?=\\s|$)').test(c.innerText)&&materialEntry(r)
 }));
 const launch=()=>{
   const current=row(),button=materialEntry(current);
   const prior=worker.retiredMaterial,opening=worker.material;
   const leaving=!!prior && prior.pid===a.pid && prior.document===a.document && prior.button===button && !retired(prior.panel);
   const bound=!!opening && !!button && opening.button===button && opening.pid===a.pid &&
     opening.aid===a.aid && opening.document===a.document && enable(button);
   const newLayers=bound?all(document.body,layers).filter(p=>!opening.layers.has(p)):[];
   const unknownShell=newLayers.some(p=>!material.includes(p) && !library.includes(p));
   const loading=!!current?.closest('[aria-busy=true]') || !!current?.querySelector('[aria-busy=true]');
   const retryable=bound && !!opening.departing && retired(opening.departing) && !opening.retried && !opening.mounted &&
     !m&&!v&&!newLayers.length&&!loading && !material.some(p=>!opening.before.has(p)||onPage(p));
   return {material:!!m,library:!!v,bound,leaving,retryable,unknown_shell:!!unknownShell,loading};
 };
 if(a.op==='status'&&a.opening_check)return launch();
 if(a.op==='status'&&!a.verify_return)return {material:!!m,library:!!v};
 if(a.op==='availability'){
   if(m||v)return null;
   const committed=row(),button=materialEntry(committed);
   return button?{enabled:!!enable(button)}:null;
 }
 if(a.op==='open')return !m&&!v&&(!a.retry||launch().retryable)&&open('material',material,materialEntry(row()));
 if(a.op==='closeM')return m&&!v&&close('material',m);
 if(a.op==='closeV')return v&&close('library',v);
 if(!m&&!v&&!(a.op==='status'&&a.verify_return))return null;
 const selectable=e=>e.closest('.ovui-tabs__tab,[role=tab],button,[role=button],label')||e.parentElement;
 const account=()=>{
   if(!m)return null;
   const boundary=one(labels(m,'素材'));if(!boundary)return null;
   const selected=a.authors.filter(o=>o.id===a.aid);if(selected.length!==1)return null;
   const found=[];
   for(const o of a.authors){
     const els=labels(m,o.name).filter(n=>(n.compareDocumentPosition(boundary)&Node.DOCUMENT_POSITION_FOLLOWING)!==0);
     const exact=one(els);if(!exact||found.some(f=>f.label===exact))return null;
     const target=selectable(exact);found.push({o,label:exact,target})
   }
   const item=found.find(f=>f.o.id===a.aid);if(!item||!item.target)return null;
   const native=found.some(f=>f.target?.matches('.ovui-tabs__tab'));
   if(native){
     const tabs=all(m,'.ovui-tabs__tab').filter(e=>(e.compareDocumentPosition(boundary)&Node.DOCUMENT_POSITION_FOLLOWING)!==0);
     if(tabs.length!==found.length||tabs.some(t=>!found.some(f=>f.target===t)))return null;
     const active=found.filter(f=>f.target.classList.contains('ovui-tabs__tab--active'));
     if(active.length!==1)return null;
     return {target:item.target,owns:active[0]===item}
   }
   const evidence=words(m).some(w=>/^当前抖音号(?:\s*ID)?\s*[：:]\s*/.test(w)&&w.replace(/^当前抖音号(?:\s*ID)?\s*[：:]\s*/,'')===a.aid);
   const showSelected=found.filter(f=>f.target.getAttribute('aria-selected')==='true'||f.target.getAttribute('aria-pressed')==='true'||
        f.target.getAttribute('role')==='tab'&&f.target.getAttribute('data-state')==='active');
   return {target:item.target,owns:found.length===1||evidence||showSelected.length===1&&showSelected[0]===item}
 };
 if(a.op==='status'&&a.verify_return){
   const saved=worker.closedLibrary;
   if(!saved||saved.pid!==a.pid||saved.aid!==a.aid||saved.route!==a.document)
     return {ready:false,reason:'未取得本款当前抖音号的视频库关闭记录。'};
   const panel=saved.panel,leaving=[...panel.classList].some(c=>c.endsWith('-leave-active')||c.endsWith('-leave-to'));
   const closed=!panel.isConnected||!visible(panel)||leaving&&!onPage(panel,true,true);
   if(v||!closed)return {ready:false,reason:'主页视频库尚未关闭。'};
   if(!m||!saved.parent||m!==saved.parent||worker.material?.mounted!==m||!row())
     return {ready:false,reason:'尚未返回本次为该商品打开的自选素材面板。'};
   if(!account()?.owns)return {ready:false,reason:'自选素材面板尚未回显当前抖音号。'};
   return {ready:true};
 }
 if(a.op==='account'||a.op==='switch'){const item=account();if(!item)return null;return a.op==='account'?{owns:item.owns}:!item.owns&&click(item.target)}
 if(a.op==='openV')return m&&!v&&account()?.owns&&open('library',library,one(ownedButtons(m,'添加视频')));
 if(a.op==='assets'){
  if(v||!account()?.owns)return null;
  const w=words(m),start=w.indexOf('素材'),end=w.indexOf('标题'),last=w.indexOf('素材预览');
  if(start<0||end<=start||last<=end)return null;
  const boundary=one(labels(m,'标题')),begin=one(labels(m,'素材'));if(!begin||!boundary)return null;
  const links=all(m,'a[href]').filter(el=>(el.compareDocumentPosition(boundary)&Node.DOCUMENT_POSITION_FOLLOWING)&&
       (el.compareDocumentPosition(begin)&Node.DOCUMENT_POSITION_PRECEDING)).map(el=>el.href);
  const videoIds=[];
  const catalog=worker.videoCatalog.get(catalogKey)||[];
  for(const card of all(m,'.materials-content [data-auto-id="create-material-selected"] .oc-create-material-selected-item')){
    if(!(card.compareDocumentPosition(boundary)&Node.DOCUMENT_POSITION_FOLLOWING)||
       !(card.compareDocumentPosition(begin)&Node.DOCUMENT_POSITION_PRECEDING))continue;
    // The native player waits hidden behind its visible thumbnail until playback starts.
    const player=one([...card.querySelectorAll('[data-auto-id="OcVideoPlayer"][id]')]);
    if(!player)continue;
    const cover=coverKey(card);
    const matches=catalog.filter(ref=>cover&&cover===ref.cover&&player.id.startsWith(ref.video)&&
      /^[a-z0-9]{0,12}$/i.test(player.id.slice(ref.video.length)));
    if(matches.length===1)videoIds.push(matches[0].id);
  }
  const videoCounts=w.slice(start+1,end).map(line=>line.match(/^视频\s*[（(](\d+)[）)]$/)).filter(Boolean);
  worker.savedVideos=videoCounts.length===1&&Number(videoCounts[0][1])===videoIds.length&&new Set(videoIds).size===videoIds.length?
    {parent:m,scope:catalogKey,ids:videoIds}:null;
  return {body:w.slice(start+1,end),titles:w.slice(end+1,last),links,video_ids:videoIds}
 }
 if(!v)return null;
 const norm=s=>(s||'').replace(/\s/g,'');
 const boxes=r=>all(r,'input[type=checkbox],[role=checkbox]').filter(e=>!e.querySelector('input[type=checkbox]'));
 const checked=e=>e?.matches('input')?e.checked:e?.getAttribute('aria-checked')==='true'?true:e?.getAttribute('aria-checked')==='false'?false:null;
 const checkName=e=>e.getAttribute('aria-label')||(e.labels&&[...e.labels].map(n=>n.innerText.trim()).join(''))||e.closest('label')?.innerText.trim()||'';
 const cb=(s)=>one(boxes(v).filter(e=>checkName(e)===s));
 const inputs=all(v,'input:not([type=checkbox]):not([type=radio]),select');
 const field=e=>e.value||(e.tagName==='SELECT'?e.selectedOptions[0]?.textContent.trim():'')||'';
 const first=inputs.slice(0,4);
 const source=first.length===4&&field(first[0])==='抖音号主页素材'&&!field(first[1])&&!field(first[2])&&
    (first[2].placeholder||first[2].getAttribute('aria-label'))==='请输入抖音主页视频分享链接搜索'&&
    field(first[3])==='全域投放/按创建时间从近到远'&&inputs.slice(4).every(e=>/^\d*(?:条\/页)?$/.test(field(e)))&&
    checked(cb('过滤不良素材'))===true&&checked(cb('只看双佣金生效素材'))===false;
 const lines=words(v),take=re=>{const hits=lines.map(t=>t.match(re)).filter(Boolean);return hits.length===1?Number(hits[0][1].replace(/,/g,'')):null};
 const opening=worker.library,outer=worker.material;
 const ownsLibrary=!!(opening&&outer&&opening.mounted===v&&outer.mounted===m&&row()&&account()?.owns&&
   [opening,outer].every(o=>o.pid===a.pid&&o.aid===a.aid&&o.document===a.document));
 const sharedError=lines.some(t=>/^(?:网络异常|网络错误|系统繁忙|服务器异常|请求过于频繁|当前账号无权限|登录已过期)(?:[，。！!：:]|$)/.test(t));
 const nativeBody=one(all(v,'.create-material-list-card-container-body'));
 const scroller=nativeBody?.parentElement?.matches('.ovui-infinite-scroll')?nativeBody.parentElement:null;
 const cards=nativeBody?[...nativeBody.children]:[];
 const atEnd=!!scroller?.classList.contains('ovui-infinite-scroll--nomore')&&lines.includes('没有更多了');
  const loading=!!all(v,'[aria-busy=true]').length||v.matches('[aria-busy=true]');
  const state={owned:ownsLibrary,shared_error:sharedError,seen:cards.length,read_state:'unverified'};
  const unread=()=>a.op==='library_status'?state:null;
 if(a.op==='load_more'){
   if(!ownsLibrary||sharedError||!source||!scroller||atEnd||!cards.length||cards.length>=500||
      opening.scrolledCount===cards.length||!cards.every(c=>c.matches('.create-material-list-card-item')))return false;
   opening.scrolledCount=cards.length;
   cards[cards.length-1].scrollIntoView({block:'end',inline:'nearest'});
   return true;
 }
  if(!source||sharedError)return unread();
 const selected=take(/^已选择\s*(\d+)\s*[：:]$/),total=take(/^共\s*([\d,]+)\s*(?:条记录|个视频|条视频)$/);
  if(selected===null)return unread();
  const emptyMarker=lines.some(s=>s.startsWith('暂无可选视频，可能原因'));
  const hasEmpty=emptyMarker&&selected===0;
 // The merchant UI also renders individually selectable cards in a single growing list.
 // Accept the settled list only with its own end marker, exact item IDs and active author.
 if(scroller&&cards.length){
    if(!ownsLibrary||hasEmpty||cards.length>500||
       total!==null&&(total<cards.length||atEnd&&total!==cards.length))return unread();
   const rows=[],ids=new Set(),authors=new Set(),digits=s=>/^[1-9]\d{5,19}$/.test(s||'');
   for(const item of cards){
     const card=one(all(item,':scope > .oc-create-material-card-wrapper[data-auto-id="create-material-card"]'));
      if(!item.matches('.create-material-list-card-item')||!card||card.getAttribute('type')!=='video')return unread();
     const id=card.getAttribute('awemeitemid'),pid=card.getAttribute('productid'),uid=card.getAttribute('awemeuid');
     const video=card.getAttribute('videoid'),key=card.getAttribute('materiallistkey');
     if(!digits(id)||card.getAttribute('itemid')!==id||ids.has(id)||!digits(pid)||!digits(uid)||
         card.getAttribute('authoruid')!==uid||!video||key!==[uid,pid,video].join('-'))return unread();
     const content=one(all(card,':scope > .oc-create-material-card-content'));
     const target=content&&one(all(content,'.oc-create-material-card-content-show-img'));
      if(!content||!target)return unread();
     const chosen=content.classList.contains('oc-create-material-card-selected');
     const toggles=boxes(content);
      if(toggles.length>1||toggles.length===1&&checked(toggles[0])!==chosen)return unread();
     const disabled=!!card.closest('[aria-disabled=true],[disabled]')||
        [...card.classList,...content.classList].some(c=>/(?:^|-)disabled$/.test(c));
     const selectable=!disabled&&content.classList.contains('oc-create-material-card-select')&&!!enable(target);
     // A previously saved card is locked on reopening. Keep the verified selection
     // in the result without treating that control as a new selectable target.
     const retained=chosen&&pid===a.pid&&opening.existingIds?.has(id);
     const enabled=!!(selectable||retained);
     ids.add(id);authors.add(uid);
     rows.push({text:'作品ID：'+id+'\n商品ID：'+pid,links:[],enabled,selected:chosen,target,id,product:pid,video,cover:coverKey(card)});
   }
   const checkedIds=new Set(rows.filter(r=>r.selected).map(r=>r.id)),prior=opening.existingIds;
   // After returning to a saved material panel 千川 still ticks its existing cards,
   // while its footer counts only the newly selected cards in this opening.
   if(authors.size!==1||selected!==checkedIds.size&&!(prior&&[...prior].every(id=>checkedIds.has(id))&&
       selected===checkedIds.size-prior.size))return unread();
    if(a.op==='library_status')return {...state,read_state:emptyMarker||rows.some(r=>r.selected&&(r.product!==a.pid||!r.enabled))?
      'unverified':loading?'loading':!atEnd?'unfinished':'ready'};
    if(!atEnd||loading)return null;
   if(a.op==='page'){
     worker.videoCatalog.set(catalogKey,rows.filter(r=>r.product===a.pid).map(({id,video,cover})=>({id,video,cover})));
     return {total:rows.length,selected:checkedIds.size,empty:false,previous:false,next:false,boundProduct:false,
       rows:rows.map(({text,links,enabled,selected})=>({text,links,enabled,selected}))};
   }
   if(a.op==='empty')return false;
   if(a.op==='choose'){
     const entry=rows[a.index];
     return !!entry&&entry.product===a.pid&&entry.enabled&&!entry.selected&&entry.text===a.rowText&&
       Array.isArray(a.links)&&!a.links.length&&click(entry.target);
   }
   return null;
 }
 const rows=[];
  const itemBoxes=boxes(v).filter(box=>!['过滤不良素材','只看双佣金生效素材','全选'].includes(checkName(box)));
  for(const box of itemBoxes){
  let card=box.parentElement;
  for(let i=0;i<8&&card&&card!==v;i++,card=card.parentElement){
   if(boxes(card).length>1)break;
   const t=card.innerText||'',links=all(card,'a[href]').map(l=>l.href);
   if(!/(?:视频|作品)\s*ID\s*[：:]\s*[1-9]\d{5,19}/i.test(t)&&!links.some(s=>/^https:\/\/(?:www\.)?douyin\.com\/video\/[1-9]\d{5,19}(?:\/|$|\?)/.test(s)))continue;
    if(checked(box)===null)return unread();
   rows.push({text:t,links,enabled:!!enable(box),selected:checked(box),box});break
  }
 }
  if(a.op==='library_status')return {...state,read_state:ownsLibrary&&loading&&!itemBoxes.length&&!rows.length&&selected===0&&
    (total===null||total===0)?'loading':'unverified'};
  if(hasEmpty&&(total>0||rows.length||loading))return null;
 if(a.op==='empty')return hasEmpty;
 const arrow=dir=>{
  const n=all(v,'li,button,a,[role=button]').filter(e=>[e.getAttribute('title'),e.getAttribute('aria-label'),name(e)].includes(dir)||
   e.matches(dir==='下一页'?'li.ant-pagination-next,.arco-pagination-item-next':'li.ant-pagination-prev,.arco-pagination-item-prev'));
  return one(n.filter(e=>!n.some(other=>e!==other&&other.contains(e))))
 };
 if(a.op==='page'){
  if(!hasEmpty&&total===null)return null;
  const prev=arrow('上一页'),next=arrow('下一页');
  return {total:hasEmpty?0:total,selected,empty:hasEmpty,previous:prev?!!enable(prev):null,next:next?!!enable(next):null,
   boundProduct:lines.some(w=>['当前商品ID：','当前商品ID:','当前挂车商品ID：','当前挂车商品ID:'].some(k=>norm(w)===k+a.pid)),
   rows:rows.map(({box,...r})=>r)}
 }
 if(a.op==='move')return click(arrow(a.direction));
 if(a.op==='choose'){
  const item=rows[a.index];
  if(!item||item.text!==a.rowText||JSON.stringify(item.links)!==JSON.stringify(a.links)||!enable(item.box)||checked(item.box)!==false)return false;
  return click(item.box)
 }
 return null
}