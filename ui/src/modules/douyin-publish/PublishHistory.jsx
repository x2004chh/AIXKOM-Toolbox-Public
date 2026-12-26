import React,{useState} from 'react';
import {useRecords,records,earlier} from '../../Records.jsx';

const key=r=>'pub:'+r.id;
export const submitted=r=>!!r.delivery&&!r.uncertain;
export const inWorkbench=(r,cfg)=>!r.removedAt&&(!submitted(r)||(!cfg.publish&&!cfg.archive[key(r)]&&!cfg.removed[key(r)]));
export function PublishHistory({v,send,Thumb,Paged,children}){
 const cfg=useRecords();
 const [mode,set]=useState('current'),[search,type]=useState(''),[day,pick]=useState(''),[account,filter]=useState('');
 const [ids,check]=useState([]),[confirm,ask]=useState(false);
 const reset=()=>{check([]);ask(false)};
 const change=tab=>{reset();type('');pick('');filter('');set(tab)};
 const groups={current:[],history:[],bin:[],old:[]};
 for(const r of v.rows){
   const stamp=r.removedAt||(submitted(r)&&cfg.removed[key(r)]);
   if(stamp)groups[earlier(cfg,stamp)?'old':'bin'].push(r);
   else if(submitted(r))groups.history.push(r);
   if(inWorkbench(r,cfg))groups.current.push(r);
 }
 const lastBatch=React.useRef(v.batch);
 React.useEffect(()=>{
   if(lastBatch.current!==v.batch&&v.batch>0)change('current');
   lastBatch.current=v.batch;
 },[v.batch]);
 const current=mode==='current',remove=mode==='history';
 const list=current?[]:groups[mode].filter(r=>(account===''||r.a===+account)&&(!day||r.time.startsWith(day))&&
   [r.name,r.title,r.sku,r.product,r.workId,v.accounts[r.a]?.name].join(' ').toLowerCase().includes(search.trim().toLowerCase()))
   .sort((a,b)=>b.time.localeCompare(a.time)||b.id-a.id);
 const picked=list.filter(r=>ids.includes(r.id));
 const all=list.length>0 && picked.length===list.length;
 const clear=groups.current.filter(r=>submitted(r)&&r.visible&&(!v.filter||v.filter===r.state));
 const blocked=v.busy||v.checking!=null;
 const move=async()=>{
   const drafts=picked.filter(r=>r.removedAt);
   if(drafts.length&&!await send({action:'restorehistory',keys:drafts.map(r=>r.id)})){ask(false);return}
   const receipts=picked.filter(submitted);
   if(receipts.length)await records(remove?'remove':'restore',{keys:receipts.map(key)});
   reset();
 };
 return <>
  <div className="flex calTools" style={{marginBottom:14,flexWrap:'wrap'}}>
   {Object.entries({current:'当前视频',history:'发布历史',bin:'已移除',old:'较早移除'}).map(([id,label])=>
    (id!=='old'||groups.old.length>0||mode===id)&&<button key={id} data-group={id} aria-pressed={mode===id} className={mode===id?'primary':''} onClick={()=>change(id)}>{label}（{groups[id].length}）</button>)}
   <span className="grow"/>
   {(current||mode==='history')&&<button disabled={blocked||!!v.armedCount} title="只读核对已到期的视频，不上传、不发布" onClick={()=>send({action:'recoverpublished'})}>同步已发布</button>}
   {current&&!!clear.length&&<button onClick={()=>records('archive',{keys:clear.map(key)})}>收起已完成（{clear.length}）</button>}
   <button disabled={blocked} data-newbatch onClick={async()=>{if(await send({action:'newbatch'}))change('current')}}>新建批次</button>
  </div>
  {cfg.error&&<p role="alert">{cfg.error}</p>}
  {current?children:<section className="panel">
   <div className="flex calTools" style={{flexWrap:'wrap'}}>
    <input type="search" placeholder="名称、文案、货号或作品 ID" value={search} onChange={e=>{reset();type(e.target.value)}}/>
    <select aria-label="历史账号" value={account} onChange={e=>{reset();filter(e.target.value)}}><option value="">全部账号</option>
     {v.accounts.map((a,i)=><option key={i} value={i}>{a.name}</option>)}</select>
    <input type="date" aria-label="计划日期" value={day} onChange={e=>{reset();pick(e.target.value)}}/>
    <button onClick={()=>change(mode)}>重置</button>
    <span className="grow"/>
    <label><input type="checkbox" checked={all} onChange={()=>{ask(false);check(all?[]:list.map(r=>r.id))}}/> 全选 {list.length} 条</label>
    <button disabled={blocked||!picked.length} data-history-action onClick={()=>ask(true)}>{remove?'移除选中':'恢复选中'}（{picked.length}）</button>
    {remove&&<button disabled={blocked||!list.length} onClick={()=>{check(list.map(r=>r.id));ask(true)}}>移除全部筛选结果</button>}
   </div>
   <p>{remove?'仅列出已确认的提交，定时成功仍需等到公开时间。移除记录会保留日历、平台回执和挂车额度记录。':'发布回执恢复到发布历史，草稿恢复到全部批次，需要重新排期。恢复不会触发发布。'}</p>
   {confirm&&<div className="flex calTools" role="group">共 {picked.length} 条，仅更改本地列表。{!remove&&picked.some(r=>!submitted(r))&&<strong>草稿恢复后需重新排期，不会自动发布。</strong>}
    <button onClick={()=>ask(false)}>取消</button><button className="primary" disabled={blocked||!picked.length} data-history-confirm onClick={move}>{remove?'确认移除':'确认恢复'}</button></div>}
   <Paged items={list} key={[mode,account,search,day].join('/')}>{r=>
    <div className="mini flex" key={r.id} style={{gap:16,padding:'13px 0',borderBottom:'1px solid var(--line)'}}>
     <input aria-label={'选择 '+r.name} type="checkbox" checked={ids.includes(r.id)} onChange={()=>{ask(false);check(ids.includes(r.id)?ids.filter(i=>i!==r.id):[...ids,r.id])}}/>
     <Thumb r={r}/>
     <div className="grow clip"><strong>{r.title||r.name}</strong><small style={{display:'block'}}>{v.accounts[r.a]?.name} · 第 {r.batch} 批 · {r.sku||'无货号'} · {r.name}</small>
      {r.workId&&<small>作品 ID {r.workId}</small>}</div>
     <div>{r.time.replace('T',' ')}<small style={{display:'block'}}>{!submitted(r)?'草稿 · 恢复后需重新排期':r.delivery}</small></div>
     {submitted(r)&&<button data-act={'calendar:'+r.id}>查看日历</button>}
    </div>}</Paged>
   {!list.length&&<p className="calEmpty">暂无符合条件的记录</p>}
  </section>}
 </>
}