import React, {useCallback, useEffect, useRef, useState} from 'react';
import {invoke} from '@tauri-apps/api/core';
import {FileVideo, FolderOpen, LoaderCircle, Upload, X} from 'lucide-react';
import {available} from './client.js';
import {useView} from './session.js';
import './libraryDrop.css';

const labels = {
  queued:'排队中', running:'校验中', recovering:'恢复中', paused:'已暂停', stopping:'停止中',
  succeeded:'已导入', failed:'校验失败', cancelled:'已取消',
};

function DropResults({batch, client, query, features, navigate, clear, imports}) {
  const [error, setError] = useState('');
  const load = useCallback(() => client.tasks({state:null, limit:100}, null), [client]);
  const history = useView(load, {...query, enabled:!imports && query.enabled && batch.imports.length > 0 && available(features,'tasks')});
  const states = new Map((imports || history.data?.items || []).map(row => [row.task_id, row.state]));
  async function transcribe(id) {
    setError('');
    try {
      const [mediaId] = (await client.localImportProgress(id)).media_ids;
      if (!mediaId) throw new Error('录像还在入库，请稍后再试。');
      navigate('transcript',{mediaId, recordingId:null, projectId:null, transcriptId:null,
        transcriptRevision:null, speechTaskId:null, rulesTaskId:null, reviewId:null,
        approvedReviewId:null, approvedRevision:null});
    } catch (e) { setError(e.message || '读取录像失败，请查看任务记录。'); }
  }
  const ready = batch.imports.filter(row => states.get(row.task_id) === 'succeeded').length;
  const failed = batch.imports.filter(row => ['failed','cancelled'].includes(states.get(row.task_id))).length;
  const compact = available(features, 'quick_cut') && batch.imports.length > 0;
  const Body = compact ? 'details' : 'div';
  return <div className="lc-drop-results" aria-label="本次拖入结果">
    <div className="lc-drop-summary">
      <strong role="status">本次拖入 {batch.imports.length + batch.skipped.length} 个文件 · 已导入 {ready} 条{failed > 0 && ' · 未导入 ' + failed + ' 条'}{batch.skipped.length > 0 && ' · 跳过 ' + batch.skipped.length + ' 个文件'}</strong>
      <div>
        {batch.imports.length > 0 && <button onClick={() => navigate('exports')}>查看任务</button>}
        <button aria-label="收起拖入结果" onClick={clear}><X size={15}/></button>
      </div>
    </div>
    {error && <p role="alert">{error}</p>}
    <Body>
    {compact && <summary>查看拖入明细</summary>}
    <ul>
      {batch.imports.map(({task_id:id,display_name:name}) => {
        const state = states.get(id);
        return <li key={id} data-state={state}>
          <span title={name}>{name}</span><small>{labels[state] || '已提交'}</small>
          {!compact && state === 'succeeded' && available(features,'local_import_progress') &&
            <button onClick={() => transcribe(id)}>前往转写</button>}
        </li>;
      })}
      {batch.skipped.map(({display_name:name,message},i) =>
        <li key={i} data-state="skipped"><span title={name}>{name}</span><small>{message}</small></li>)}
    </ul>
    </Body>
  </div>;
}

export default function LibraryDrop({query, enabled, busy, pending, onPick, reset, onSubmitted, client, features, navigate, imports}) {
  const [hover, setHover] = useState(false);
  const [copying, setCopying] = useState(false);
  const [error, setError] = useState('');
  const [batch, setBatch] = useState(null);
  const lock = useRef(false);
  const blocked = busy || copying || pending;
  const active = query.enabled && enabled;
  useEffect(() => {
    if (!active) return;
    function leave() { setHover(false); }
    function nativeHover(event) { setHover(Boolean(event.detail?.active)); }
    function over(event) {
      if (!Array.from(event.dataTransfer?.types || []).includes('Files')) return;
      // The image tools' document handler would otherwise set dropEffect to none.
      event.preventDefault();
      event.stopPropagation();
      event.dataTransfer.dropEffect = blocked ? 'none' : 'copy';
      setHover(true);
    }
    async function received(event) {
      leave();
      const id = event.detail?.drop_id;
      if (typeof id !== 'string' || !id) return;
      if (blocked || lock.current) {
        setError(pending ? '请先核对上次导入或重新选择素材，再拖入录像。' : '正在处理上一项操作，请完成后再拖入。');
        return;
      }
      lock.current = true;
      setCopying(true);
      setError('');
      setBatch(null);
      try {
        // Only the native event owns filesystem paths. The renderer redeems its ticket once.
        const result = await invoke('liveclip_drop_media', {request:{drop_id:id}});
        setBatch(result);
        if (result.imports.length) onSubmitted(result.imports);
      } catch (e) {
        setError(typeof e === 'string' ? e : e?.message || '拖入失败，请重新拖入或选择素材。');
      } finally {
        lock.current = false;
        setCopying(false);
      }
    }
    function exit(event) { if (!event.relatedTarget) leave(); }
    window.addEventListener('aixkom-drag-state', nativeHover);
    window.addEventListener('aixkom-files-dropped', received);
    window.addEventListener('dragover', over, true);
    window.addEventListener('dragleave', exit);
    window.addEventListener('drop', leave);
    window.addEventListener('blur', leave);
    return () => {
      window.removeEventListener('aixkom-drag-state', nativeHover);
      window.removeEventListener('aixkom-files-dropped', received);
      window.removeEventListener('dragover', over, true);
      window.removeEventListener('dragleave', exit);
      window.removeEventListener('drop', leave);
      window.removeEventListener('blur', leave);
    };
  }, [active, blocked, pending, onSubmitted]);
  useEffect(() => {if (!active) setHover(false);}, [active]);
  const dragging = hover && !blocked && active;
  const Icon = copying ? LoaderCircle : dragging ? Upload : FileVideo;
  return <>
    <div className={'lc-dropzone' + (dragging ? ' is-dragging' : '')} aria-busy={copying}>
      <span className="lc-drop-icon"><Icon size={23} strokeWidth={1.8} aria-hidden="true"/></span>
      <div className="lc-drop-copy">
        <strong aria-live="polite">{copying ? '正在复制并提交录像…' : dragging ? '松开即可导入录像' :
          pending ? '上次导入等待核对' : enabled ? '把录像拖到这里' : '本地导入暂不可用'}</strong>
        <small>{copying ? '大文件需要一些时间，可以切换到其他工具。' :
          available(features,'quick_cut') ? '支持 MP4、MOV、TS 多选。已导入的录像直接在下方勾选。' : '支持 MP4、MOV、TS，可一次拖入多个文件'}</small>
      </div>
      <button className="lc-primary" disabled={!enabled || busy || copying}
        onClick={() => {setError(''); onPick();}}>
        <FolderOpen size={16}/>{pending ? '核对本次导入' : '导入本地素材'}
      </button>
      {pending && <button disabled={busy} onClick={reset}>重新选择素材</button>}
    </div>
    {error && <p role="alert">{error}</p>}
    {batch && (!imports || batch.skipped.length > 0) && <DropResults batch={batch} query={query} client={client} features={features} navigate={navigate}
      imports={imports} clear={() => setBatch(null)}/>}
  </>;
}

