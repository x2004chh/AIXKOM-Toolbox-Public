"""Verified product-by-author material inspection on a toolbox-owned merchant page."""
import re
import time
import uuid
from urllib.parse import urlsplit
from qianchuan_errors import ProductDraftIssue
from qianchuan_web_accounts import LAYER_ACTIVE_JS
from qianchuan_workbench_video import CAP,ids_in,row_info,read_all
from qianchuan_webview2 import SessionError
from qianchuan_step_progress import report_step


class _MaterialLibraryPending(ValueError):
    """The owned library still has a verified, unfinished read before selection."""

_UI=r"""a=>{
 if(location.pathname+location.search+location.hash!==a.document)return null;
 const visible=e=>e&&e.getClientRects().length&&!e.closest('[hidden],[aria-hidden=true],[inert]')&&getComputedStyle(e).visibility!=='hidden';
 const onPage="""+LAYER_ACTIVE_JS+r""";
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
}"""


def _wait(fn,msg,timeout=6):
    end=time.monotonic()+timeout
    while time.monotonic()<end:
        value=fn()
        if value:return value
        time.sleep(.12)
    raise ValueError(msg)


def _count(lines,pattern):
    hits=[int(m[1]) for line in lines if (m:=re.fullmatch(pattern,line))]
    if len(hits)!=1:raise ValueError('素材面板未完整提供'+pattern.split('(')[0]+'计数。')
    return hits[0]


def assets_from(raw):
    if not raw:raise ValueError('未能定位当前抖音号的素材区域和标题分界。')
    body,titles=raw['body'],raw['titles']
    result={}
    for key,label in [('videos','视频'),('images','图片'),('posts','图文')]:
        matches=[int(m[1]) for line in body if(m:=re.fullmatch(label+r'\s*[（(](\d+)[）)]',line))]
        if not matches and key!='videos':result[key]=[];continue
        if len(matches)!=1:raise ValueError('未能核对原有'+label+'数。')
        found=(ids_in('\n'.join(body),raw['links'])|set(raw.get('video_ids',[])) if key=='videos' else
               {m[1] for line in body if(m:=re.fullmatch(label+r'\s*ID\s*[:：]\s*([1-9]\d{5,19})',line,re.I))})
        if len(found)!=matches[0]:raise ValueError('原有'+label+'数量与逐条 ID 不一致。')
        result[key]=sorted(found)
    if sum(len(r) for r in result.values())!=_count(body,r'已添加[:：]\s*(\d+)'):
        raise ValueError('当前抖音号的自选素材分项与总数不一致。')
    result['titles']=sorted(m[1] for line in titles if(m:=re.fullmatch(r'(?:素材标题|标题文案)[:：]\s*(.+)',line)))
    if len(result['titles'])!=_count(titles,r'已添加[:：]\s*(\d+)/30'):
        raise ValueError('已有素材标题未能逐条核对。')
    return result


class _VideoPages:
    def __init__(self,material):
        self.material=material
        self.report=material.report
        self.aid=material.author['id']
        self.account_name=material.author.get('name','')
    def sample(self):
        page=self.material._op('page')
        if not page:raise ValueError('视频来源、筛选、创建时间排序或勾选计数无法核实。')
        rows=[]
        for row in page['rows']:
            vid,match=row_info(row['text'],row['links'],self.material.pid,self.material.author['id'],page['boundProduct'],True)
            rows.append((vid,match,row['enabled'],row['selected']))
        return dict(page,rows=rows,raw=page['rows'])
    def move(self,direction,prior):
        if not self.material._op('move',direction=direction):raise ValueError('未找到当前素材列表的分页控件。')
        _wait(lambda:tuple(r[0] for r in self.sample()['rows'])!=prior,'视频素材翻页没有回读。')
    def choose(self,vid,prior):
        page=self.sample()
        rows=page['rows']
        if tuple(r[0] for r in rows)!=prior:raise ValueError('素材列表发生变化，未勾选。')
        idx=prior.index(vid)
        if rows[idx][1:]!=(True,True,False):raise ValueError('所选视频归属或选中状态已变化。')
        target=page['raw'][idx]
        if not self.material._op('choose',index=idx,rowText=target['text'],links=target['links']):
            raise ValueError('该作品没有回显为可勾选的同商品主页视频。')
        _wait(lambda:(vid,True,True,True) in self.sample()['rows'],'该作品未能回读为已勾选。')


