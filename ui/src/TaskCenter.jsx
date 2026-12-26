import React, {useState,useEffect} from 'react';
import {invoke} from '@tauri-apps/api/core';
import {ListChecks,X} from 'lucide-react';

function Row({name,detail,children,value,max}){
 return <div style={{display:'flex',gap:14,alignItems:'center',borderTop:'1px solid var(--line)',padding:'16px 2px'}}>
  <div style={{flex:1,minWidth:0}}>
   <strong>{name}</strong><div style={{fontSize:13,color:'var(--secondary)',marginTop:6,overflowWrap:'anywhere'}}>{detail}</div>
   {!!max && <progress style={{width:'100%',marginTop:8,accentColor:'var(--accent)'}} max={max} value={value||0}/>}
  </div>{children}
 </div>
}
export default function TaskCenter({close,nav,history,progress}){
 const [state,set]=useState(null),[issue,warn]=useState(''),[busy,working]=useState(false);
 useEffect(()=>{
  let stop=false, timer;
  const poll=async()=>{
    try{
      const next=await invoke('liveclip_douyin',{request:{action:'task_center'}});
      if(!stop)set(next);
    }catch(e){if(!stop)warn(String(e))}
    if(!stop)timer=setTimeout(poll,2000);
  };
  poll();
  function key(e){if(e.key==='Escape')close()}
  document.addEventListener('keydown',key);
  return ()=>{stop=true;clearTimeout(timer);document.removeEventListener('keydown',key)}
 },[busy]);
 const {monitor:m,quick:q={},publish:p,inference:[running,waiting]=[]}=state||{};
 const link=(label,fn)=><button className="inline-link" disabled={busy} onClick={fn}>{label}</button>;
 const go=(label,key)=>link(label,()=>{close();nav(key)});
 const act=async action=>{
  if(!window.confirm('按原批次设置处理，已完成的内容会保留。继续吗？'))return;
  working(true);warn('');
  try{await invoke('liveclip_quick_cut',{request:{action}})}catch(e){warn(String(e))}finally{working(false)}
 };
 return <div className="modal-backdrop" onClick={close}>
  <section className="result-dialog" style={{width:'min(660px,92vw)',overflow:'auto'}} onClick={e=>e.stopPropagation()} role="dialog" aria-label="任务中心">
   <div style={{display:'flex',gap:10,alignItems:'center',marginBottom:12}}><ListChecks size={20}/><strong style={{flex:1,fontSize:19}}>任务中心</strong><button aria-label="关闭任务中心" className="icon-button" onClick={close}><X size={18}/></button></div>
   {issue&&<p role="alert">{issue}</p>}
   {!state?<p>正在读取本机任务…</p>:<>
    <Row name="直播监控" detail={m?(m.ready?'监控 '+(m.armed??'未知')+' 个房间 · 正在录制 '+m.recording+' 个':'后台正在连接录制器')+(m.age>15?' · 状态更新延迟':'')+(m.issue?' · '+m.issue:''):'未连接后台，请打开直播监控核实'}>{go('查看监控','liveclip')}</Row>
    <Row name="转录、筛选与导出" max={q.total} value={q.done} detail={q.total?[q.running?q.pausing?'正在暂停':'处理中':q.complete?'已结束':'待继续',q.label,q.done+' / '+q.total+' 条',q.failed?'失败 '+q.failed+' 条':'',q.name].filter(Boolean).join(' · '):q.label}>
    {q.running?!q.pausing&&link('暂停',()=>act('pause')):q.total>0&&(!q.complete?link('继续',()=>act('resume')):q.failed>0&&link('重试失败项',()=>act('retry')))}{go('查看批次','liveclip')}</Row>
    <Row name="本机推理队列" detail={(running?'正在处理 1 项':'空闲')+' · 等待 '+waiting+' 项'}/>
    <Row name="抖音发布" detail={!p?'发布计划尚未载入':p.total==null?'正在更新':(p.busy?p.msg+' · ':'')+'待办 '+p.total+' 条 · 本地待交接 '+p.pending+' 条 · 异常 '+p.failed+' 条'} max={p?.busy?p.progress?.[1]:0} value={p?.progress?.[0]}>{go('查看计划','douyin-publish')}</Row>
    <Row name="图片处理" detail={progress.running?'正在处理 '+progress.done+' / '+progress.total+' 项':'当前空闲'} max={progress.running?progress.total:0} value={progress.done}>{link('图片记录',()=>{close();history()})}</Row>
   </>}
  </section>
 </div>
}
