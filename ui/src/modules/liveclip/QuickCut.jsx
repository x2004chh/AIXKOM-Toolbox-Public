import Feedback from '../../Feedback.jsx';
import {useFeedback, NOTICE_MS} from '../../useFeedback.js';
import {useRecords,earlier,records} from '../../Records.jsx';
import React, {useEffect, useRef, useState} from 'react';
import {invoke} from '@tauri-apps/api/core';
import {ArrowRight, Captions, Check, ChevronDown, CircleCheck, Folder, FolderOpen, FolderOutput, Pause, Pencil, Play, Scissors, Sparkles} from 'lucide-react';
import {useSavedAi} from './AiPanel.jsx';
import {timeLabel} from './MediaTimeline.jsx';
import './quickCut.css';

const labels = {queued:'等待导入', running:'正在检查录像', recovering:'正在恢复', paused:'导入已暂停',
  stopping:'正在停止', succeeded:'可剪辑', failed:'未通过检查', cancelled:'已取消', partial:'待修复'};
const stages = {waiting:'等待导入', ready:'等待处理', speech:'转录字幕', rules:'筛选片段', render:'导出半成品',
  empty:'未找到同时符合规则和时长的完整讲解', failed:'未完成', done:'已导出'};
const canPick = row => !row.removed && ['queued','running','recovering','succeeded'].includes(row.state);
const canRemove = row => row.nativeRecording ? row.sealed && row.state==='succeeded' : row.task_id && Number.isInteger(row.revision) && ['failed','cancelled','succeeded'].includes(row.state);
const selectable = row => canPick(row) || canRemove(row) || row.can_retry;
const keyOf = row => row.task_id ? row.task_id + '/' + row.ordinal : row.media_id;
const sourceOf = row => row.task_id ? {task_id:row.task_id,ordinal:row.ordinal} : {media_id:row.media_id};
const message = e => typeof e === 'string' ? e : e.message || '操作未完成，请重试。';
const request = payload => invoke('liveclip_quick_cut', {request:payload});

export function useQuickCut(enabled, selection, media, fresh) {
  const [data,setData] = useState(null);
  const [loadError,setError] = useState('');
  const [tick,refresh] = useState(0);
  const [keys,select] = useState(null);
  const [filter,changeFilter] = useState('all');
  const reload = () => refresh(n => n+1);
  useEffect(() => {
    if (!enabled) return;
    let alive = true, timer, failures = 0;
    async function poll() {
      try {
        const next = await request({action:'list'});
        if (!alive) return;
        failures = 0;
        setData(next);
        setError('');
        const pending = next.running || next.imports.some(r => canPick(r) && !r.media_id);
        timer = setTimeout(poll, pending ? 1700 : 8000);
      } catch(e) {
        if (!alive) return;
        // A background read may be briefly blocked while a worker saves its
        // checkpoint. Keep the last snapshot and retry only the read request.
        failures++;
        if (failures >= 2) setError(message(e) + ' · 正在自动刷新进度');
        timer = setTimeout(poll, [650, 1700, 3500, 8000][Math.min(failures-1,3)]);
      }
    }
    poll();
    return () => {alive = false; clearTimeout(timer);};
  }, [enabled,tick,fresh]);
  useEffect(() => {select(null);changeFilter('all');}, [fresh,selection.recordingId]);
  const imports = data?.imports || [];
  const names = new Map(imports.filter(i => i.media_id).map(i => [i.media_id,i.display_name]));
  const cfg=useRecords();
  const catalog = media.filter(m => !names.has(m.media_id) && (!selection.recordingId || m.recording_id === selection.recordingId))
    .map((m,index) => ({...m,nativeRecording:true,removed:!!cfg.removed['media:'+m.media_id],removed_at:cfg.removed['media:'+m.media_id],state:m.sealed ? 'succeeded' : 'partial',
      display_name:m.display_name || (m.recording_id ? '直播录像 ' : '本地录像 ') + (index+1)}));
  // The media index also contains the published imports. Resolve names first
  // so an archived recording cannot reappear as an anonymous catalog row.
  const library=selection.recordingId?catalog:[...imports,...catalog];
  const rows=library.filter(row=>!row.removed);
  const archived = library.filter(row=>row.removed&&!earlier(cfg,row.removed_at));
  const older = library.filter(row=>row.removed&&earlier(cfg,row.removed_at));
  const shown = filter === 'older' ? older : filter === 'removed' ? archived : rows.filter(row => filter === 'all' || (filter === 'ready' ? row.state === 'succeeded' :
    filter === 'waiting' ? canPick(row) && !row.media_id : !canPick(row)));
  // For a live drop use its exact receipts. Older releases kept only per-file timestamps.
  const recent = [];
  for (const row of imports) {
    if (fresh) {
      if (fresh.includes(row.task_id)) recent.push(row);
    } else {
      if (recent.length && recent.at(-1).created_at_ms - row.created_at_ms > 60000) break;
      recent.push(row);
    }
  }
  const recentKeys = recent.filter(canPick).map(keyOf).slice(0,100);
  const initial = !selection.recordingId && (fresh || !data?.batch) ? recentKeys : [];
  const selected = new Set(keys ?? initial);
  const picked = shown.filter(r => canPick(r) && selected.has(keyOf(r)));
  const checked = picked.map(r => r.media_id).filter(Boolean);
  const filterBy = value => {select([]); changeFilter(value);};
  return {data,loadError,reload,names,rows,archived,older,shown,picked,checked,select,filter,filterBy,selected,recentKeys,
    autoSelection:keys === null,
    loadingBatch: Boolean(fresh && fresh.some(id => !recent.some(row => row.task_id === id)))};
}

