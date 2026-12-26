import Feedback from '../../Feedback.jsx';
import {useFeedback} from '../../useFeedback.js';
import React,{useState,useEffect,useRef} from 'react';
import {invoke} from '@tauri-apps/api/core';
import {X, ZoomIn, RotateCcw, Play, Pause, ShoppingBag, ImageIcon, Type, Move, ChevronLeft, ChevronRight, Download, Clock3, Check} from 'lucide-react';
import sheet from './proof.css?raw';

const call=request=>invoke('douyin_publish',{request});
const bound=(x,a,b)=>Math.min(b,Math.max(a,x));
const initial={zoom:1,x:0.5,y:0.5,at:0,size:7,tx:0.5,ty:0.23,color:'#ffffff',back:false};
const colors=['#ffffff','#ffdf51','#ff726f','#89eddd','#282521'];
const clock=t=>Math.floor(t/60)+':'+String(Math.floor(t%60)).padStart(2,'0')+'.'+Math.floor((t%1)*10);
const urlOf=b=>'data:image/jpeg;base64,'+b;

function paint(c,words,opt) {
  const w=c.width,h=c.height,ctx=c.getContext('2d');
  ctx.clearRect(0,0,w,h);
  if(!words.trim())return;
  const size=Math.min(w,h)*opt.size/100;
  ctx.font='bold '+size+'px "Microsoft YaHei",sans-serif';
  ctx.textAlign='center';ctx.textBaseline='middle';
  const lines=[];
  for(const p of words.trim().split('\n')){
    let line='';
    for(const ch of p){
      if(line && ctx.measureText(line+ch).width>w*.91){lines.push(line);line=''}
      line+=ch;
    }
    lines.push(line);
  }
  const width=Math.max(...lines.map(s=>ctx.measureText(s).width))+size*.6;
  const height=lines.length*size*1.32;
  const x=bound(w*opt.tx,width/2,w-width/2),y=bound(h*opt.ty,height/2,h-height/2);
  if(opt.back){ctx.fillStyle='rgba(10,10,10,.65)';ctx.beginPath();ctx.roundRect(x-width/2,y-height/2,width,height,size*.2);ctx.fill()}
  ctx.lineJoin='round';ctx.lineWidth=size*.075;
  ctx.strokeStyle=opt.color==='#282521'?'#fff':'#111b';
  ctx.fillStyle=opt.color;
  lines.forEach((s,i)=>{const cy=y+size*1.32*(i-(lines.length-1)/2);ctx.strokeText(s,x,cy);ctx.fillText(s,x,cy)});
  return height<=h;
}

