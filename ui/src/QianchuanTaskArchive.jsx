import Feedback from './Feedback.jsx';
import {useFeedback} from './useFeedback.js';
import {useRecords,records,earlier} from './Records.jsx';
import React,{useEffect,useRef,useState} from 'react';
import {Archive,FilePlus2,Pause,X} from 'lucide-react';
import {bridgeError} from './QianchuanDiagnostic';
import {batchRowId,checkedBatch} from './qianchuanWebBatchProgress';
import QianchuanTaskGuidance from './QianchuanTaskGuidance';

const stateNames={ready:'待提交',pending:'待提交',needs_draft:'待重试',product_failed:'失败',failed:'失败',
  skipped:'已跳过',delivery_conflict:'投放互斥',review:'待核对',submitted:'待回执',sending:'待回执',unknown:'待回执',
  published:'已发布',paused:'已发布并暂停',published_pause_pending:'已发布，待核对暂停'};
const same=(a,b)=>a?.batch_id && a.batch_id===b?.batch_id && a.account_id===b?.account_id;
const identity=row=>({batch_id:row.batch_id,advertiser_id:row.account_id});
const title=row=>row.title || '批量任务 '+row.batch_id.slice(-8);
function date(value){
  const stamp=new Date(typeof value==='number'?value*1000:value);
  return value && Number.isFinite(stamp.getTime())?stamp.toLocaleString('zh-CN',{timeZone:'Asia/Shanghai',year:'numeric',month:'2-digit',day:'2-digit',hour:'2-digit',minute:'2-digit',hour12:false}):'日期待核实';
}
function numbers(row){
  const counts=row.counts || {};
  return {total:row.total ?? row.rows?.length ?? 0,
    published:row.published_count ?? (counts.published || 0)+(counts.paused || 0)+(counts.published_pause_pending || 0),
    failed:row.failed_count ?? (counts.product_failed || 0)+(counts.failed || 0),receipt:row.receipt_pending_count ?? 0,
    remaining:row.remaining_count ?? 0};
}

