import {useRecords,earlier} from '../../Records.jsx';
import React, {useCallback, useEffect, useRef, useState} from 'react';
import {invoke} from '@tauri-apps/api/core';
import {ArchiveRestore, ChevronLeft, ChevronRight, ListChecks, Search, Trash2, X} from 'lucide-react';
import {available} from './client.js';
import {useAction, useView} from './session.js';
import {ActionStatus, ViewStatus} from './Workspace.jsx';
import './taskHistory.css';

export const kindLabels = {import:'导入录像',recording:'录制直播',monitor:'监控直播间',rules:'规则选段',transcribe:'转写字幕',export:'导出视频'};
const labels = {running:'进行中', queued:'排队中', stopping:'停止中', recovering:'恢复中', paused:'已暂停',
  succeeded:'已完成', failed:'失败', cancelled:'已取消'};
const ended = task => ['succeeded','failed','cancelled'].includes(task.state);
const rank = task => ended(task) ? 2 : task.state === 'queued' ? 1 : 0;
const target = task => ({task_id:task.task_id,revision:task.revision});
const errorText = {disk_low:'磁盘空间不足，腾出空间后再试。',disk_full:'磁盘空间已满。',db_no_space:'工作区空间不足。',
  capability_unavailable:'所需组件不可用，请检查设置。',interrupted:'处理被中断，可以重试。',verification_failed:'未通过文件检查，请检查录像或字幕。',
  insufficient_evidence:'无法确认录像的有效区间，请检查原片。',storage_busy:'文件正在使用，请稍后重试。',publication_conflict:'保存位置已被占用，请检查输出目录。'};
const size = 30;
async function request(payload) {
  try {return await invoke('liveclip_task_history',{request:payload});}
  catch(e) {throw new Error(typeof e === 'string' ? e : e.message || '未能更新任务记录，请重试。');}
}

function Subject({item}) {
  const {task,title,names,description,minor} = item;
  const progress = task.checkpoint?.position;
  const error = task.error;
  return <div className="lc-job-subject">
    <div><b>{title || kindLabels[task.kind] || '工作记录'}</b>
      {names.length > 0 && <span title={names[0]}>{names[0]}</span>}</div>
    {names.length > 1 && <details><summary>共 {names.length} 个文件</summary>
      {names.slice(1).map((name,i)=><p key={i}>{name}</p>)}</details>}
    {minor && <small className="lc-job-warn">已容错导入，个别画面可能有瑕疵，请在使用前检查。</small>}
    {item.completed_later && <details><summary>这次未完成，{task.kind==='import'?'同一原片后来已导入':'同一录像后来已转写'}，无需重试</summary>
      <small>{description || errorText[error?.code] || '当时未完成处理。'}</small></details>}
    {error && !item.completed_later && <small className="lc-job-reason">{description || errorText[error.code] || '处理失败，请检查相关素材和设置。'}</small>}
    {!item.completed_later && task.kind === 'transcribe' && progress?.total_windows > 0 &&
      <small>已转写 {progress.completed_windows} / {progress.total_windows} 段</small>}
    {task.cancel_requested && !ended(task) && <small>正在等待安全取消</small>}
  </div>;
}