function Proof({v,r,send,close,step,position}) {
 const acct=v.accounts[r.a], g=r.linked?v.catalog.find(p=>p.id===r.product&&p.shop===r.shop&&p.sku===r.sku):null;
 const dialog=useRef(),video=useRef(),frame=useRef(),layer=useRef(),drag=useRef();
 const [opts,settings]=useState({...initial,...r.design.layout}),[caption,write]=useState(r.design.caption);
 const [title,edit]=useState(r.title),[tags,tag]=useState(r.tags),[cart,cartTitle]=useState(r.cart);
 const [mode,modeTo]=useState('cover'),[photo,image]=useState(''),[enlarge,zoomPhoto]=useState(false);
 const [ready,loaded]=useState(false),[playing,play]=useState(false),[at,seekTo]=useState(0);
 const [duration,dur]=useState(r.len),[savedCover,showSaved]=useState(''),[ratio,aspect]=useState(9/16);
 const [art,changed]=useState(false),[error,warn]=useState(''),[busy,working]=useState(false),[notice,tell,dismissNotice]=useFeedback('', undefined, '抖音发布');
 const [confirm,confirmExit]=useState(null),[noImage,noPic]=useState(false);
 const dirty=art||title!==r.title||tags!==r.tags||cart!==r.cart;
 const locked=!!r.delivery||v.busy||!r.processed;
 const change=partial=>{changed(true);settings(o=>({...o,...partial}));warn('');tell('')};
 const request=target=>{if(busy)return;if(enlarge){zoomPhoto(false);return}if(dirty)confirmExit(target);else if(target===0)close();else step(target)};
 useEffect(()=>{
   const d=dialog.current;d.showModal();
   let cancelled=false,url;
   const vid=video.current;
   const revoke=()=>{if(url)call({action:'closeplayer',url}).catch(()=>{});url=null};
   const open=async fallback=>{
     try{
       const item=await call({action:'player',id:r.id,fallback});
       url=item.url;if(cancelled){revoke();return}
       vid.onerror=()=>{revoke();if(!fallback&&!item.proxy)open(true);else warn('原片预览失败，请检查文件。')};
       vid.src=url;
     }catch(e){if(!cancelled)warn(String(e))}
   };
   open(false);
   if(r.design.cover)call({action:'savedcover',id:r.id}).then(s=>!cancelled&&showSaved(s)).catch(()=>{});
   return ()=>{cancelled=true;vid.onerror=null;vid.pause();vid.removeAttribute('src');vid.load();revoke();d.close()};
 },[r.id]);
 useEffect(()=>{
   let cancelled=false;
   if(g) call({action:'itemphoto',id:r.id}).then(s=>!cancelled&&image(s)).catch(()=>!cancelled&&noPic(true));
   return ()=>{cancelled=true}
 },[g?.id,g?.shop]);
 function draw(){
   const c=frame.current,vid=video.current,l=layer.current;
   if(!vid||!c||!vid.videoWidth||vid.readyState<2)return;
   const w=vid.videoWidth,h=vid.videoHeight,scale=Math.min(1080/w,1920/h);
   l.width=Math.round(w*scale);l.height=Math.round(h*scale);
   paint(l,caption,opts);
   c.width=1080;c.height=1440;
   const ctx=c.getContext('2d'),z=Math.max(c.width/w,c.height/h)*opts.zoom;
   const cw=c.width/z,ch=c.height/z,sx=(w-cw)*opts.x,sy=(h-ch)*opts.y;
   ctx.drawImage(vid,sx,sy,cw,ch,0,0,c.width,c.height);
   ctx.drawImage(l,sx*l.width/w,sy*l.height/h,cw*l.width/w,ch*l.height/h,0,0,c.width,c.height);
 }
 useEffect(()=>{if(ready)draw()},[ready,opts,caption,mode]);
 function seek(t){const el=video.current;el.pause();el.currentTime=bound(t,0,Math.max(0,el.duration-.045));seekTo(el.currentTime)}
 function switchTo(next){
   if(!ready)return;
   video.current.pause();
   modeTo(next);
   if(next==='cover')seek(opts.at);
 }
 function move(e){
   const d=drag.current;if(!d||!ready||locked)return;
   const dx=(e.clientX-d.x)/d.w,dy=(e.clientY-d.y)/d.h;
   if(mode==='cover'){
     const rx=Math.max(0,Math.max(1,ratio/(3/4))*opts.zoom-1);
     const ry=Math.max(0,Math.max(1,(3/4)/ratio)*opts.zoom-1);
     change({x:rx?bound(d.o.x-dx/rx,0,1):.5,y:ry?bound(d.o.y-dy/ry,0,1):.5})
   }else if(mode==='text')change({tx:bound(d.o.tx+dx,.01,.99),ty:bound(d.o.ty+dy,.01,.99)});
 }
 async function save(){
   working(true);warn('');tell('');
   try{
     const req={action:'saveproof',id:r.id,title,tags,cart,updateArt:art};
     if(art){
       const el=video.current;
       if(!ready||el.seeking||el.readyState<2)throw Error('画面还在加载，请稍后保存。');
       el.pause();modeTo('cover');
       if(Math.abs(el.currentTime-opts.at)>.003){
         await new Promise((ok,fail)=>{
           const timer=setTimeout(()=>fail(Error('选帧超时，请重试')),6000);
           el.addEventListener('seeked',()=>{clearTimeout(timer);ok()},{once:true});
           el.currentTime=opts.at;
         })
       }
       draw();
       if(caption.trim()&&!paint(layer.current,caption,opts))throw Error('文字超出画面，请缩小字号或减少文字。');
       req.layout=opts;req.caption=caption;req.cover=frame.current.toDataURL('image/jpeg',.95).split(',')[1];
       req.layer=caption.trim()?layer.current.toDataURL('image/png').split(',')[1]:'';
     }
     if(!title.trim()||/[#＃]/.test(title))throw Error('请填写视频文案，话题单独填写。');
     if(!tags.trim()||tags.split(/[\s#＃,，、]+/).filter(Boolean).length>5)throw Error('请填写 1 至 5 个话题。');
     if(r.linked&&(!cart.trim()||Array.from(cart.trim()).length>10))throw Error('请填写 1 至 10 个字的商品标题。');
     if(!await send(req))throw Error('工作台正在更新，请稍后重试。');
     close()
   }catch(e){warn(String(e.message||e))}
   finally{working(false)}
 }
 async function download(isVideo){
   working(true);warn('');tell('');
   try{if(await call({action:'exportproof',id:r.id,video:isVideo}))tell('已保存副本')}
   catch(e){warn(String(e))}finally{working(false)}
 }
 return <dialog ref={dialog} className="proof" aria-label="发布预览" onClick={e=>e.stopPropagation()} onKeyDown={e=>e.stopPropagation()} onCancel={e=>{e.preventDefault();if(confirm!==null)confirmExit(null);else request(0)}}>
  <div className="ph"><div><strong>发布预览</strong><span>{r.name}</span></div><button aria-label="关闭预览" onClick={()=>request(0)}><X size={20}/></button></div>
  <div className="pbody">
    <section className="stage">
      <div className="ptabs">{[['cover','封面',ImageIcon],['watch','视频',Play],['text','全程文字',Type]].map(([id,name,Icon])=>
        <button key={id} data-mode={id} aria-pressed={mode===id} disabled={!ready} onClick={()=>switchTo(id)}><Icon size={15}/>{name}</button>)}</div>
      <div className="pcinema">
       <div className="pfilm" style={{aspectRatio:mode==='cover'?'3 / 4':String(ratio),width:'min(100%, calc(var(--height) * '+(mode==='cover'?.75:ratio)+'))'}}
        onPointerDown={e=>{if(locked||!ready||mode==='watch')return;const b=e.currentTarget.getBoundingClientRect();e.currentTarget.setPointerCapture(e.pointerId);drag.current={x:e.clientX,y:e.clientY,w:b.width,h:b.height,o:opts}}}
        onPointerMove={move} onPointerUp={()=>drag.current=null} onPointerCancel={()=>drag.current=null}>
        <video ref={video} hidden={mode==='cover'} preload="auto" crossOrigin="anonymous" playsInline
          onLoadedMetadata={e=>{const el=e.currentTarget;aspect(el.videoWidth/el.videoHeight);dur(el.duration);if(opts.at)el.currentTime=opts.at}}
          onLoadedData={()=>{loaded(true);draw()}} onPlay={()=>play(true)} onPause={()=>play(false)} onTimeUpdate={e=>seekTo(e.currentTarget.currentTime)} onSeeked={()=>{if(mode==='cover')draw()}}/>
        <canvas ref={layer} hidden={mode==='cover'}/>
        <canvas ref={frame} data-cover="" hidden={mode!=='cover'||!ready||!!savedCover&&!art}/>
        {mode==='cover'&&(!ready||savedCover&&!art)&&<img alt="已保存的封面" src={savedCover||urlOf(r.thumb)}/>}
        {!ready&&!error&&<span>载入画面…</span>}
       </div>
      </div>
      {mode==='cover'?<>
       <div className="prow"><span>选帧</span><input aria-label="封面选帧" disabled={!ready||locked} type="range" min="0" max={Math.max(0,duration-.045)} step=".033" value={opts.at} onChange={e=>{seek(+e.target.value);change({at:+e.target.value})}}/><small>{clock(opts.at)}</small></div>
       <div className="prow"><span>缩放</span><input aria-label="封面缩放" disabled={!ready||locked} type="range" min="1" max="3" step=".01" value={opts.zoom} onChange={e=>change({zoom:+e.target.value})}/><small>{Math.round(opts.zoom*100)}%</small></div>
       <div className="prow"><Move size={14}/><small>拖动画面调整位置 · 3:4</small><button disabled={!ready||locked} onClick={()=>{seek(0);change({at:0,x:.5,y:.5,zoom:1})}}><RotateCcw size={13}/>恢复首帧</button></div>
      </>:<>
        <div className="prow"><button aria-label={playing?'暂停':'播放'} onClick={()=>playing?video.current.pause():video.current.play()}>{playing?<Pause size={16}/>:<Play size={16}/>}</button>
        <input aria-label="视频进度" type="range" min="0" max={duration} step=".03" value={at} onChange={e=>seek(+e.target.value)}/><small>{clock(at)} / {clock(duration)}</small></div>
        {mode==='text'?<small>拖动画面移动文字，整段视频固定显示</small>:<button disabled={locked} onClick={()=>{video.current.pause();change({at:video.current.currentTime});modeTo('cover')}}>用当前画面做封面</button>}
      </>}
    </section>
    <section className="pinfo">
     <div className="pidentity">{acct.photo?<img src={urlOf(acct.photo)} alt=""/>:<b>{acct.name[0]}</b>}<div><strong>{acct.name}</strong><small>抖音 · @{acct.handle}</small></div>
     <span><Clock3 size={15}/>{r.time?r.time.slice(5).replace('T',' '):'待排期'}</span></div>
     {mode==='text'&&<div className="pwords">
      <label>全程文字<small>{Array.from(caption).length}/60</small></label>
      <textarea aria-label="全程文字" placeholder="输入想放在视频上的文字，可换行" readOnly={locked} maxLength={60} value={caption} rows={2} onChange={e=>{write(e.target.value);change({})}}/>
      <div className="prow">{colors.map(c=><button key={c} className="color" aria-label={'字色 '+c} style={{background:c}} disabled={locked} onClick={()=>change({color:c})}>{opts.color===c&&<Check size={14} color={c==='#282521'?'white':'#222'}/>}</button>)}
       <button aria-pressed={opts.back} disabled={locked} onClick={()=>change({back:!opts.back})}>深色底</button>
       <button disabled={locked} onClick={()=>{write('');change({})}}>清除</button></div>
      <div className="prow"><span>字号</span><input type="range" aria-label="字号" min="3" max="13" step=".5" disabled={locked} value={opts.size} onChange={e=>change({size:+e.target.value})}/><small>{opts.size}</small></div>
     </div>}
     <label htmlFor="proofTitle">视频文案 <small>作品标题</small></label>
     <textarea id="proofTitle" rows={3} readOnly={locked} value={title} onChange={e=>edit(e.target.value)}/>
     <label htmlFor="proofTags">发布话题 <small>{tags.split(/[\s#＃,，、]+/).filter(Boolean).length}/5</small></label>
     <textarea id="proofTags" rows={2} placeholder="#男装穿搭" value={tags} readOnly={locked} onChange={e=>tag(e.target.value)}/>
     <div className="productHead"><ShoppingBag size={17}/>关联商品<small>{r.linked?v.shops[r.shop]:'不挂车'}</small></div>
     {g?<div className="pcard"><button className="ppic" aria-label="放大商品首图" disabled={!photo} onClick={()=>zoomPhoto(true)}>
       {photo?<><img src={photo} alt={g.name} onError={()=>{image('');noPic(true)}}/><ZoomIn size={21}/></>:<small>{noImage?'暂无首图':'载入中'}</small>}</button>
       <div><strong>{g.name}</strong><small>货号 {g.sku}　·　已售 {g.sales}</small><small>商品 ID　{g.id}</small>
       <button onClick={async()=>{try{await navigator.clipboard.writeText(g.url);tell('已复制商品链接')}catch{warn('复制失败，请在商品库查看链接')}}}>复制商品链接</button></div></div>
       :r.linked&&<small>请先在工作台匹配商品</small>}
     {r.linked&&<><label htmlFor="proofCart">小黄车商品标题<small>{Array.from(cart).length}/10</small></label>
       <input id="proofCart" type="text" readOnly={locked} value={cart} onChange={e=>cartTitle(e.target.value)}/></>}
     {noImage&&<small>未获取商品首图，请在商品库同步后重试。</small>}
     {r.delivery&&<div className="readonly">作品已交接，仅供查看。{r.delivery}</div>}
     {!dirty&&(r.design.cover||r.design.overlay)&&<div className="prow">
       {r.design.cover&&<button disabled={busy} onClick={()=>download(false)}><Download size={14}/>另存封面</button>}
       {r.design.overlay&&<button disabled={busy} onClick={()=>download(true)}><Download size={14}/>另存带字视频</button>}</div>}
    </section>
  </div>
  <div className="pfoot">
   <button aria-label="上一条" disabled={!position[0]} onClick={()=>request(-1)}><ChevronLeft size={16}/></button>
   <small>{position[0]+1} / {position[1]}</small>
   <button aria-label="下一条" disabled={position[0]+1>=position[1]} onClick={()=>request(1)}><ChevronRight size={16}/></button>
   {confirm!==null?<><span>放弃未保存的修改？</span><button onClick={()=>confirmExit(null)}>继续编辑</button><button onClick={()=>confirm===0?close():step(confirm)}>放弃修改</button></>:<>
    <span role="status" className={error?'perror':''}>{error||(notice&&<Feedback dismiss={dismissNotice}>{notice}</Feedback>)||(busy?'处理中…':locked?'仅预览':'仅保存本机，不会发布')}</span>
    <button onClick={()=>request(0)} disabled={busy}>{locked?'关闭':'取消'}</button>
    {!locked&&<button className="primary" data-save-proof="" disabled={!dirty||busy} onClick={save}>保存修改</button>}
   </>}
  </div>
  {enlarge&&<div className="magnified" role="dialog" aria-label="商品首图" onClick={()=>zoomPhoto(false)}><button aria-label="关闭大图"><X size={21}/></button><img src={photo} alt={g.name}/><span>{g.sku}　{g.name}</span></div>}
 </dialog>
}
export default function Preview({v,id,send,set}){
 const r=v.rows.find(r=>r.id===id);
 if(!r)return null;
 const list=v.rows.filter(x=>v.modal==='send'?x.confirmed&&!x.armed&&(!x.delivery||x.canResume)&&(!v.focus||v.focus===x.id):v.modal==='review'?v.ids.includes(x.id)&&x.state===2:v.page===5?x.state===3||x.error:v.page===0?x.visible&&(!v.filter||v.filter===x.state):true);
 const i=list.findIndex(x=>x.id===id);
 return <><style>{sheet}</style><Proof key={id} v={v} r={r} send={send} close={()=>set(0)} position={i<0?[0,1]:[i,list.length]} step={n=>list[i+n]&&set(list[i+n].id)}/></>
}