export default function QianchuanTaskArchive({owner,ready,working,busy,batch,selectedId,call,onNew,onRestore,onUpdate,onConnect,onLock,accountNames}){
  const [open,setOpen]=useState(false),[list,setList]=useState(null),[view,setView]=useState(null);
  const [query,setQuery]=useState(''),[ownerFilter,setOwnerFilter]=useState(''),[edit,setEdit]=useState(null);
  const [pending,setPending]=useState(''),[error,setError]=useState(''),[notice,setNotice,dismissNotice]=useFeedback('', undefined, '千川乘方');
  const dialog=useRef(null),sequence=useRef(0),acting=useRef(false),mounted=useRef(true);
  const ownerRef=useRef(owner),current=useRef(null);
  ownerRef.current=owner;current.current={batch,working,busy};
  const canLeave=!working && !busy && !batch?.activity;
  useEffect(()=>{sequence.current++;setOpen(false);setList(null);setView(null);setEdit(null);setError('');setNotice('');},[owner]);
  useEffect(()=>{if(open){const el=dialog.current;el.showModal();return ()=>{if(el.open)el.close();};}},[open]);
  useEffect(()=>{mounted.current=true;return ()=>{mounted.current=false;sequence.current++;if(acting.current)onLock?.(false);};},[onLock]);
  async function request(action,data){
    const reply=await call('qianchuan_workbench_batch',action,data);
    if(!reply?.ok || !reply.data)throw bridgeError(reply,'本机任务记录暂时无法读取。');
    return reply.data;
  }
  async function load(){
    const key=++sequence.current;setError('');setList(null);
    try{
      const data=await request('archives',{});
      if(key!==sequence.current)return;
      if(!Array.isArray(data.archives) || data.archives.some(row=>!row?.account_id || !row.batch_id))throw Error('本机返回的存档列表不完整，请刷新。');
      setList(data.archives);
    }catch(e){if(key===sequence.current)setError(e.message);}
  }
  function show(){
    setOpen(true);setView(null);setEdit(null);setQuery('');setOwnerFilter('');void load();
  }
  function close(){if(acting.current)return;sequence.current++;setOpen(false);setError('');setEdit(null);setPending('');}
  async function inspect(row){
    const key=++sequence.current;setError('');setEdit(null);setPending('view');
    try{
      const data=checkedBatch(await request('status',identity(row)),row.account_id,row.batch_id);
      if(key===sequence.current)setView(data);
    }catch(e){if(key===sequence.current)setError(e.message);}
    finally{if(key===sequence.current)setPending('');}
  }
  async function change(kind,row,name){
    if(!ready || acting.current || !row || row.account_id!==owner)return;
    if(kind!=='archive' && (!canLeave || row.activity))return;
    if(kind==='archive' && (!same(row,current.current.batch) || row.archived || row.pause_requested || (busy && !working)))return;
    acting.current=true;setPending(kind);setError('');setNotice('');onLock?.(true);
    const scope=owner;
    try{
      const data=checkedBatch(await request(kind==='new'?'archive':kind,{...identity(row),...(name===undefined?{}:{title:name})}),scope,row.batch_id);
      if(!mounted.current || ownerRef.current!==scope)return;
      if((kind==='archive' || kind==='new') && !data.archived && !data.pause_requested)throw Error('本机尚未确认存档，请刷新任务状态。');
      if(kind==='rename_archive' && data.title!==name)throw Error('任务名称尚未保存，请刷新后核对。');
      if(kind==='restore' && (data.archived || data.pause_requested || data.activity))throw Error('本任务尚未完成安全暂停，请稍后刷新。');
      if(same(data,current.current.batch))onUpdate(data);
      if(kind==='restore'){setOpen(false);onRestore(data);setNotice('已恢复「'+title(data)+'」，等待你确认继续处理。');}
      else if(kind==='new' && !data.activity && !current.current.working && !data.pause_requested){setOpen(false);onNew();setNotice('正在准备新任务。');}
      else if(kind==='archive' || kind==='new'){setNotice(data.archive_message || (data.activity?'正在完成当前商品，随后暂停本地任务。':'任务已存档。'));}
      else {setEdit(null);if(same(data,view))setView(data);await load();}
    }catch(e){if(mounted.current && ownerRef.current===scope)setError(e.message);}
    finally{acting.current=false;if(mounted.current){setPending('');onLock?.(false);}}
  }
  function fresh(){
    if(!ready || !canLeave || acting.current || !owner)return;
    if(batch && !batch.archived){void change('new',batch);return;}
    setError('');setNotice('正在准备新任务。');onNew();
  }
  const cfg=useRecords(),[section,setSection]=useState('main');
  const keyOf=r=>'qc:'+r.account_id+':'+r.batch_id;
  const done=r=>{
    const n=numbers(r);
    return !r.activity && !r.pause_requested && !n.receipt && !n.remaining && !n.failed && !r.conflict_count && n.total>0 && n.published>=n.total;
  };
  const group=r=>{
    if (!done(r)) return 'main';
    const stamp=cfg.removed[keyOf(r)];
    if(stamp)return earlier(cfg,stamp)?'old':'bin';
    return cfg.auto||cfg.archive[keyOf(r)]?'history':'main';
  };
  const visible=(list || []).filter(r=>(section==='all'||group(r)===section) && (!ownerFilter || r.account_id===ownerFilter) &&
    [title(r),r.account_id,r.batch_id,...(r.account_ids || [])].join(' ').toLowerCase().includes(query.trim().toLowerCase()));
  const people=row=>(row.account_ids || []).map(id=>row.account_id===owner && accountNames?.get(id) || id).join('、') || '未记录抖音号';
  const saving=!!pending && pending!=='view';
  const missing=!!selectedId && !batch && list && !list.some(r=>r.account_id===owner && r.batch_id===selectedId);
  return <section className="qc-task-toolbar" aria-label="本机任务">
    <div><strong>{batch?title(batch):'新任务'}</strong>
      <small>{batch?(batch.activity && batch.pause_requested?'等当前商品处理完后存档':batch.archived?'已存档':'本机已保存'):'选择商品和抖音号后准备计划'}</small></div>
    <div className="qc-controls"><button type="button" onClick={show} disabled={!ready || saving}><Archive size={15}/>任务存档</button>
      {batch && !batch.archived && <button type="button" disabled={!ready || saving || batch.pause_requested || (busy && !working)}
        onClick={()=>change('archive',batch)}><Pause size={14}/>{batch.pause_requested?'正在安全暂停':'暂停并存档'}</button>}
      {batch?.archived && <button type="button" disabled={!ready || saving || !canLeave || !!batch.pause_requested} onClick={()=>change('restore',batch)}>恢复当前任务</button>}
      <button type="button" disabled={!ready || !owner || !canLeave || saving} onClick={fresh}><FilePlus2 size={15}/>新建任务</button></div>
    {batch && <p className="qc-help">{batch.pause_requested?'正在完成当前商品，随后暂停本地队列。':batch.archived?'未建部分已存入此任务。':'暂停只停止本地队列。'}已建计划保持原状态。</p>}
    {!open && (error || notice) && <p className={error?'qc-alert error':'qc-help'} role={error?'alert':'status'}>{error || <Feedback dismiss={dismissNotice}>{notice}</Feedback>}</p>}
    {open && <dialog className="qc-catalog-dialog qc-task-dialog" data-detail={!!view || undefined} ref={dialog} onCancel={e=>{e.preventDefault();close();}} aria-label="任务存档">
      <header className="qc-catalog-heading"><div><h2>任务存档</h2><small>{view?'已保存的任务详情':'本机各投放户的批次与处理进度'}</small></div>
        <button type="button" disabled={saving} aria-label="关闭任务存档" onClick={close}><X size={18}/></button></header>
      {error && <p role="alert" className="qc-alert error">{error}</p>}
      {missing && <p className="qc-help">本机档案中找不到上次打开的任务。 <button type="button" disabled={saving || busy} onClick={()=>{close();onNew();}}>返回新任务</button></p>}
      {view?<><div className="qc-controls"><button type="button" disabled={saving} onClick={()=>{setView(null);setEdit(null);void load();}}>返回任务列表</button>
        <strong>{title(view)}</strong></div><p className="qc-task-meta">投放户 {view.account_id} · 抖音号 {people(view)} · {date(view.created_at)}</p>
        <p className="qc-task-meta">每条日预算 ¥{view.budget ?? '待核实'} · 目标 ROI {view.roi ?? '待核实'} · {view.rows.length} 条计划</p>
        <div className="qc-scroll"><table><thead><tr><th>计划 / 商品 ID</th><th>本条抖音号</th><th>状态</th><th>处理说明</th></tr></thead>
          <tbody>{view.rows.map(r=><tr key={batchRowId(r)}><td>{r.plan_name || '待生成'}<small>{r.product_id}</small></td><td>{(r.account_ids || r.target_account_ids || []).join('、') || '待核实'}</td>
            <td>{r.blocked_by_receipt?'同商品暂缓':stateNames[r.status] || r.status}{r.plan_id && <small>{r.plan_id}</small>}</td><td>{r.message}<QianchuanTaskGuidance row={r}/></td></tr>)}</tbody></table></div>
        {view.account_id===owner?<div className="qc-controls"><button type="button" className="qc-primary" disabled={saving || !canLeave || !!view.activity} onClick={()=>change('restore',view)}>恢复此任务</button></div>:
          <p className="qc-help">切回投放户 {view.account_id} 后可恢复此任务。{onConnect && <button type="button" className="qc-link" disabled={!canLeave} onClick={()=>{close();onConnect();}}>切换投放户</button>}</p>}</>:
        <><div className="qc-controls qc-task-filters"><label>记录范围<select value={section} onChange={e=>setSection(e.target.value)}>
          <option value="main">当前与待处理</option><option value="history">已完成</option>
          <option value="bin">已移除</option><option value="old">较早移除</option><option value="all">全部批次</option>
          </select></label><label>搜索任务<input type="search" placeholder="任务名称、抖音号或投放户" value={query} onChange={e=>setQuery(e.target.value)}/></label>
          <label>投放户<select aria-label="按投放户筛选" value={ownerFilter} onChange={e=>setOwnerFilter(e.target.value)}><option value="">全部投放户</option>
            {[...new Set((list || []).map(r=>r.account_id))].map(id=><option key={id} value={id}>{id}</option>)}</select></label>
          <button type="button" disabled={saving} onClick={load}>刷新存档</button></div>
        {cfg.error&&<p role="alert">{cfg.error}</p>}
        <p className="qc-help">移除只整理本地列表。投放计划与操作回执保留，待回执批次始终可见。</p>
        {list===null?<p role="status">{error?'暂未取得任务列表。':'正在读取本机任务…'}</p>:!visible.length?<p>没有符合条件的任务。</p>:
          <ul className="qc-task-list">{visible.map(row=>{
            const n=numbers(row),mine=row.account_id===owner,isEdit=same(edit?.row,row);
            return <li key={row.account_id+'|'+row.batch_id}>
              <div className="qc-task-copy"><strong>{title(row)}</strong><small>{date(row.created_at)} · {row.activity?'处理中':row.archived?'已存档':row.started?'已保存':'待开始'}</small>
                <span>投放户 {row.account_id} · {people(row)}</span>
                <span>已发布 {n.published} / {n.total} · 失败 {n.failed} · 待回执 {n.receipt} · 剩余可处理 {n.remaining}{row.conflict_count>0 && ' · 互斥 '+row.conflict_count}</span></div>
              <div className="qc-controls"><button type="button" disabled={!!pending} onClick={()=>inspect(row)}>查看</button>
                {done(row)&&<button type="button" disabled={saving} onClick={()=>records(cfg.removed[keyOf(row)]?'restore':'remove',{keys:[keyOf(row)]})}>{cfg.removed[keyOf(row)]?'放回列表':'移除记录'}</button>}
                {mine && <><button type="button" disabled={!!pending || !canLeave || !!row.activity} onClick={()=>change('restore',row)}>恢复</button>
                  <button type="button" disabled={!!pending || !canLeave || !!row.activity} onClick={()=>setEdit({row,name:title(row)})}>改名</button></>}</div>
              {isEdit && <form className="qc-controls" onSubmit={e=>{e.preventDefault();const value=edit.name.trim();if(value)void change('rename_archive',row,value);}}>
                <label>任务名称<input autoFocus required maxLength={100} value={edit.name} onChange={e=>setEdit({row,name:e.target.value})}/></label>
                <button type="submit" disabled={saving || !edit.name.trim()}>保存名称</button><button type="button" disabled={saving} onClick={()=>setEdit(null)}>取消</button></form>}
            </li>;})}</ul>}</>}
    </dialog>}
  </section>;
}