// The batch AI switch records intent only. Count responses from finished
// screening reports, never from saved settings or older export receipts.
function Screening({batch,item}) {
  if (batch.subtitles_only) return null;
  const rows=item ? [item] : batch.items;
  const known=rows.filter(r=>r.screening);
  if (!known.length) {
    if (!rows.some(r=>['render','done','filtered','empty'].includes(r.step))) return null;
    return <small className="lc-screening-missing">{batch.ai
      ? '没有筛选统计，无法核实 AI 完成情况。' : '没有筛选统计。'}</small>;
  }
  const sum=key=>known.reduce((n,r)=>n+r.screening[key],0);
  const total=known.reduce((n,r)=>n+r.total,0);
  const {target_min_ms:min,target_max_ms:max}=known[0].screening;
  const timed=Number.isFinite(min) && Number.isFinite(max) && known.every(({screening:s})=>
    s.target_min_ms===min && s.target_max_ms===max && Number.isFinite(s.preferred));
  const ok=sum('ai_ok'), failed=sum('ai_failed');
  const unused=known.filter(({screening:s})=>!s.ai_ok && !s.ai_failed).length;
  const model=ok || failed
    ? (ok ? '本机 AI 完成 '+ok+' 组，选中 '+sum('ai_clips')+' 段（含补选 '+sum('ai_added')+' 段）' : '本机 AI 未完成')+
      (failed ? ' · '+failed+' 组改用规则' : '')+(unused ? ' · '+unused+' 条录像未调用 AI' : '')
    : batch.ai ? '本机 AI 未调用' : '未启用 AI，仅按规则筛选';
  const rule='规则候选 '+sum('rule_hits')+' 段 · 排除 '+sum('excluded')+' 条字幕';
  const result='最终选出 '+total+' 段'+(timed && total ? ' · '+min/1000+'～'+max/1000+' 秒占 '+sum('preferred')+' 段' : '')+
    (timed && min===30000 && max===60000 && total>sum('preferred') ? ' · 放宽 5 秒保留 '+(total-sum('preferred'))+' 段' : '');
  const warn=failed>0 || (batch.ai && unused>0);
  if (item) return <>
    <small className="lc-screening-line">{rule}</small>
    <small className={'lc-screening-line'+(warn ? ' lc-cut-low' : '')}>{model}</small>
    <small className="lc-screening-line">{result}</small>
  </>;
  return <section className="lc-cut-screening" aria-label="筛选结果">
    <div><strong>筛选结果</strong>{known.length!==rows.length && <small>已统计 {known.length}/{rows.length} 条录像</small>}
      <span>{result}</span></div>
    <div><small>{rule}</small><small className={warn ? 'lc-cut-low' : undefined}>{model}</small></div>
  </section>;
}

