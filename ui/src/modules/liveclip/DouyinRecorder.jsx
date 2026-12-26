import {useFeedback} from '../../useFeedback.js';
import React, {useCallback, useEffect, useRef, useState} from 'react';
import {invoke} from '@tauri-apps/api/core';
import {Captions, ChevronDown, ChevronUp, FolderOpen, LockKeyhole, Pause, Pencil, Play, Square, Trash2, TriangleAlert} from 'lucide-react';
import './douyin.css';

const call = request => invoke('liveclip_douyin', {request});
const explain = error => (typeof error === 'string' ? error : error?.message) || '抖音录制服务暂时不可用，请重试。';
const qualities = ['原画', '高清', '标清'];
// Keep the original wire value so saved rooms and new rooms use the same policy.
const qualityOf = media => qualities.includes(media.quality) ? media.quality : '原画';
const qualityLabel = value => value === '原画' ? '锁定最高画质' : value;
const qualityHint = '优先录制有声音、实测分辨率最高的线路。分辨率相同时优先选高帧率（如 30 帧优先于 22 帧），再比较码率。实际分辨率取决于直播源，最高只有 720P 时也会照常录下。';
const roomNote = value => value?.startsWith('抖音直播 · ') ? '' : value?.trim() || '';
const labels = {paused:'已暂停', monitoring:'监控中', checking:'检查中', recording:'录制中', stopping:'保存中', error:'异常'};
const transcribes = settings => Boolean(settings.media_settings?.legacy?.transcribe ??
  settings.route_settings?.some?.(step => step.lane === 'transcribe'));

export function isDouyin(room) {
  const legacy = room.settings.media_settings?.legacy;
  return legacy?.platform === 'douyin' || /^https?:\/\/(?:[\w-]+\.)*douyin\.com(?:\/|$)/i.test(legacy?.monitor_page);
}

export function useDouyinRecorder(enabled, onChange) {
  const [data, setData] = useState(null);
  const [problem, setProblem] = useState('');
  const [busy, setBusy] = useState(null);
  const [notice, setNotice, dismissNotice] = useFeedback('', undefined, '直播监控');
  const [error, setError] = useState('');
  const lock = useRef(false);
  const read = useRef(null);
  const refresh = useCallback(() => read.current?.(), []);

  // Only one outstanding read. A command finishing during a read requests a fresh snapshot.
  useEffect(() => {
    if (!enabled) return;
    let timer, disposed = false, pending = false, again = false;
    async function poll() {
      if (pending) {again = true; return;}
      clearTimeout(timer);
      pending = true;
      try {
        const result = await call({action:'list'});
        if (!disposed && !again) {setData(result); setProblem('');}
      } catch (e) {
        if (!disposed && !again) setProblem(explain(e));
      } finally {
        pending = false;
        if (!disposed) {
          timer = setTimeout(poll, again ? 0 : 3000);
          again = false;
        }
      }
    }
    read.current = poll;
    poll();
    return () => {disposed = true; clearTimeout(timer); read.current = null;};
  }, [enabled]);

  function clear() {setNotice(''); setError('');}
  async function act(request) {
    if (!enabled || lock.current) return false;
    lock.current = true;
    setBusy(request);
    clear();
    try {
      const result = await call(request);
      setNotice(result?.message || '');
      if (request.action !== 'folder') {
        refresh();
        onChange();
      }
      return true;
    } catch (e) {
      setError(explain(e));
      refresh();
      return false;
    } finally {lock.current = false; setBusy(null);}
  }

  return {data, busy, error, notice, dismissNotice, issue:problem || data?.issue, clear, act, refresh,
    rooms:new Map((data?.rooms || []).map(room => [room.room_id, room]))};
}

