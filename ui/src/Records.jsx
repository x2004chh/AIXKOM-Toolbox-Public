import React,{useState,useEffect,useSyncExternalStore} from 'react';
import {invoke} from '@tauri-apps/api/core';

let prefs={auto:true,publish:true,failed:false,days:30,archive:{},removed:{}};
const listeners=new Set();
const subscribe=f=>{listeners.add(f);return ()=>listeners.delete(f)};
const snapshot=()=>prefs;
const native=request=>invoke('record_center',{request});
let queue=Promise.resolve();
export function records(action,params={}){
  queue=queue.then(async()=>{
    try{
      prefs=await native({action,...params});
      listeners.forEach(f=>f());
      return true;
    }catch(err){
      prefs={...prefs,error:String(err)};
      listeners.forEach(f=>f());
      return false;
    }
  });
  return queue;
}
export function useRecords(){return useSyncExternalStore(subscribe,snapshot,snapshot)}
export const earlier=(cfg,when)=>!!(cfg.days && when && Date.now()/1000-Number(when)>=cfg.days*86400);
export const imageKey=h=>'img:'+(h.id||[h.created_at,h.tool,h.total].join(':'));
const needs=h=>!!(h.failed||h.needs_review);
export const recentImages=(history,cfg)=>history.filter(h=>!cfg.removed[imageKey(h)]&&!cfg.archive[imageKey(h)]&&!(cfg.failed&&needs(h))).slice(0,3);
const bar={display:'flex',alignItems:'center',flexWrap:'wrap',gap:10,margin:'10px 0'};
export function DataSettings(){
 const cfg=useRecords(),[disk,setDisk]=useState(null),[confirm,ask]=useState(false),[busy,setBusy]=useState(false);
 const set=(key,value)=>records('set',{key,value});
 async function inspect(clear=false){
   setBusy(true);ask(false);
   try{setDisk({...await native({action:clear?'clearPreview':'inspect',confirmed:clear}),cleared:clear})}
   catch(e){setDisk({error:String(e)})}
   finally{setBusy(false)}
 }
 return <>
  {[['auto','完成后自动归档任务'],['publish','抖音确认提交后移至发布历史'],['failed','自动归档已结束的失败记录（图片和剪辑）']].map(([k,label])=>
    <label key={k} style={bar}><input type="checkbox" checked={cfg[k]} onChange={e=>set(k,e.target.checked)}/>{label}</label>)}
  <label style={bar}>已移除记录分组<select value={cfg.days} onChange={e=>set('days',Number(e.target.value))}>
    {[7,30,90,0].map(n=><option key={n} value={n}>{n?'最近 '+n+' 天':'不限时间'}</option>)}</select></label>
  <p className="helper">到期后归入「较早移除」，仍可恢复。历史长期保留。移除记录不删除原片、字幕、导出文件或回执。</p>
  {cfg.error&&<p role="alert">{cfg.error}</p>}
  <div style={bar}><button className="inline-link" disabled={busy} onClick={()=>inspect()}>检查视频预览缓存</button>
    {disk&&!disk.error&&<span>{disk.cleared&&<>清理成功 {disk.removed||0} 个 · 已移除 {((disk.freed||0)/1048576).toFixed(1)} MB · </>}跳过 {disk.skipped||0} 个 · 失败 {disk.failed||0} 个 · {disk.available!=null&&<>磁盘可用 {(disk.available/1073741824).toFixed(1)} GB · </>}预览缓存剩余 {disk.count} 个 · {(disk.bytes/1048576).toFixed(1)} MB</span>}
    {!!disk?.count&&!busy&&!confirm&&<button className="inline-link" onClick={()=>ask(true)}>清理预览缓存</button>}
  </div>
  {disk?.error&&<p role="alert">{disk.error}</p>}
  {confirm&&<div style={bar}>只删除发布预览转码副本，下次预览会重新生成。
    <button onClick={()=>ask(false)}>取消</button><button onClick={()=>inspect(true)}>确认清理</button></div>}
 </>
}

export function ImageHistory({history,Row}){
 const cfg=useRecords(),[tab,choose]=useState('all'),[q,search]=useState(''),[limit,more]=useState(30),[ask,confirm]=useState(null);
 const group=h=>cfg.removed[imageKey(h)]?(earlier(cfg,cfg.removed[imageKey(h)])?'old':'bin'):'all';
 const [page,openPage]=useState(-1),[archive,setArchive]=useState({pages:0,rows:[]});
 useEffect(()=>{let live=true;setArchive({rows:[],pages:0});native({action:'olderImages',page:Math.max(0,page)}).then(result=>{if(live)setArchive(result)}).catch(e=>{if(live)setArchive({rows:[],pages:0,error:String(e)})});return()=>{live=false}},[history,page]);
 const rows=(page<0?history:archive.rows).filter(h=>group(h)===tab && [h.created_at,h.output,h.name,h.tool,({compressor:'压缩',watermark:'水印',color_grade:'调色'})[h.tool]].join(' ').toLowerCase().includes(q.trim().toLowerCase()));
 useEffect(()=>{more(30);confirm(null)},[q,tab,page,history]);
 const apply=items=>records(tab==='all'?'remove':'restore',{keys:items.map(imageKey)});
 return <div className="history-list"><h3>图片处理记录</h3>
 {cfg.historyIssue&&<p role="alert">原历史文件异常或有记录待合并。请保留原文件，修复后下次导出会自动合并。</p>}
 {archive.error&&<p role="alert">{archive.error}</p>}
 {(archive.pages>0||page>=0)&&<div style={bar}><button disabled={page<0} onClick={()=>openPage(page-1)}>较新记录</button>第 {page+2} / {archive.pages+1} 页 · 搜索与批量操作仅限本页<button disabled={page+1>=archive.pages} onClick={()=>openPage(page+1)}>较早记录</button></div>}
 <div style={bar}><select aria-label="图片记录范围" value={tab} onChange={e=>choose(e.target.value)}><option value="all">历史记录</option><option value="bin">已移除</option><option value="old">较早移除</option></select>
 <input type="search" style={{width:150}} placeholder="工具、日期或目录" value={q} onChange={e=>search(e.target.value)}/>
 <button className="inline-link" disabled={!rows.length} onClick={()=>confirm(rows)}>{tab==='all'?'移除':'恢复'}{q?'筛选结果':'全部'}（{rows.length}）</button></div>
 {ask&&<div style={bar}>仅更改 {ask.length} 条列表记录，保留文件。
 <button onClick={()=>confirm(null)}>取消</button><button onClick={()=>{apply(ask);confirm(null)}}>确认</button></div>}
 {cfg.error&&<p role="alert">{cfg.error}</p>}
 {rows.slice(0,limit).map(h=><div key={imageKey(h)} style={{display:'grid',gridTemplateColumns:'minmax(0,1fr) auto'}}>
  <Row item={h}/><button className="inline-link" onClick={()=>apply([h])}>{tab==='all'?'移除':'恢复'}</button></div>)}
 {!rows.length&&<p className="helper">暂无符合条件的记录。</p>}
 {rows.length>limit&&<button onClick={()=>more(limit+30)}>再显示 30 条</button>}
 </div>
}