function Progress({data,act,busy}) {
  const {batch, running, pausing} = data;
  if (!batch) return null;
  const {items,complete} = batch;
  const captions = Boolean(batch.subtitles_only);
  const filtering = Boolean(batch.filter_only);
  const job = captions ? '转录' : filtering ? '筛选' : batch.export_only ? '导出' : '剪辑';
  const retryCount = items.filter(r => r.step === 'failed' && (!batch.export_only || r.total>0)).length;
  const done = items.filter(r => ['done','failed','empty','filtered'].includes(r.step)).length;
  const errors = items.filter(r => r.step === 'failed').length;
  const empty = items.filter(r => r.step === 'empty').length;
  const saved = items.reduce((n,r) => n + r.saved, 0);
  const active = items.filter(r => ['speech','rules','render'].includes(r.step));
  const underway = active.filter(r=>r.step !== 'speech' || !['succeeded','failed','cancelled','paused'].includes(r.speech_state));
  const fallback = items.filter(r => r.rules_only && !r.screening).length;
  const needsCheck = items.some(({screening:s})=>s && (s.ai_failed || (batch.ai && !s.ai_ok)));
  const accelerated = items.filter(r => ['cuda','mixed'].includes(r.backend)).length;
  const missed = items.filter(r => r.gaps?.length).length;
  const trimmed = items.reduce((count,r)=>count+(r.picture_trims?.length || 0),0);
  const filled = items.reduce((sum,r)=>sum+(r.filled || 0),0);
  const listen = items.filter(r => r.review_times?.length);
  const times = listen.reduce((sum,r)=>sum+r.review_times.length,0);
  const progress = done + active.reduce((n,r)=> n + (r.step==='speech'
    ? (r.window_count ? (captions ? .97 : .65) * Math.min(1,r.windows/r.window_count) : 0)
    : r.step==='rules' ? .65 : .75 + .25 * Math.min(1,r.saved/Math.max(r.total,1))), 0);
  return <section className="lc-cut-progress" aria-label="本批剪辑进度">
    <div className="lc-cut-line">
      <strong role="status">{complete ? '本批记录' : pausing ? '正在暂停' : running ? job+'中' : job+'已暂停'} · 已处理 {done}/{items.length} 条{!filtering && (running ? ' · 已导出 ' : ' · 曾导出 ') + saved + (captions ? ' 份字幕' : ' 段')}</strong>
      {!captions && <small>{batch.rule_name}</small>}
      {!captions && !complete && <label><input type="checkbox" disabled checked={!!batch.ai}/>本机 AI 补选</label>}
      <div className="lc-cut-right">
        {running && <button disabled={busy || pausing} onClick={() => act({action:'pause'})}><Pause size={15}/>暂停队列</button>}
        {!running && !complete && <button className={batch.grouped ? 'lc-primary' : undefined} disabled={busy} onClick={() => act({action:'resume'})}><Play size={15}/>{batch.grouped || captions ? '继续'+job : '继续旧版剪辑'}</button>}
        {!running && retryCount > 0 && <button disabled={busy} onClick={() => act({action:'retry'})}>重试失败项（{retryCount}）</button>}
        {!filtering && <button className={complete && !captions && saved ? 'lc-primary' : undefined} disabled={busy} onClick={() => act({action:'folder'})} title={data.folder}><FolderOpen size={16}/>{captions ? '打开字幕文件夹' : '打开半成品文件夹'}</button>}
      </div>
    </div>
    {!complete && <progress max={items.length} value={progress} aria-label="剪辑批次"/>}
    {running && (underway.length ? <div className="lc-running-files">{underway.map((r,i)=>
      <div key={r.media_id||r.name} className="lc-running-file">
        <span>{r.speech_state==='queued' && r.step==='speech' ? '等待转写' : i && r.step==='speech' ? '同步转写' : stages[r.step]}</span><strong title={r.name}>{r.name}</strong>
        <small>{detail(r,captions)}</small>
      </div>)}</div> : <p>正在等待录像导入或开始下一条</p>)}
    <div className="lc-batch-notes">
      {accelerated > 0 && <small className="lc-cuda"><CircleCheck size={14}/>{accelerated} 条已用显卡转写</small>}
      {filled > 0 && <small className="lc-cuda"><Captions size={14}/>已从原声补回 {filled} 处字幕</small>}
      {!complete && <small>{captions && '每 10 分钟保存一次字幕。'}暂停后会完成已提交的步骤。</small>}
      {fallback > 0 && <small className="lc-cut-low">{fallback} 条录像的本机 AI 补选未全部完成，受影响的部分已按原规则筛选。</small>}
      {missed > 0 && <small className="lc-cut-low">{missed} 条有短暂缺音，已跳过缺音位置。展开逐条进度可查看时间。</small>}
      {trimmed > 0 && <small className="lc-cut-low">{trimmed} 段开头缺画面，已从画面恢复后的完整字幕开始导出。</small>}
    </div>
    {times > 0 && <details className="lc-review-times" key={batch.id + '-listen'}>
      <summary>建议听原声 · {listen.length} 条录像，{times} 处</summary>
      <p>这些位置可能有停顿、背景音乐或漏字，请按原片时间核对。</p>
      <ul>{listen.map((item,index)=><li key={item.media_id||index}>
        <span>{item.name}</span>
        <span>{item.review_times.map(([a,b])=><small className="lc-cut-low" key={a+'-'+b}>{timeLabel(a)} – {timeLabel(b)}</small>)}</span>
      </li>)}</ul>
    </details>}
    <details key={batch.id + String(complete)} open={complete && (needsCheck || errors + empty + fallback + missed > 0)}>
      <summary>逐条进度{errors > 0 && ' · ' + errors + ' 条未完成'}{empty > 0 && ' · ' + empty + ' 条未选出片段'}</summary>
      <ul>{items.map((item,i) => <li key={i} data-step={item.step}>
        <span>{item.name}</span><span>{detail(item,captions)}
          <Screening batch={batch} item={item}/>
          {item.rules_only && !item.screening && <small className="lc-cut-low">部分按原规则筛选</small>}
          {item.gaps?.map(([a,b])=><small className="lc-cut-low" key={a}>缺音 {timeLabel(a)} – {timeLabel(b)}</small>)}
          {item.picture_trims?.map(([a,b])=><small className="lc-cut-low" key={'trim'+a}>片头缺画面，起点从 {timeLabel(a)} 调整到 {timeLabel(b)}</small>)}
        </span>
      </li>)}</ul>
    </details>
  </section>;
}

function detail(row,captions) {
  if (row.error) return row.error;
  if (row.step === 'speech') {
    if (row.speech_state==='queued') return '已排队，前一条完成后继续';
    if (row.speech_state==='paused') return '已保存进度，轮到本条时继续';
    if (row.speech_state==='failed') return '等待重新检查';
    const mode = {cuda:'显卡转写',mixed:'显卡与 CPU 转写',cpu:'CPU 转写'}[row.backend] || '转写字幕';
    if (row.window_count && row.windows === row.window_count) return '字幕已就绪';
    const count = row.window_count ? ' · 已保存 ' + row.windows + '/' + row.window_count + ' 段' : ' · 正在读取音轨';
    return (row.retries ? '断点续转 · ' : '') + mode + count;
  }
  if (row.step === 'render') return '正在导出 ' + row.saved + '/' + row.total + ' 段';
  if (row.step === 'done') return captions ? '曾导出字幕' : '曾导出 ' + row.saved + ' 段';
  if (row.step === 'filtered') return '选出 ' + row.total + ' 段';
  if (captions && row.step === 'ready') return '等待转录';
  return stages[row.step];
}

const steps = ['导入录像','转录字幕','选择规则筛选','导出半成品'];
function DurationHint({rule}) {
  const timing=rule?.duration_preference;
  if (rule?.speech_cut) {
    const lo=rule.min_duration_ms/1000, hi=rule.max_duration_ms/1000;
    if (lo>hi) return <small className="lc-cut-low">该规则与 25～65 秒限制冲突，请换一个规则包。</small>;
    return <small className="lc-cut-duration" aria-live="polite">
      <strong>优先 {timing.target_min_ms/1000}～{timing.target_max_ms/1000} 秒</strong>
      {' · 理想 '+timing.optimal_ms/1000+' 秒 · 讲解完整、有卖点时可保留 '+lo+'～'+hi+' 秒。'}
    </small>;
  }
  if (!timing || ![timing.target_min_ms,timing.target_max_ms,timing.optimal_ms,
    rule.min_duration_ms,rule.max_duration_ms].every(Number.isFinite)) return null;
  return <small className="lc-cut-duration" aria-live="polite">
    <strong>优先 {timing.target_min_ms/1000}～{timing.target_max_ms/1000} 秒</strong>
    {' · 理想 '+timing.optimal_ms/1000+' 秒 · 允许 '+rule.min_duration_ms/1000+'～'+rule.max_duration_ms/1000+' 秒'}
    {timing.prefer_complete_product_explanation && '，以商品讲解完整为先。'}
  </small>;
}