export function DouyinForm({room, busy, error, onSave, onClose}) {
  const settings = room?.settings || {};
  const media = settings.media_settings || {};
  const legacy = media.legacy || {};
  const [url, setUrl] = useState(legacy.monitor_page || '');
  const [name, setName] = useState(roomNote(settings.display_name));
  const [quality, setQuality] = useState(qualityOf(media));
  const [interval, setIntervalSeconds] = useState(Number(legacy.interval) || 60);
  const [transcribe, setTranscribe] = useState(transcribes(settings));
  const [start, setStart] = useState(true);

  function submit(event) {
    event.preventDefault();
    if (busy || !url.trim()) return;
    onSave({...(room ? {action:'edit', room_id:room.room_id} : {action:'add', start}),
      url:url.trim(), name:name.trim(), quality, interval:Number(interval), transcribe});
  }

  return <form autoComplete="off" onSubmit={submit}>
    <div className="lc-rec-body lc-dy-fields">
      <label className="lc-wide">录制地址
        <textarea aria-label="录制地址" autoFocus={!room} rows={3} required readOnly={!!room} spellCheck={false}
          placeholder="粘贴抖音主播主页、直播间链接或含短链接的分享内容" value={url} onChange={e => setUrl(e.target.value)}/>
        {room && <small>录制地址不可更改。如需监控其他地址，请新增录制。</small>}
      </label>
      <label>备注（选填）
        <input value={name} placeholder="例如，男裤主号" onChange={e => setName(e.target.value)} aria-describedby="lc-dy-note-hint"/>
        <small id="lc-dy-note-hint">仅供自己识别，不影响抖音昵称。</small>
      </label>
      <label>监控间隔（秒）
        <input type="number" min="10" max="3600" required value={interval} onChange={e => setIntervalSeconds(e.target.value)}/>
      </label>
      <label>视频画质
        <select value={quality} onChange={e => setQuality(e.target.value)}
          aria-describedby={quality === '原画' ? 'lc-dy-quality-hint' : undefined}>
          {qualities.map(q => <option key={q} value={q}>{qualityLabel(q)}</option>)}
        </select>
      </label>
      <label>录完后
        <select value={transcribe ? 'transcribe' : 'save'} onChange={e => setTranscribe(e.target.value === 'transcribe')}>
          <option value="save">仅保存原片</option><option value="transcribe">保存并自动转写</option>
        </select>
      </label>
      {quality === '原画' && <p className="lc-wide lc-rec-tip" id="lc-dy-quality-hint">
        <LockKeyhole size={14} aria-hidden="true"/>{qualityHint}
      </p>}
      {!room && <label className="lc-wide"><input type="checkbox" checked={start} onChange={e => setStart(e.target.checked)}/>
        保存后启用监控，开播自动录制</label>}
      <small className="lc-wide">只录制有权保存的直播。可最小化工具箱，重新打开后会恢复已启用的监控。</small>
      {error && <p role="alert" className="lc-wide">{error}</p>}
    </div>
    <footer><button type="button" disabled={busy} onClick={onClose}>取消</button>
      <button type="submit" className="lc-primary" disabled={busy || !url.trim()}>{busy ? '保存中…' : room ? '保存修改' : start ? '保存并监控' : '保存录制'}</button>
    </footer>
  </form>;
}

function elapsed(seconds) {
  const value = Math.max(0, Math.floor(Number(seconds) || 0));
  return [Math.floor(value / 3600), Math.floor(value / 60) % 60, value % 60].map(n => String(n).padStart(2, '0')).join(':');
}

function StreamQuality({stream}) {
  const {width, height, fps, bitrate_kbps: bitrate, limited, partial} = stream || {};
  const measured = Number.isInteger(width) && width > 0 && Number.isInteger(height) && height > 0;
  const warnings = [measured && limited && '实测低于 1080P', partial && '部分线路未测到画质'].filter(Boolean);
  return <div className="lc-dy-stream" role="group" aria-label="直播实测画质">
    <span>{measured ? '实测 ' + width + ' × ' + height : '暂未测到分辨率'}</span>
    {Number.isFinite(fps) && fps > 0 && <span>{fps} 帧/秒</span>}
    {Number.isFinite(bitrate) && bitrate > 0 && <span>{bitrate} kbps</span>}
    {warnings.length > 0 && <span className="lc-dy-limit">
      <TriangleAlert size={13} aria-hidden="true"/>{warnings.join('，')}
    </span>}
  </div>;
}

function DouyinAvatar({avatar, name}) {
  const [failed, setFailed] = useState(null);
  const usable = typeof avatar === 'string' && avatar !== failed &&
    /^data:image\/(?:jpeg|png|webp);base64,[A-Za-z0-9+/]+={0,2}$/.test(avatar);
  return <span className="lc-face" aria-hidden="true">
    {usable ? <img src={avatar} alt="" onError={() => setFailed(avatar)}/> : Array.from(name)[0]}
  </span>;
}