class ProductMaterials:
    _exit_grace=.9
    _open_wait=7
    _retry_grace=.5
    _page_wait=6

    def __init__(self,page,product_id,author,authors,guard,*,interaction_guard=None,settle_after_close=None,report=None):
        self.page,self.pid,self.author,self.authors,self.guard=page,str(product_id),author,authors,guard
        self.owns_material=False
        self.owns_library=False
        self.waiting_for_parent=False
        self.session=uuid.uuid4().hex
        self.interaction_guard=interaction_guard
        self.settle_after_close=settle_after_close
        self.report=report
        address=urlsplit(page.url())
        self.route=address.path+('?'+address.query if address.query else '')+('#'+address.fragment if address.fragment else '')
        if not author.get('id') or sum(x.get('id')==author['id'] for x in authors)!=1:
            raise ValueError('目标账号未在本商品的已选账号中唯一核实。')

    def _op(self,op,**args):
        (self.guard if op=='status' or not self.interaction_guard else self.interaction_guard)()
        return self.page.evaluate(_UI,dict(op=op,pid=self.pid,aid=self.author['id'],authors=self.authors,
                                           document=self.route,session=self.session,**args))

    def _progress(self,phase,**detail):
        report_step(self.report,phase,account_id=self.author['id'],account_name=self.author.get('name',''),**detail)

    def _open(self):
        self._progress('opening_materials')
        # In a hidden WebView the selector may stop intercepting clicks before Vue unmounts it.
        # Wait for our previous close before using the very same product-row entry again.
        until=time.monotonic()+self._exit_grace
        while (self._op('status',opening_check=True) or {}).get('leaving') and time.monotonic()<until:
            time.sleep(.1)
        if not self._op('open'):
            if self.settle_after_close and self._op('availability')=={'enabled':False}:
                until=time.monotonic()+2
                while time.monotonic()<until and self._op('availability')=={'enabled':False}:
                    time.sleep(.12)
                if self._op('availability')=={'enabled':False}:
                    raise ProductDraftIssue('千川已禁用本款的「添加自选素材」按钮，无法核实所选抖音号的主页视频。')
                if not self._op('open'):
                    raise ValueError('本款「添加自选素材」入口在核对期间发生变化。')
            else:
                raise ValueError('未找到本商品独立的「添加自选素材」入口。')
        self.owns_material=True
        self._await_material()
        info=_wait(lambda:self._op('account'),'素材面板账号名与商品账号名单不一致。')
        if not info['owns']:
            self._progress('opening_materials',label='切换到该抖音号的素材')
            if not self._op('switch'):raise ValueError('未找到目标号的可切换标签。')
            _wait(lambda:(p:=self._op('account')) and p['owns'],'目标抖音号的选中身份没有回显。')

    def _await_material(self):
        deadline=time.monotonic()+self._open_wait
        retry_after=None
        while time.monotonic()<deadline:
            state=self._op('status',opening_check=True) or {}
            if state.get('material'):
                return
            if not state.get('retryable'):
                retry_after=None
            elif retry_after is None:
                retry_after=time.monotonic()+self._retry_grace
            elif time.monotonic()>=retry_after and self._op('open',retry=True):
                deadline=time.monotonic()+self._open_wait
                retry_after=None
            time.sleep(.12)
        self.owns_material=False
        if self.interaction_guard:
            self.interaction_guard()
        state=self._op('status',opening_check=True) or {}
        if state.get('material'):
            self.owns_material=True
            return
        if state.get('bound') and self.interaction_guard and not state.get('unknown_shell') and not state.get('library'):
            reason='千川仍在加载本款素材。' if state.get('loading') else '千川未回显本款独立的自选素材面板。'
            raise ProductDraftIssue('已点击本款「添加自选素材」，'+reason)
        raise ValueError('打开自选素材后，未能核实所属商品入口及面板。')

    def _close(self,library=False,confirm=False):
        key='library' if library else 'material'
        if not self._op('status')[key]:return
        self._progress('confirming_videos' if confirm else 'closing_materials',
                       label=('确认' if confirm else '关闭')+('主页视频选择' if library else '本号素材面板'))
        if not self._op('closeV' if library else 'closeM',confirm=confirm):
            raise ValueError('未找到素材选择器中的唯一'+('确定' if confirm else '取消')+'。')
        if library:
            self.owns_library=False
            self.waiting_for_parent=True
        else:self.owns_material=False
        if self.settle_after_close:self.settle_after_close(library)
        _wait(lambda:not self._op('status')[key],'未能从素材选择器返回。')
        if library:self.waiting_for_parent=False

    def _cancel(self):
        if self.waiting_for_parent:return
        if self.owns_library:self._close(library=True)
        if self.owns_material:self._close()

    def assets(self):
        try:
            self._open()
            return assets_from(self._op('assets'))
        finally:self._cancel()

    def _await_library_page(self):
        self._progress('reading_videos')
        deadline=time.monotonic()+self._page_wait
        furthest=-1
        last_advanced=None
        while time.monotonic()<deadline:
            if self._op('page'):
                return
            state=self._op('library_status') or {}
            if state.get('shared_error') is True:
                raise RuntimeError(state.get('message') or '千川素材库提示账户、权限或服务异常，本批已停止。')
            if state.get('owned') is True and state.get('shared_error') is False:
                seen=state.get('seen')
                if type(seen) is int and furthest<seen<=CAP:
                    furthest=seen
                    deadline=time.monotonic()+self._page_wait
                    self._progress('reading_videos',loaded=seen,label='等待主页视频加载完整')
                # The official picker can use a scrolling list instead of numbered pages.
                # Its DOM operation will only advance once for a given loaded list length.
                if seen is None or seen!=last_advanced:
                    if self._op('load_more'):last_advanced=seen
            time.sleep(.12)
        state=self._op('library_status') or {}
        if (state.get('owned') is True and state.get('shared_error') is False
                and state.get('read_state') in ('loading','unfinished')):
            raise _MaterialLibraryPending('主页素材分页仍在加载，或尚未读取到列表末尾。')
        raise ValueError('主页素材来源、筛选、分页或空态未核实。')

    def _library_videos(self,before,add,expected):
        _wait(lambda:self._op('status')['library'],'「我的视频」选择器没有打开。')
        self._await_library_page()
        picker=_VideoPages(self)
        sample=picker.sample()
        if sample['empty']:
            time.sleep(.2)
            if expected or not picker.sample()['empty']:raise ValueError('素材库空态已变化。')
            available=[]
            self._progress('reading_videos',loaded=0,total=0,label='已核实本号暂无可选视频')
        else:
            available=read_all(picker,expected)
        intended=set(before['videos'])
        if add:intended.update(available)
        if len(intended)+len(before['images'])+len(before['posts'])>CAP:
            raise ValueError('目标号追加后超过 500 条素材，未确认。')
        changed=add and bool(set(available)-set(before['videos']))
        if changed:
            read_all(picker,available,choose=True)
            self._progress('verifying_videos',total=len(available),label='核对视频勾选数量')
            if picker.sample()['selected']!=len(available):raise ValueError('视频逐条勾选数与选择器总数不符。')
        return available,intended,changed

    def videos(self,add=False,expected=None):
        cancel_owned=True
        try:
            self._open()
            before=assets_from(self._op('assets'))
            self._progress('opening_videos')
            if not self._op('openV'):raise ValueError('未能打开该抖音号的主页视频库。')
            self.owns_library=True
            # Leave an unverified or foreign window untouched when a session check fails.
            cancel_owned=False
            try:
                available,intended,changed=self._library_videos(before,add,expected)
            except ValueError as exc:
                state=self._op('library_status') or {}
                if isinstance(exc,_MaterialLibraryPending) and (state.get('owned') is not True or state.get('shared_error') is not False):
                    raise SessionError('主页素材等待结束时，所属商品、抖音号或页面状态已变化，未继续操作。',
                                       code='material_scope_unverified',kind='qianchuan') from exc
                if state.get('shared_error') is True and state.get('message'):
                    raise RuntimeError(state['message']) from exc
                if state.get('owned') is not True or state.get('shared_error') is not False:
                    raise
                cancel_owned=True
                if isinstance(exc,_MaterialLibraryPending) and state.get('read_state') in ('loading','unfinished','ready'):
                    error=SessionError(f'抖音号 {self.author["id"]} 的主页素材尚未读全，本款尚未提交。{exc}',
                                       code='material_read_unverified',kind='qianchuan')
                    error.product_id,error.author_id=self.pid,self.author['id']
                    raise error from exc
                raise ProductDraftIssue(f'抖音号 {self.author["id"]} 的主页素材未核实，本款尚未提交。{exc}') from exc
            cancel_owned=True
            self._close(library=True,confirm=bool(changed))
            self._progress('verifying_videos',label='核对添加后的作品与原有素材')
            after=assets_from(self._op('assets'))
            desired=dict(before,videos=sorted(intended))
            if after!=desired:raise ValueError('当前素材面板未回读完整并集，或图片、图文、标题发生变化。')
            self._close(confirm=bool(changed))
            self._progress('verifying_videos',label='重新打开素材面板复核')
            if self.assets()!=desired:raise ValueError('再次打开商品素材面板后，已选作品或标题不一致。')
            return dict(account_id=self.author['id'],count=len(available),added=len(intended),video_ids=available,
                        selected_ids=sorted(intended),status='matched' if available else 'eligible_empty')
        finally:
            if cancel_owned:self._cancel()