function Steps({current,finished}) {
  return <ol className="lc-cut-steps" aria-label="剪辑步骤">
    {steps.map((label,i) => {
      const done = finished || i+1 < current;
      return <li key={label} aria-current={!finished && current === i+1 ? 'step' : undefined}
        className={done ? 'is-done' : undefined}>
        <span aria-hidden="true">{done ? <Check size={15} strokeWidth={2.5}/> : i+1}</span>{label}
      </li>;
    })}
  </ol>;
}

function groupedRows(batch) {
  return batch.items.flatMap((item,index) => item.products?.length ? [{item,index}] : []);
}
const productKey = (index,name) => JSON.stringify([index,name]);
function FolderPreview({rows,edits,update,editing}) {
  return <div className="lc-folders" aria-label="按录像和商品分组">
    {rows.map(({item,index}) => <div className="lc-record-folder" key={index}>
      <div className="lc-folder-name">
        <FolderOpen size={16}/><strong title={item.name}>{item.folder_name || item.name}</strong>
      </div>
      <div className="lc-products">
        {item.products.map(({name,count}) => {
          const key=productKey(index,name);
          const value=edits[key] ?? name;
          return <label key={name} className={value==='待确认商品' ? 'is-unknown' : ''}>
            <Folder size={13}/>
            {editing ? <input value={value} aria-label={item.name + ' 的商品名 ' + name}
              onChange={e=>update(key,e.target.value)}/> : <span>{value}</span>}
            <small>{count} 段</small>
          </label>;
        })}
      </div>
    </div>)}
  </div>;
}