export function DouyinRoom({room, live, enabled, canManage, recorder, onEdit, navigate, Dialog}) {
  const [expanded, setExpanded] = useState(false);
  const [confirm, setConfirm] = useState(null);
  const {settings, room_id} = room;
  const media = settings.media_settings;
  const quality = qualityOf(media);
  const legacy = media.legacy;
  const name = live?.anchor?.trim() || settings.display_name || '抖音直播';
  const note = roomNote(settings.display_name);
  const status = live?.status;
  const recording = status === 'recording';
  const active = recording || status === 'stopping';
  const editHint = active ? '请先停止录制并等待录像保存完成' : live?.armed || status === 'checking' ? '请先暂停监控，再编辑或移除' : '';
  const action = recording ? 'stop' : live?.armed ? 'pause' : 'start';
  const disabled = !canManage || !enabled || !!recorder.busy || status === 'stopping' || !live;
  const library = live?.library;
  const selection = {recordingId:null, mediaId:library?.media_id || null, projectId:library?.project_id || null,
    transcriptId:null, transcriptRevision:null, speechTaskId:library?.speech_task_id || null, rulesTaskId:null,
    reviewId:null, approvedReviewId:null, approvedRevision:null};
  const caption = labels[status] || (!enabled ? '服务未启用' : recorder.data || recorder.issue ? '状态未知' : '读取中');
  const command = action => recorder.act({action, room_id});
  const show = action => {recorder.clear(); setConfirm(action);};
  const summary = (legacy.monitor_page || '').replace(/^https?:\/\//i, '').split(/[?#]/)[0];
  return <article className="lc-room lc-dy-room" data-state={status} aria-label={name}>
    <div className="lc-rec-row">
      <div className="lc-person">
        <DouyinAvatar avatar={live?.avatar} name={name}/>
        <div>
          <div className="lc-dy-name">
            <h3>{name}</h3>
            <span className="lc-dy-quality" title={quality === '原画' ? qualityHint : undefined}>
              {quality === '原画' && <LockKeyhole size={12} aria-hidden="true"/>}{qualityLabel(quality)}
            </span>
          </div>
          <p title={summary}>{note && note !== name ? '备注 · ' + note : '抖音 · ' + (summary.length > 38 ? '主播主页' : summary)}</p>
        </div>
      </div>
      <div className="lc-dy-state">
        <span className="lc-rec-state" title={live?.message}>{caption}</span>
        {active && <time aria-label="录制时长">{elapsed(live.duration)}</time>}
      </div>
      <span className="lc-route">{transcribes(settings) ? '自动转写' : '仅保存原片'}</span>
      <div className="lc-rec-ops">
        <button disabled={disabled} onClick={() => recording ? show('stop') : command(action)}>
          {active ? <Square/> : live?.armed ? <Pause/> : <Play/>}
          {recorder.busy?.room_id === room_id ? '处理中…' : status === 'stopping' ? '保存中' : recording ? '停止并保存' : live?.armed ? '暂停监控' : '启用监控'}
        </button>
        <button className="lc-compact" title={editHint || '编辑录制'} aria-label={'编辑 ' + name} disabled={disabled || !!editHint} onClick={() => onEdit(room)}><Pencil/></button>
        <button className="lc-compact" title={expanded ? '收起录制详情' : '展开录制详情'} aria-label={name + '录制详情'}
          aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>{expanded ? <ChevronUp/> : <ChevronDown/>}</button>
      </div>
      {active && <StreamQuality stream={live.stream}/>}
    </div>
    {status === 'error' && live.message && <p className="lc-dy-warning" role="alert">{live.message}</p>}
    {expanded && <div className="lc-dy-details">
      <div>
        <div className="lc-dy-meta">
          <span>{qualityLabel(quality)}</span><span>每 {legacy.interval || 60} 秒监控</span>
          {!!live?.file_size && <span>{(live.file_size / 1048576).toFixed(1)} MB</span>}
          {!!library?.count && <span>已保存 {library.count} 段</span>}
        </div>
        {live?.message && status !== 'error' && <p>{live.message}</p>}
        {library?.message && <p>{library.message}</p>}
        {editHint && <p>{editHint}</p>}
      </div>
      <div className="lc-rec-ops">
        {enabled && <button title={recorder.data?.root} onClick={() => recorder.act({action:'folder'})}><FolderOpen/>目录</button>}
        <button onClick={() => navigate('library', selection)}>查看录像</button>
        <button disabled={!library?.media_id} title={library?.media_id ? '打开最近入库的录像' : '录像入库后可转写'}
          onClick={() => navigate('transcript', selection)}><Captions/>前往转写</button>
        <button className="lc-compact lc-delete" title={editHint || '移除录制任务'}
          aria-label={'移除 ' + name} disabled={disabled || !!editHint} onClick={() => show('remove')}><Trash2/></button>
      </div>
    </div>}
    {confirm && <Dialog title={confirm === 'remove' ? '移除录制任务' : '结束本场录制'} onClose={() => setConfirm(null)} busy={!!recorder.busy}>
      <div className="lc-rec-guide">
        <h4>{name}</h4><p>{confirm === 'remove' ? '将停止监控并从列表移除。已保存的录像、转写和项目都会保留。' : '将停止本场录制和后续监控。保存完成后，录像会自动加入项目。'}</p>
        {recorder.error && <p role="alert">{recorder.error}</p>}
      </div>
      <footer><button disabled={!!recorder.busy} onClick={() => setConfirm(null)}>取消</button>
        <button className="lc-primary" disabled={disabled || (confirm === 'remove' ? !!editHint : !recording)} onClick={async () => {
          if (await command(confirm)) setConfirm(null);
        }}>{confirm === 'remove' ? '确认移除' : '确认停止并保存'}</button>
      </footer>
    </Dialog>}
  </article>;
}

export function DouyinLogin({Dialog, loggedIn, refresh, onClose}) {
  const [session, setSession] = useState(null);
  const [message, setMessage] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!session || busy) return;
    let cancelled = false, timer;
    async function poll() {
      try {
        const result = await call({action:'login_status', session_id:session});
        if (cancelled) return;
        setMessage(result.message || '等待你完成登录');
        if (result.status === 'completed') {setSession(null); refresh(); return;}
        if (['closed','expired','cancelled','error','failed'].includes(result.status)) {setSession(null); return;}
        timer = setTimeout(poll, 2500);
      } catch (e) {if (!cancelled) setError(explain(e));}
    }
    timer = setTimeout(poll, 1800);
    return () => {cancelled = true; clearTimeout(timer);};
  }, [session, busy, refresh]);

  async function login(action) {
    if (busy) return;
    if (!session && action === 'login_cancel') {onClose(); return;}
    setBusy(true);
    setError('');
    try {
      const reply = await call(session ? {action, session_id:session} : {action});
      setMessage(reply.message || '');
      if (action === 'login_cancel') onClose();
      else if (action === 'login_finish' && (reply.logged_in || reply.status === 'completed')) {
        setSession(null);
        refresh();
        onClose();
      } else setSession(reply.session_id || session);
    } catch (e) {setError(explain(e));}
    finally {setBusy(false);}
  }

  const close = () => login('login_cancel');
  return <Dialog title="抖音登录" onClose={close} busy={busy}>
    <div className="lc-rec-guide">
      <h4>{session ? '等待你完成登录' : loggedIn ? '本机已有抖音登录状态' : '尚未登录抖音'}</h4>
      <p>请在专用窗口中登录抖音，完成后点击「我已登录，保存状态」。登录状态仅保存在本机，用于检查开播和录制。</p>
      {message && <p role="status">{message}</p>}
      {error && <p role="alert">{error}</p>}
    </div>
    <footer>
      <button disabled={busy} onClick={close}>{session ? '取消并关闭登录窗口' : '关闭'}</button>
      <button disabled={busy} className="lc-primary" onClick={() => login(session ? 'login_finish' : 'login_open')}>
        {busy ? '正在处理…' : session ? '我已登录，保存状态' : loggedIn ? '重新登录' : '打开登录窗口'}
      </button>
    </footer>
  </Dialog>;
}