export default function TaskHistory({client,features,query,selection,setSelection,refresh}) {
  const load = useCallback(()=>request({action:'list'}),[]);
  const history = useView(load,query);
  const {status,run} = useAction(()=>{history.retry();refresh();});
  const [search,searchFor] = useState('');
  const [filter,setFilter] = useState('');
  const [scope,setScope] = useState('main');
  const [page,setPage] = useState(0);
  const [chosen,choose] = useState({});
  const [confirm,ask] = useState(null);
  const [focus,focusOn] = useState(null);
  const root = useRef(null);
  const items = history.data?.items || [];
  const canControl = available(features,'task_control');
  const visible = items.filter(item=>!item.removed && !item.operation);
  const cfg=useRecords();
  const archived=row=>ended(row.task)&&(row.task.state!=='failed'||row.completed_later||cfg.failed);
  const done=visible.filter(archived);
  const pending=visible.filter(r=>!archived(r));
  const removed=items.filter(r=>r.removed&&!earlier(cfg,r.removed_at));
  const old=items.filter(r=>r.removed&&earlier(cfg,r.removed_at));
  const recordings=items.filter(r=>!r.removed&&['monitor','recording'].includes(r.task.kind));
  const active = visible.filter(row=>!ended(row.task));
  const completed = visible.filter(row=>ended(row.task));
  const operations = items.filter(item=>item.operation && !item.removed);
  const pool = ({old,removed,operations,recordings,history:done,all:visible,main:cfg.auto?pending:visible})[scope];
  const text = search.trim().toLowerCase();
  const filtered = pool.filter(row=> (!focus || row.task.task_id===focus) &&
    (!filter || (row.completed_later ? 'resolved' : row.task.state)===filter) && (!text || [row.title,...row.names].some(name=>name.toLowerCase().includes(text))))
    .sort((a,b)=>rank(a.task)-rank(b.task));
  const last = Math.max(0,Math.ceil(filtered.length/size)-1);
  const current = Math.min(page,last);
  const rows = filtered.slice(current*size,(current+1)*size);
  const selected = row => ended(row.task) && chosen[row.task.task_id] === row.task.revision;
  const picked = filtered.filter(selected);
  const clearable = filtered.filter(row=>ended(row.task));
  const narrowed = !!(focus || text || filter);
  const toClear=scope==='main'&&!narrowed?completed:clearable;
  const eligible = rows.filter(r=>ended(r.task));
  const all = eligible.length>0 && eligible.every(selected);
  const restoring = scope==='removed'||scope==='old';
  const busy = status.busy || !!confirm;

  useEffect(()=>{
    if(query.enabled&&selection.openRecordings){
      switchTo('recordings');
      setSelection({openRecordings:false});
    }
  },[query.enabled,selection.openRecordings]);
  function reset() {setPage(0);choose({});ask(null);focusOn(null);}
  function switchTo(value) {reset();setScope(value);setFilter('');searchFor('');}
  useEffect(()=>{
    if (!query.enabled || !selection.taskFocus || !history.data || history.loading) return;
    const row = items.find(item=>item.task.task_id===selection.taskFocus);
    switchTo(row?.removed ? (earlier(cfg,row.removed_at)?'old':'removed') : row?.operation?'operations':row&&archived(row)?'history':'main');
    if (row) focusOn(row.task.task_id);
    setSelection({taskFocus:null});
    root.current?.scrollIntoView({block:'start'});
  },[query.enabled,selection.taskFocus,history.data,history.loading]);
  function select(targets,value) {
    const updated={...chosen};
    for(const {task} of targets) {
      if(value) updated[task.task_id]=task.revision;
      else delete updated[task.task_id];
    }
    choose(updated);
  }
  function control(task,retry) {
    const action=retry ? client.retry : client.cancel;
    run(cmd=>action(cmd,task.task_id),retry ? '已重新排队。' : '已请求取消。',
      {key:(retry?'retry:':'cancel:')+task.task_id,revision:task.revision});
  }
  function remove(entries,clear=false) {
    ask({action:restoring?'restore':'remove',targets:entries.map(r=>target(r.task)),clear});
  }
  async function apply() {
    const intent=confirm;
    ask(null);
    const retry=intent.action==='retry_minor';
    const payload=retry ? {action:intent.action,...target(intent.row.task)} : {action:intent.action,targets:intent.targets};
    const result=await run(()=>request(payload),reply=>retry ? '已使用原缓存重新检查，结果将显示在这条任务上。' :
      (intent.action==='restore'?'已恢复 ':'已移除 ')+reply.changed+' 条记录。');
    if(result) {choose({});setPage(0);if(!retry)focusOn(null);}
    else history.retry();
  }

  return <section ref={root} className="lc-jobs" aria-label="任务队列">
    <div className="lc-job-heading">
      <h3><ListChecks size={18}/>任务队列</h3>
      <small>{active.length} 条未结束 · {completed.length} 条已结束</small>
      <div className="lc-job-actions">
        <button disabled={busy || !picked.length} onClick={()=>remove(picked)}>
          {restoring ? <ArchiveRestore size={15}/> : <Trash2 size={15}/>}{restoring?'恢复选中':'移除选中'}{picked.length>0 && '（'+picked.length+'）'}</button>
        {!restoring && <button disabled={busy || !toClear.length}
          onClick={()=>remove(toClear,true)}>{narrowed?'清除筛选中已结束的记录':'一键清除已结束'}</button>}
      </div>
    </div>
    <div className="lc-job-tools">
      <div className="lc-job-search"><Search size={16}/>
        <input type="search" placeholder="搜索录像、主播或任务" aria-label="搜索录像、主播或任务"
          disabled={busy} value={search} onChange={e=>{reset();searchFor(e.target.value);}}/></div>
      <select value={filter} aria-label="任务状态" disabled={busy} onChange={e=>{reset();setFilter(e.target.value);}}>
        <option value="">全部状态</option>
        {Object.entries(labels).map(([state,name])=><option key={state} value={state}>{name}</option>)}
        <option value="resolved">后续已完成</option>
      </select>
      <select value={scope} aria-label="记录范围" disabled={busy} onChange={e=>switchTo(e.target.value)}>
        <option value="main">{cfg.auto?'当前与待处理（'+pending.length+'）':'当前任务（'+visible.length+'）'}</option>
        <option value="history">已归档任务（{done.length}）</option>
        <option value="recordings">录制与监控记录（{recordings.length}）</option>
        <option value="all">全部任务（{visible.length}）</option>
        <option value="old">较早移除（{old.length}）</option>
        <option value="operations">操作回执（{operations.length}）</option>
        <option value="removed">已移除（{removed.length}）</option>
      </select>
      {focus && <button disabled={busy} onClick={()=>switchTo('all')}><X size={14}/>查看全部任务</button>}
    </div>
    {scope==='main'&&cfg.auto&&done.length>0&&<button disabled={busy} onClick={()=>switchTo('history')}>查看已归档任务（{done.length}）</button>}
    <ActionStatus status={status}/>
    <ViewStatus view={history}/>
    {confirm && <div className="lc-job-confirm" role="group" aria-label="确认操作">
      {confirm.action==='retry_minor' ? <div>
        <strong>容错重试 · {confirm.row.names[0]}</strong>
        <p>复用已导入的文件副本。只有能完整解码、仅有少量局部画面报错时才允许通过，并标记需检查。原片不会被改写。</p>
      </div> : <div>
        <strong>{restoring?'恢复':confirm.clear?(narrowed?'清除筛选中已结束的':'移除所有页已结束的（含失败和已归档）'):'移除选中的'} {confirm.targets.length} 条记录？</strong>
        <p>{restoring?'恢复后可在原列表中查看。':'只移除记录，可在「已移除」中恢复。不会中断任务，也不会删除录像、字幕、剪辑结果或缓存。'}</p>
      </div>}
      <div className="lc-job-actions">
        <button onClick={()=>ask(null)}>取消</button>
        <button className="lc-primary" onClick={apply}>{confirm.action==='retry_minor'?'确认容错重试':restoring?'确认恢复':'确认移除'}</button>
      </div>
    </div>}
    <div className="lc-job-table">
      <div className="lc-job-row lc-job-head">
        <input type="checkbox" aria-label="全选本页已结束任务" checked={all} disabled={busy || !eligible.length}
          onChange={e=>select(eligible,e.target.checked)}/>
        <span>任务与录像名称</span><span>提交时间</span><span>状态</span><span>操作</span>
      </div>
      {!history.loading && !rows.length && <p className="lc-muted">{restoring?'没有匹配的已移除记录。':'没有匹配的任务。'}</p>}
      {rows.map(item=>{
        const {task}=item;
        const failed=task.state==='failed';
        const canRetry=!item.completed_later && (failed || task.state==='paused') && task.kind!=='export' && task.kind!=='recording';
        const canCancel=!ended(task) && !task.cancel_requested && task.state!=='stopping' && task.kind!=='recording';
        const date=new Date(item.created_at_ms);
        return <div className="lc-job-row" key={task.task_id} data-state={item.completed_later?'resolved':task.state} data-selected={selected(item)}>
          <input type="checkbox" disabled={busy || !ended(task)} checked={selected(item)}
            aria-label={'选择 '+item.title+' '+item.names.join('、')} onChange={e=>select([item],e.target.checked)}/>
          <Subject item={item}/>
          <time title={date.toLocaleString('zh-CN')}>{date.toLocaleString('zh-CN',{month:'2-digit',day:'2-digit',hour:'2-digit',minute:'2-digit',hour12:false})}</time>
          <span className="lc-job-status">{item.completed_later?'后续已完成':labels[task.state] || '等待处理'}</span>
          <div className="lc-job-actions">
            {!restoring && canControl && canCancel && <button disabled={busy} onClick={()=>control(task,false)}>取消任务</button>}
            {!restoring && canControl && canRetry && (item.can_retry_minor ?
              <button disabled={busy} onClick={()=>ask({action:'retry_minor',row:item})}>容错重试</button> :
              <button disabled={busy} onClick={()=>control(task,true)}>重试任务</button>)}
            {ended(task) && <button disabled={busy} onClick={()=>remove([item])}>{restoring?'恢复':'移除'}</button>}
          </div>
        </div>;
      })}
    </div>
    <div className="lc-job-tools">
      <small>共 {filtered.length} 条 · 仅已结束的记录可移除</small>
      {last>0 && <div className="lc-job-actions">
        <button aria-label="上一页任务" disabled={busy || !current} onClick={()=>setPage(current-1)}><ChevronLeft size={14}/></button>
        <small>{current+1} / {last+1}</small>
        <button aria-label="下一页任务" disabled={busy || current===last} onClick={()=>setPage(current+1)}><ChevronRight size={14}/></button>
      </div>}
    </div>
  </section>;
}