function CutFlow({quick,busy,act,start,navigate,config,children}) {
  const {data,picked,select,loadingBatch,loadError,filter}=quick;
  const {rules,running,batch}=data;
  const [rule,chooseRule]=useState('');
  const [ai,setAi]=useState(null);
  const cfg=useRecords();
  const [newBatch,setNewBatch]=useState(false);
  const [editing,setEditing]=useState(false);
  const [edits,setEdits]=useState({});
  useEffect(()=>{
    const exported=batch?.complete&&!batch.filter_only&&!batch.subtitles_only&&batch.items?.length&&
      batch.items.every(r=>r.step==='done'&&r.saved>0);
    setNewBatch(Boolean(cfg.auto&&exported&&!running));
    setEditing(false);
    setEdits({});
  },[batch?.id,batch?.filter_only,cfg.auto,batch?.complete,running]);
  const local=config?.local && config?.model && config.config_id;
  const version=rules.find(r=>r.id===rule) || rules.find(r=>r.name=== '男装商品讲解') || rules[0];
  const autoLocal=version?.name==='男装商品讲解' && (version.auto_local ?? !!version.duration_preference);
  const aiEnabled=Boolean(local && (ai===null ? autoLocal : ai===local));
  const unavailable=busy || running || !!loadError;
  const canStart=!unavailable && !!picked.length && !loadingBatch;
  const waiting=picked.filter(r=>!r.media_id).length;
  const items=batch?.items || [];
  const captions=batch?.subtitles_only;
  const filtering=batch?.filter_only;
  const ready=batch?.complete && !running;
  const transcribed=items.filter(r=>r.step==='done').length;
  const selected=items.filter(r=>r.step==='filtered');
  const clips=selected.reduce((n,r)=>n+r.total,0);
  const saved=items.reduce((n,r)=>n+r.saved,0);
  const failed=items.filter(r=>r.step==='failed').length;
  const canRefilter=filtering && ready && items.some(r=>['empty','filtered'].includes(r.step));
  const canFilter=ready && ((captions && transcribed>0) || canRefilter);
  const canExport=filtering && ready && clips>0;
  const grouped=batch?.grouped && !captions;
  const groups=grouped || canExport ? groupedRows(batch) : [];
  const choosing=!running && (!batch || newBatch || picked.length>0 || loadingBatch);
  const finished=ready && !choosing && !captions && !filtering && !!saved && !failed;
  const latest=items.find(r=>['speech','rules','render'].includes(r.step));
  const canReuse=!running && !captions && !filtering && (grouped || !ready) &&
    items.length>0 && items.every(row=>row.media_id);
  const legacyPaused=canReuse && !grouped;
  const current=choosing ? (picked.length && !waiting && !loadingBatch ? 2 : 1) :
    legacyPaused ? 2 :
    canExport ? 4 : filtering || canFilter ? 3 : captions || latest?.step==='speech' ? 2 :
    latest?.step==='rules' ? 3 : latest?.step==='render' || saved || ready ? 4 : 2;
  const renames=groups.flatMap(({item,index})=>item.products.flatMap(({name})=>{
    const value=edits[productKey(index,name)];
    return value===undefined || value.trim()===name ? [] : [{index,from:name,to:value.trim()}];
  }));
  const invalid=renames.some(r=>!r.to || /[<>:"/\\|?*]/.test(r.to) || /[. ]$/.test(r.to));
  const rulePayload={rule_version_id:version?.id,local_ai:aiEnabled ? local : null};
  function refilter() {
    if (renames.length && !window.confirm('重新筛选会重置这次对商品名的修改。继续吗？')) return;
    act({action:'filter',batch_id:batch.id,...rulePayload});
  }
  function reuseCaptions() {
    const change=ready ? '将用这批录像重新选择规则。' : '当前队列将不再续跑。';
    if (!window.confirm(change+'已有字幕会直接复用，缺少的部分再转录。已导出的半成品和原录像都会保留。筛选后先预览，由你确认导出。确定继续吗？')) return;
    act({action:'subtitles',sources:items.map(({media_id})=>({media_id})),replace:batch.id});
  }
  const rulePicker=<div className="lc-cut-line lc-cut-picker">
    {version ? <label>规则包
      <select aria-label="剪辑规则包" value={version.id} disabled={unavailable} onChange={e=>chooseRule(e.target.value)}>
        {rules.map(r=><option key={r.id} value={r.id}>{r.name} · v{r.version}</option>)}
      </select></label> : <button onClick={()=>navigate('review')}>添加切片规则包<ArrowRight size={15}/></button>}
    {local ? <label title={'使用本机 '+config.model+' 复核并补选片段'}>
      <input type="checkbox" checked={aiEnabled} disabled={unavailable} onChange={e=>setAi(e.target.checked ? local : '')}/>
      <Sparkles size={14}/>本机 AI 补选</label> :
      <button onClick={()=>navigate('settings')}>设置本机 AI</button>}
    {choosing ? <button className="lc-cut-next" disabled={!canStart || !version}
      onClick={()=>start(rulePayload)}><Play size={15}/>一键开始剪辑</button> :
      <button className={'lc-cut-next'+(canExport ? '' : ' lc-primary')} disabled={unavailable || !version}
        onClick={refilter}><Scissors size={15}/>{filtering ? '重新筛选' : '开始筛选'}</button>}
    <DurationHint rule={version}/>
  </div>;
  const preview=canExport || (finished && groups.length>0);
  return <>
    <Steps current={current} finished={finished}/>
    <div className={'lc-cut-drop'+(!choosing || picked.length ? ' is-compact' : '')}>{children}</div>
    {choosing && <>
      <div className="lc-cut-line lc-cut-main">
        <div>
          <h3>{picked.length ? '已选 '+picked.length+' 条录像' : '选择要转录的录像'}</h3>
          <small>{loadingBatch ? '正在读取本次导入…' : (filter==='removed'||filter==='older') ? '在录像库恢复记录后即可转录。' :
            filter==='problem' ? '可以重试失败的导入，或移除记录后重新拖入原片。' :
            waiting ? '还有 '+waiting+' 条在导入。现在开始，导入完成后自动转录。' :
            '已有字幕会直接复用。每条录像保存一份 SRT 字幕，完成后再选规则。'}</small>
        </div>
        <div className="lc-cut-right">
          {batch && <button disabled={busy} onClick={()=>{select([]);setNewBatch(false);}}>返回上批进度</button>}
          <button className="lc-primary" disabled={!canStart} onClick={()=>start()}><Captions size={16}/>开始转录</button>
        </div>
      </div>
      <details className="lc-cut-other">
        <summary><ChevronDown size={14}/>一键自动剪辑</summary>
        <small>提前选好规则，将连续完成转录、筛选和分类导出，中途无需确认。</small>
        {rulePicker}
      </details>
      {batch && !batch.complete && <small className="lc-cut-low">上一批已暂停，可返回继续。开始新批次前会请你确认。</small>}
    </>}
    {!choosing && batch && <>
      <div className="lc-cut-line lc-cut-main">
        <div>
          <h3>{legacyPaused ? '上批剪辑已暂停 · '+items.length+' 条录像' : canExport ? '选出 '+clips+' 段 · 来自 '+selected.length+' 条录像' :
            canFilter ? (captions ? '已转录 '+transcribed+' 条录像，选择筛选规则' : '未选出符合条件的片段，换个规则试试') :
            ready ? (saved && !captions ? '曾导出 '+saved+' 段半成品' : '这批还没有可用结果') :
            captions ? '批量转录字幕' : filtering ? '按规则筛选片段' : '批量剪辑'}</h3>
          <small>{legacyPaused ? '复用已有字幕，缺少的部分再转录。完成后选规则，预览商品分类再导出。' : canExport ? '按录像和商品分别建文件夹。导出前可以修改商品名。' :
            canFilter ? '只筛选片段，确认商品分类后再导出。' :
            canReuse && !ready && batch.export_only ? '继续导出会沿用原来的选段。复用这批字幕可以按新规则重新筛选。' :
            canReuse && !ready ? '剪辑已暂停，可继续剪辑或复用字幕重新筛选。' :
            ready && failed ? '下方可重试失败项。' : ready ? '这里显示导出记录。现有文件以半成品文件夹为准。' :
            '可以切换工具或最小化，任务在后台继续。'}</small>
        </div>
        {!running && <div className="lc-cut-right">
          <button disabled={busy} onClick={()=>setNewBatch(true)}>{ready ? '新的一批' : '选择其他录像'}</button>
          {canReuse && <button disabled={unavailable} className={legacyPaused ? 'lc-primary' : undefined}
            onClick={reuseCaptions}><Captions size={16}/>复用这批字幕</button>}
          {canExport && <button className="lc-primary" disabled={unavailable || invalid} onClick={()=>
            act({action:'export',batch_id:batch.id,...(renames.length ? {renames} : {})})}>
            <FolderOutput size={16}/>导出半成品</button>}
        </div>}
      </div>
      {canFilter && (canExport ? <details className="lc-cut-other">
        <summary><ChevronDown size={14}/>换规则重新筛选</summary>{rulePicker}
      </details> : rulePicker)}
      {canFilter && failed>0 && <small className="lc-cut-low">有 {failed} 条未完成，可先重试，或仅处理成功的录像。</small>}
      <Screening batch={batch}/>
      {preview && <div className="lc-cut-preview">
        <div className="lc-cut-line">
          <strong>{canExport ? '导出预览' : '商品分类记录'}</strong>
          {canExport && <button className="lc-cut-next" disabled={unavailable || invalid}
            onClick={()=>setEditing(!editing)}><Pencil size={13}/>{editing ? '完成修改' : '修改商品名'}</button>}
          {canExport && (editing || renames.length>0) &&
            <button disabled={unavailable} onClick={()=>setEdits({})}>恢复识别结果</button>}
        </div>
        <FolderPreview rows={groups} edits={canExport ? edits : {}} editing={canExport && editing}
          update={(key,value)=>setEdits(prev=>({...prev,[key]:value}))}/>
        {canExport && invalid && <small className="lc-cut-low">请填写有效的商品名，不能留空、包含路径符号或以点结尾。</small>}
      </div>}
      {running && picked.length>0 && <small className="lc-cut-low">新选的 {picked.length} 条录像未加入正在处理的批次。</small>}
      <Progress data={data} act={act} busy={busy}/>
    </>}
    <div className="lc-cut-foot">
      {(choosing || grouped || legacyPaused) && <small><Folder size={13}/>剪辑半成品 / 录像名 / 商品名 / 片段.mp4</small>}
      {!choosing && data.folder && <small className="lc-cut-dest" title={data.folder}>
        {captions ? '字幕目录' : '半成品目录'}　{data.folder}</small>}
    </div>
  </>;
}

function CutHistory({batch,running}){
  const cfg=useRecords();
  const [offset,go]=useState(0),[page,show]=useState(null),[group,choose]=useState('history');
  useEffect(()=>{
    let alive=true;
    show(null);
    request({action:'history',offset}).then(p=>{if(alive)show(p)},e=>{if(alive)show({error:message(e)})});
    return ()=>{alive=false};
  },[offset,batch?.id,running]);
  const state=r=>{
    if (r.id===batch?.id&&running) return 'history';
    const stamp=cfg.removed['cut:'+r.id];
    return !stamp?'history':earlier(cfg,stamp)?'old':'bin';
  };
  const list=(page?.items||[]).filter(r=>state(r)===group);
  const completed=list.filter(r=>r.complete&&!r.failed&&!(r.id===batch?.id&&running));
  return <div className="lc-card">
    <div className="lc-cut-line"><select aria-label="剪辑历史范围" value={group} onChange={e=>{choose(e.target.value);go(0)}}>
      <option value="history">批次记录</option><option value="bin">已移除</option><option value="old">较早移除</option>
    </select>
    <button disabled={!offset} onClick={()=>go(offset-20)}>上一页</button> 第 {1+offset/20} 页
    <button disabled={!page?.more} onClick={()=>go(offset+20)}>下一页</button>
    {group==='history'&&<button disabled={!completed.length} onClick={()=>records('remove',{keys:completed.map(r=>'cut:'+r.id)})}>移除本页已完成（{completed.length}）</button>}</div>
    <small>按更新时间倒序，每页 20 批。移除只整理这份列表，保留剪辑进度、字幕和半成品。</small>
    {(!page||page.error||cfg.error||!list.length)&&<p>{!page?'正在读取…':page.error||cfg.error||'本页暂无匹配记录'}</p>}
    {list.map(r=><div key={r.id} style={{padding:'10px 0'}}>
      <div className="lc-cut-line"><strong>{new Date(r.changed).toLocaleString('zh-CN')}　{r.stage}</strong>
      {r.invalid?'旧批次无法读取，已保留':<><span>{r.rule} · {r.names.length} 条录像 · 已保存 {r.saved} · {r.failed?'失败 '+r.failed:r.complete?'已结束':r.id===batch?.id&&running?'处理中':'未完成'}</span>
        {r.complete&&!(r.id===batch?.id&&running)&&<button onClick={()=>records(group==='history'?'remove':'restore',{keys:['cut:'+r.id]})}>{group==='history'?'移除':'恢复'}</button>}</>}</div>
      {!!r.names?.length&&<details><summary>{r.names[0]}{r.names.length>1?' 等 '+r.names.length+' 条':''}</summary>{r.names.slice(1).map((n,i)=><p key={i}>{n}</p>)}</details>}
    </div>)}
  </div>
}

export default function QuickCut({quick,active,navigate,setSelection,recordingId,fresh,client,refresh,onPick,children}) {
  const {data,loadError,reload,picked,filter,filterBy,shown,selected,select,recentKeys} = quick;
  const [problem,setProblem] = useState('');
  const [busy,setBusy] = useState(false);
  const [intent,ask] = useState(null);
  const [notice,notify,dismissNotice] = useFeedback(null, undefined, '录像与项目');
  const [historyOpen,showHistory]=useState(false);
  const confirmPanel = useRef(null);
  useEffect(()=>{if (intent) confirmPanel.current?.scrollIntoView({block:'nearest'});},[intent]);
  useEffect(()=>{ask(null);notify(null);},[fresh,active]);
  useEffect(()=>{ask(null);},[filter]);
  const lock = useRef(false);
  const {config} = useSavedAi(active);
  if (!data) return <section className="lc-quick lc-card">{children}{loadError ?
    <p role="alert">{loadError} <button onClick={reload}>重新读取</button></p> : '正在读取录像…'}</section>;
  const {batch,running,imports} = data;
  const free = data.workspace_free / (1024 ** 3);
  const eligible = shown.filter(selectable);
  const marked = eligible.filter(r=>selected.has(keyOf(r)));
  const deleted = filter==='removed'||filter==='older';
  const removable = quick.autoSelection ? [] : marked.filter(canRemove);
  const retries = deleted ? [] : shown.filter(r=>r.can_retry && r.state==='failed');
  const failed = quick.rows.filter(r => r.state === 'failed').length;
  const pending = imports.filter(r => canPick(r) && !r.media_id).length;
  const needsReplace = !running && batch && !batch.complete;
  async function act(payload) {
    if (lock.current) return;
    lock.current = true;
    setBusy(true);
    setProblem('');
    try {
      await request(payload);
      if (payload.action === 'start' || payload.action === 'subtitles') select([]);
      reload();
    } catch(e) {setProblem(message(e));}
    finally {setBusy(false);lock.current = false;}
  }
  function start(automatic) {
    if (needsReplace && !window.confirm('开始新批次后将不再续跑上一批，已生成的字幕和半成品都会保留。确定换批吗？')) return;
    if (batch?.complete && (batch.subtitles_only || batch.filter_only) &&
        !window.confirm('开始新批次会替换上次的工作进度。已保存的字幕和半成品会保留，确定换批吗？')) return;
    const selection={sources:picked.map(sourceOf),replace:batch?.id || null};
    act(automatic ? {action:'start',...selection,...automatic} : {action:'subtitles',...selection});
  }
  function plan(action, rows) {
    notify(null);
    ask({action,rows});
  }
  async function applyLibrary() {
    if (lock.current || !intent) return;
    const {action,rows}=intent;
    lock.current=true;
    setBusy(true);
    setProblem('');
    ask(null);
    let result;
    try {
      if (action==='retry') {
        let submitted=0;
        const errors=[];
        for (const row of rows) {
          try {
            if (row.can_retry_minor) {
              await invoke('liveclip_task_history',{request:{action:'retry_minor',task_id:row.task_id,revision:row.revision}});
            } else {
              await client.retry({request_id:crypto.randomUUID(),expected_revision:row.revision},row.task_id);
            }
            submitted++;
          } catch(e) {errors.push(row.display_name+' · '+message(e));}
        }
        result={text:'已提交 '+submitted+' 条重新检查，结果以导入状态为准。',errors};
        if(submitted) filterBy('all');
      } else {
        const native=rows.filter(r=>r.nativeRecording);
        const targets=rows.filter(r=>!r.nativeRecording).map(({task_id,ordinal,revision})=>({task_id,ordinal,revision}));
        const hide=action==='library_remove';
        const reply=targets.length?await invoke('liveclip_task_history',{request:{action,targets}}):{changed:0};
        if(native.length&&!await records(hide?'remove':'restore',{keys:native.map(r=>'media:'+r.media_id)})){
          throw new Error('直播录像列表未保存，已处理 '+reply.changed+' 条导入记录，请刷新核对。');
        }
        const changed=reply.changed+native.length;
        result={text:hide?'已移除 '+changed+' 条，可在已移除中恢复。':'已恢复 '+changed+' 条，请在全部录像中查看。',
          pick:hide,errors:[]};
        if (hide) setSelection({mediaId:null});
        if (!hide || (rows.length===shown.length && filter!=='all')) filterBy('all');
      }
      select([]);
      refresh();
    } catch(e) {result={errors:[message(e)]};}
    finally {lock.current=false;setBusy(false);reload();}
    notify(result, result.errors.length ? 0 : NOTICE_MS);
  }
  return <div className="lc-quick">
    <div className="lc-card lc-cut-panel">
      <CutFlow quick={quick} config={config} act={act} start={start} busy={busy || !!intent} navigate={navigate}>
        {children}
      </CutFlow>
      {Number.isFinite(data.workspace_free) && free < 10 && <small className="lc-cut-low">
        导入缓存盘仅剩 {free.toFixed(1)} GB。已有录像可直接勾选，无需再次拖入。
      </small>}
      {(problem || loadError || data.issue) && <p role="alert">{problem || loadError || data.issue} <button onClick={reload}>刷新</button></p>}
    </div>
    <details style={{margin:'14px 0'}} onToggle={e=>showHistory(e.currentTarget.open)}>
      <summary style={{cursor:'pointer',fontWeight:600}}>转录与剪辑历史</summary>
      {historyOpen&&<CutHistory batch={batch} running={running}/>}
    </details>
    <div className="lc-cut-line lc-cut-tools">
      <strong>录像库</strong>
      <small>可剪辑 {quick.rows.filter(r=>r.state==='succeeded').length} 条{!recordingId && pending > 0 && ' · 正在导入 ' + pending + ' 条'}</small>
      {!recordingId && failed > 0 && <button className="lc-cut-error" aria-pressed={filter==='problem'} onClick={()=>filterBy(filter==='problem'?'all':'problem')}>{failed} 条导入失败</button>}
      {quick.archived.length > 0 &&
        <button aria-pressed={deleted} onClick={()=>filterBy(deleted?'all':'removed')}>已移除（{quick.archived.length}）</button>}
      <div className="lc-cut-right">
        {recordingId ? <button onClick={()=>setSelection({recordingId:null})}>清除场次筛选</button> :
          !deleted && filter!=='problem' && recentKeys.length > 0 && <button onClick={()=>{filterBy('all');select(recentKeys);}}>
            {fresh ? '选中本次导入' : '选中最近一组'}（{recentKeys.length}）</button>}
        <select aria-label="录像状态" value={filter} onChange={e=>filterBy(e.target.value)}>
          <option value="all">全部录像</option><option value="ready">可剪辑</option>
          <option value="waiting">导入中</option><option value="problem">需要处理</option>
          {<><option value="removed">已移除（{quick.archived.length}）</option><option value="older">较早移除（{quick.older.length}）</option></>}
        </select>
      </div>
    </div>
    {(removable.length>0 || retries.length>0 || deleted) && <div className="lc-library-actions">
      <small>{marked.length?'已勾选 '+marked.length+' 条':deleted?'已移除的录像不会参与剪辑。':'失败项可以直接勾选处理。'}</small>
      {retries.length>0 && <button disabled={busy || !!intent} onClick={()=>plan('retry',retries)}>
        批量重试失败项（{retries.length}）</button>}
      {!deleted && marked.some(r=>r.can_retry) && <button disabled={busy || !!intent}
        onClick={()=>plan('retry',marked.filter(r=>r.can_retry))}>重试选中</button>}
      {removable.length>0 && <button disabled={busy || !!intent} onClick={()=>plan(deleted?'library_restore':'library_remove',removable)}>
        {deleted?'恢复选中':'移除选中'}（{removable.length}）</button>}
      {!deleted && shown.some(r=>canRemove(r) && r.state==='failed') && <button disabled={busy || !!intent}
        onClick={()=>plan('library_remove',shown.filter(r=>canRemove(r) && r.state==='failed'))}>清除失败记录</button>}
    </div>}
    {intent && <div ref={confirmPanel} className="lc-library-confirm" role="group" aria-label="确认录像操作">
      <div><strong>{intent.action==='retry'?'重新检查':intent.action==='library_remove'?'从录像库移除':'恢复'} {intent.rows.length} 条记录？</strong>
        <p>{intent.rows.length===1 && intent.rows[0].display_name}</p>
        <small>{intent.action==='retry'?'复用现有副本。对解码异常的文件做容错检查，少量画面瑕疵会标记提醒。不会修改原片。':
          intent.action==='library_remove'?'可在「已移除」恢复。保留原视频、缓存、字幕、项目和剪辑结果，不会释放磁盘空间。':'恢复记录不会启动剪辑或重新导入。'}</small>
      </div>
      <div><button onClick={()=>ask(null)}>取消</button>
        <button className="lc-primary" onClick={applyLibrary}>{intent.action==='retry'?
          (intent.rows.some(r=>r.can_retry_minor)?'确认容错重试':'确认重试'):intent.action==='library_remove'?'确认移除':'确认恢复'}</button></div>
    </div>}
    {notice && <div className="lc-library-note" role="status"><Feedback dismiss={dismissNotice}>{notice.text||'查看下方处理异常'}</Feedback>
      {notice.pick && <button onClick={onPick}>重新导入</button>}
      {notice.errors.map((e,i)=><p key={i} role="alert">{e}</p>)}</div>}
    <div className="lc-cut-table">
      <div className="lc-cut-row lc-cut-head">
        <label><input type="checkbox" aria-label="全选录像" disabled={!eligible.length}
          checked={!!eligible.length && eligible.slice(0,100).every(row=>selected.has(keyOf(row)))}
          onChange={e=>select(e.target.checked ? eligible.slice(0,100).map(keyOf) : [])}/>
          录像名称 {eligible.length > 100 && '（最多 100 条）'}</label><span>时长 / 分辨率</span><span>导入状态</span><span>手动处理</span>
      </div>
      {!shown.length && <p className="lc-muted">当前没有匹配的录像。</p>}
      {shown.map(row => {
        const key = keyOf(row);
        const ready = row.state === 'succeeded' && row.media_id;
        const chosen = selectable(row) && selected.has(key);
        const replaceAuto = quick.autoSelection && !canPick(row);
        return <div className={'lc-cut-row' + (chosen ? ' is-selected' : '')} key={key} data-state={row.state}>
          <label><input type="checkbox" checked={chosen} disabled={!selectable(row) || (!chosen && !replaceAuto && marked.length >= 100)}
            onChange={e=>select(e.target.checked ? (replaceAuto ? [key] : [...selected,key]) : [...selected].filter(k=>k!==key))}/>
            <span title={row.display_name}>{row.display_name}</span></label>
          <span>{row.duration_ms ? timeLabel(row.duration_ms).split('.')[0] : '—'}
            {row.resolution && <span className="lc-cut-resolution">{row.resolution}</span>}</span>
          <span className="lc-cut-state">{ready && !deleted && <CircleCheck size={14}/>}{deleted ? (row.state==='failed'?'导入失败':'已移除') : row.minor ? '可剪辑 · 需检查' : labels[row.state]}</span>
          <div>{ready && !deleted && <>
            <button onClick={()=>setSelection({mediaId:row.media_id})}>预览</button>
            <button onClick={()=>navigate('transcript',{mediaId:row.media_id,recordingId:null,projectId:null,transcriptId:null,transcriptRevision:null,
              speechTaskId:null,rulesTaskId:null,reviewId:null,approvedReviewId:null,approvedRevision:null})}><Captions size={15}/>前往转写</button>
          </>}
          {!deleted && row.can_retry && <button disabled={busy || !!intent} onClick={()=>plan('retry',[row])}>{row.can_retry_minor?'容错重试':'重新检查'}</button>}
          {!deleted && row.error && <button onClick={()=>navigate('exports',{taskFocus:row.task_id})}>查看任务</button>}
          {canRemove(row) && <button disabled={busy || !!intent} onClick={()=>plan(deleted?'library_restore':'library_remove',[row])}>{deleted?'恢复':'移除'}</button>}</div>
          {row.minor && <small className="lc-cut-low">容错导入，个别画面可能有瑕疵。请检查剪出的片段。</small>}
          {!deleted && row.error && <small>{row.error}</small>}
        </div>;
      })}
    </div>
  </div>;
}

