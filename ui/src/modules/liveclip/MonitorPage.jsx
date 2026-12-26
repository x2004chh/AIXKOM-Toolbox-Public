import Feedback from '../../Feedback.jsx';

import React, {useCallback, useEffect, useRef, useState} from 'react';
import {
  ChevronDown, ChevronUp, CircleHelp, FolderOpen, ListChecks, Pause, Pencil, Plus,
  Radio, RefreshCw, Search, ShieldCheck, Square, Trash2, X, ArrowRight,
} from 'lucide-react';
import {available, sourceStateLabel} from './client.js';
import {useView} from './session.js';
import {invoke} from '@tauri-apps/api/core';
import SourceAuthorizationForm from './SourceAuthorizationForm.jsx';
import {DouyinForm, DouyinLogin, DouyinRoom, isDouyin, useDouyinRecorder} from './DouyinRecorder.jsx';
import WechatRemote from './WechatRemote.jsx';
import {ActionStatus, Restricted, usePage, ViewStatus} from './Workspace.jsx';

const emptyRoom = {
  display_name: '', provider: '', room_key: '', source_ref: '', media_settings: {},
  route_settings: [],
};
const labels = {
  offline: '未开播', monitoring: '监控中', recording: '录制中', paused: '已暂停', stopped: '已停止',
  waiting: '等待', interrupted: '已中断', backoff: '等待重试', disk_full: '磁盘空间不足',
  complete: '已完成', insufficient_evidence: '场次证据不足', authorization_required: '需要授权',
  rate_limited: '限流', resolution_failed: '解析失败',
};

const providerName = id => id === 'direct-hls' ? 'HLS 直播流' : id;
const qualityOptions = ['原画', '1080p', '720p', '480p', '360p'];
const filterNames = {all:'全部状态', recording:'录制中', monitoring:'监控中', paused:'已暂停', auth:'待授权', idle:'未开播', other:'其他'};
function roomStatus(room, records) {
  const active = records.find(record => ['recording','waiting','backoff'].includes(record.state));
  if (active) return active.state;
  if (room.authorization_state && room.authorization_state !== 'active') return 'auth';
  if (records.some(record => record.state === 'paused')) return 'paused';
  if (room.armed && ['monitoring','offline'].includes(room.state)) return 'monitoring';
  if (room.state === 'offline') return 'idle';
  return room.state;
}

function RecorderDialog({title, onClose, busy, children}) {
  const ref = useRef(null);
  useEffect(() => {
    const dialog = ref.current;
    dialog.showModal();
    return () => dialog.close();
  }, []);
  return <dialog className="lc-rec-dialog" ref={ref} aria-label={title}
    onCancel={event => {event.preventDefault(); if (!busy) onClose();}}>
    <header><h3>{title}</h3><button className="lc-compact" aria-label="关闭" disabled={busy} onClick={onClose}><X/></button></header>
    {children}
  </dialog>;
}

function RoomForm({form, sources, canDispatch, status, onClose, onSave, picker}) {
  const [draft, setDraft] = useState(form.settings);
  const [error, setError] = useState('');
  const editing = Boolean(form.room);
  const providers = sources || [];
  const provider = draft.provider || (providers.length === 1 ? providers[0].provider : '');
  const quality = draft.media_settings?.quality || draft.media_settings?.preferred_quality || '原画';
  const set = patch => {setError(''); setDraft({...draft, ...patch});};
  const routes = Array.isArray(draft.route_settings) ? draft.route_settings : [];
  const transcribe = routes.some(route => route.lane === 'transcribe');
  function submit(event) {
    event.preventDefault();
    if (status.busy) return;
    const roomKey = draft.room_key.trim();
    if (!draft.display_name.trim()) return setError('请输入主播或房间名。');
    if (!provider) return setError('请选择录制来源。');
    if (!editing && (!roomKey || (provider === 'direct-hls' &&
        (!/^[\p{L}\p{N}_.-]+$/u.test(roomKey) || new TextEncoder().encode(roomKey).length > 256)))) {
      return setError('请填写简短的房间标识，可使用汉字、字母、数字、点、横线或下划线。直播流地址请在保存后单独授权。');
    }
    onSave({...draft, provider, room_key:editing ? draft.room_key : roomKey, display_name:draft.display_name.trim()});
  }
  return <RecorderDialog title={editing ? '编辑录制' : '新增录制'} onClose={onClose} busy={status.busy}>
    {picker}
    <form onSubmit={submit} autoComplete="off">
      <div className="lc-rec-body">
        <label className="lc-wide">主播或房间名
          <input required autoFocus placeholder="例如，旗舰店直播间" value={draft.display_name}
            onChange={e => set({display_name:e.target.value})}/>
        </label>
        <label>房间标识
          <input required readOnly={editing} placeholder="房间号或自定义编号" value={draft.room_key}
            onChange={e => set({room_key:e.target.value})}/>
        </label>
        <label>录制来源
          <select value={provider} required disabled={editing} onChange={e => set({provider:e.target.value})}>
            {!provider && <option value="">请选择来源</option>}
            {provider && !providers.some(item => item.provider === provider) &&
              <option value={provider}>{providerName(provider)}</option>}
            {providers.map(item => <option key={item.provider} value={item.provider}>{providerName(item.provider)}</option>)}
          </select>
        </label>
        {!editing && providers.some(item => item.provider === provider && item.requires_authorization) &&
          <p className="lc-wide lc-rec-tip"><ShieldCheck size={16}/>保存后，点击直播间旁的「管理来源授权」填写授权直链。</p>}
        <label>优先画质
          <select value={quality} onChange={e => set({media_settings:{...draft.media_settings, quality:e.target.value}})}>
            {[...new Set([...qualityOptions, quality])].map(q => <option key={q}>{q}</option>)}
          </select>
        </label>
        {canDispatch && <label>录完后
          <select value={transcribe ? 'transcribe' : 'none'} onChange={e => set({route_settings:e.target.value === 'transcribe'
            ? [...routes, {lane:'transcribe', rule_version_id:null, parameters:{}}]
            : routes.filter(route => route.lane !== 'transcribe')})}>
            <option value="none">{routes.some(route => route.lane !== 'transcribe') ? '保留其他步骤' : '仅保存原片'}</option>
            <option value="transcribe">安排转写</option>
          </select>
        </label>}
        {error && <p role="alert" className="lc-wide">{error}</p>}
        {status.error && <div className="lc-wide"><ActionStatus status={status}/></div>}
      </div>
      <footer><button type="button" disabled={status.busy} onClick={onClose}>取消</button>
        <button className="lc-primary" type="submit" disabled={status.busy || !provider}>{status.busy ? '保存中…' : '保存房间'}</button>
      </footer>
    </form>
  </RecorderDialog>;
}

function StopDialog({recording, canDispatch, onClose, onStop}) {
  const dialog = useRef(null);
  useEffect(() => {dialog.current.showModal();}, []);
  return <dialog ref={dialog} onCancel={onClose} aria-labelledby="lc-stop-title">
    <h3 id="lc-stop-title">结束本场录制</h3>
    <p>停止后会保存当前片段。请等待录像保存完成。</p>
    <div className="lc-actions">
      <button className="lc-primary" autoFocus onClick={() => onStop(recording, 'save_only')}>仅保存原片</button>
      {canDispatch && <button onClick={() => onStop(recording, 'save_and_dispatch')}>保存并执行录后流程</button>}
      <button onClick={onClose}>返回</button>
    </div>
  </dialog>;
}

export default function MonitorPage(props) {
  const {client, features, snapshot, query, navigate} = props;
  const load = useCallback(() => client.rooms(false), [client]);
  const {view, status, run} = usePage(props, load);
  const [search, setSearch] = useState('');
  const [form, setForm] = useState(null);
  const [selected, setSelected] = useState(null);
  const [finish, setFinish] = useState(null);
  const [observation, setObservation] = useState(null);
  const [confirm, setConfirm] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [authorization, setAuthorization] = useState(null);
  const capture = snapshot.recordings.find(item => item.recording_id === selected);
  const loadCapture = useCallback(() => client.captureStatus(selected), [client, selected]);
  const detail = useView(loadCapture, {...query, enabled: query.enabled && Boolean(capture) && available(features, 'capture')});
  const loadSources = useCallback(() => client.sourceCapabilities(), [client]);
  const sources = useView(loadSources, {...query, enabled: query.enabled && available(features, 'source')});
  const canCapture = available(features, 'capture');
  const canSource = available(features, 'source');
  const canAuthorize = available(features, 'authorization');
  const canManage = available(features, 'room_management');
  const canAutoMonitor = !features.automatic_monitoring || available(features, 'automatic_monitoring');
  const canDispatch = available(features, 'recording_dispatch');
  const [filter, setFilter] = useState('all');
  const [toolsOpen, setToolsOpen] = useState(false);
  const [help, setHelp] = useState(false);
  const [authError, setAuthError] = useState('');
  const [lastForm, setLastForm] = useState(false);
  const [login, setLogin] = useState(false);
  const canDouyin = features.douyin_recorder?.state === 'available';
  const douyin = useDouyinRecorder(canDouyin && query.enabled, () => {view.retry(); props.refresh();});
  const filters = canDouyin ? {...filterNames, checking:'检查中', stopping:'保存中', error:'异常'} : filterNames;
  const keyword = search.trim().toLowerCase();
  const states = (view.data || []).map(room => {
    if (isDouyin(room)) {
      const live = douyin.rooms.get(room.room_id);
      return {room, dy:true, live, state:live?.status || (canDouyin ? 'loading' : 'unavailable')};
    }
    const records = snapshot.recordings.filter(record => record.room_id === room.room_id);
    return {room, records, state:roomStatus(room, records)};
  });
  const rooms = states.filter(({room:{settings}, state, live}) =>
    (filter === 'all' || (filter === 'other' ? !Object.hasOwn(filters, state) : filter === state)) &&
    [settings.display_name, settings.room_key, live?.anchor, settings.media_settings?.legacy?.monitor_page]
      .some(value => value?.toLowerCase().includes(keyword)));
  const recorded = states.filter(item => item.state === 'recording').length;
  const monitoring = states.filter(item => item.live?.armed && !['recording','stopping'].includes(item.state)).length;

  function openForm(room) {
    setLastForm(false);
    douyin.clear();
    setForm({room, dy:room ? isDouyin(room) : canDouyin, settings:room?.settings || {...emptyRoom}});
  }
  const picker = form && !form.room && canDouyin && sources.data?.length > 0 &&
    <div className="lc-dy-picker" role="group" aria-label="录制类型">
      <button aria-pressed={form.dy} onClick={() => setForm({...form, dy:true})}>抖音直播</button>
      <button aria-pressed={!form.dy} onClick={() => setForm({...form, dy:false})}>HLS 直播流</button>
    </div>;

  async function saveDouyin(request) {
    if (!await douyin.act(request)) return;
    setForm(null);
    if (!form.room) {setSearch(''); setFilter('all');}
  }

  async function openAuthorization(room) {
    setAuthError('');
    setAuthorization(null);
    try {
      const reply = await invoke('liveclip_authorization', {action:'list'});
      if (!reply.ok) throw new Error();
      setAuthorization({room:room.room_id, grant:reply.data.find(item => item.room_id === room.room_id)});
    } catch {setAuthError('无法读取授权状态，请重试。');}
  }

  async function mutate(variant, revision) {
    return run(command => client.mutateRoom(command, variant), '房间已更新。',
      {key: JSON.stringify(variant), revision});
  }

  async function save(settings) {
    setLastForm(true);
    const {room} = form;
    const result = await mutate(room ? {Update: {room_id: room.room_id, settings}} : {Create: settings}, room?.revision ?? 0);
    if (result) {
      setForm(null);
      if (!room) {setSearch(''); setFilter('all');}
    }
  }

  async function observe(roomId) {
    setObservation(null);
    setConfirm(false);
    const result = await run(() => client.observeRoom(roomId));
    if (result) setObservation({roomId, ...result});
  }

  async function start() {
    const confirmation = observation.confirmation_required ? {observation_ref: observation.observation_ref, confirmed: true} : null;
    setConfirming(true);
    const result = await run(async command => {
      try {
        return await client.startRecording(observation.roomId, command.request_id, confirmation);
      } catch (error) {
        if (error.code === 'source_observation_stale' || error.code === 'source_authorization_required') {
          setObservation({roomId: observation.roomId, state: 'source_observation_stale'});
          setConfirm(false);
        }
        throw error;
      }
    },
      receipt => receipt.created ? '录制任务已提交。' : '已找到同一场次的录制任务。', {key: JSON.stringify(observation)});
    setConfirming(false);
    if (result) setObservation(null);
  }

  function stop(recording, mode) {
    setFinish(null);
    run(command => client.stopRecording(command, recording.recording_id, mode), '正在停止录制，请等待录像保存完成。',
      {key: recording.recording_id + ':' + mode, revision: recording.revision});
  }

  return <section className="lc-recorder">
    <header className="lc-rec-head">
      <div><h2>监控与录制</h2>
        <p>{view.data ? states.length + ' 个直播间' : '正在读取直播间…'}{monitoring > 0 && ' · ' + monitoring + ' 个监控中'}{recorded > 0 && ' · ' + recorded + ' 个正在录制'}</p>
      </div>
      <div className="lc-rec-buttons">
        <button onClick={()=>navigate('exports',{openRecordings:true,taskFocus:null})}><ListChecks/>录制记录</button>
        <div className="lc-rec-tools" onBlur={e => {if(!e.currentTarget.contains(e.relatedTarget)) setToolsOpen(false);}}
          onKeyDown={e => {if (e.key === 'Escape') {setToolsOpen(false); e.currentTarget.firstElementChild.focus();}}}>
          <button onClick={() => setToolsOpen(!toolsOpen)} aria-expanded={toolsOpen}>录制工具<ChevronDown size={14}/></button>
          {toolsOpen && <div className="lc-rec-pop" onClick={() => setToolsOpen(false)}>
            <button onClick={() => {view.retry();sources.retry();props.refresh();douyin.refresh();}}><RefreshCw/>刷新列表</button>
            {canDouyin && <button onClick={() => douyin.act({action:'folder'})} title={douyin.data?.root}><FolderOpen/>打开抖音录制目录</button>}
            <button onClick={() => navigate('library',{recordingId:null})}><FolderOpen/>查看本地录像</button>
            <button onClick={() => navigate('exports')}><ListChecks/>任务队列<span>{snapshot.summary?.active || 0} 运行 · {snapshot.summary?.queued || 0} 排队</span></button>
            <button onClick={() => setHelp(true)}><CircleHelp/>录制说明</button>
          </div>}
        </div>
        {canDouyin && <button onClick={() => setLogin(true)}><ShieldCheck/>{douyin.data?.logged_in ? (douyin.data.verdict==='valid'?'上次核验有效':douyin.data.verdict==='expired'?'登录已过期':douyin.data.verdict==='verification'?'需要本人验证':'登录已保存 · 待核验') : '抖音登录'}{douyin.data?.checked_at>0&&<small>{new Date(douyin.data.checked_at*1000).toLocaleString('zh-CN')}</small>}{douyin.data?.logged_in&&!douyin.data?.protected&&<small>登录保护待迁移</small>}</button>}
        <button className="lc-primary" disabled={!canManage || (!canDouyin && !sources.data?.length) || status.busy || !!douyin.busy} onClick={() => openForm(null)}><Plus size={16}/>新增录制</button>
      </div>
    </header>
    <div className="lc-rec-toolbar">
      <label className="lc-rec-search"><Search size={16}/><input type="search" aria-label="搜索房间" placeholder="搜索主播、房间名或房间号"
        value={search} onChange={event => setSearch(event.target.value)}/></label>
      <select aria-label="录制状态" value={filter} onChange={e => setFilter(e.target.value)}>
        {Object.entries(filters).map(([value,name]) => <option key={value} value={value}>{name}</option>)}
      </select>
      {(search || filter !== 'all') && <small>{rooms.length} 个结果</small>}
      {douyin.data?.background && <small title={"后台进程 "+douyin.data.owner}>独立监控后台已连接</small>}
      {canDouyin && query.enabled && <WechatRemote Dialog={RecorderDialog}/>}
    </div>
    {!canManage && <Restricted features={features} name="room_management"/>}
    <Restricted features={features} name="source">{sources.error && <ViewStatus view={sources}/>}</Restricted>
    {!canDouyin && canManage && canSource && sources.data?.length === 0 && <p role="status">没有可用的录制来源，请在录制工具中刷新列表。</p>}
    {canDouyin && douyin.issue && <p role="alert">{douyin.issue} <button onClick={douyin.refresh}>重新读取</button></p>}
    {!form && douyin.notice && <p role="status"><Feedback dismiss={douyin.dismissNotice}>{douyin.notice}</Feedback></p>}
    {!form && douyin.error && <p role="alert">{douyin.error}</p>}
    {login && <DouyinLogin Dialog={RecorderDialog} loggedIn={douyin.data?.logged_in} refresh={douyin.refresh} onClose={() => setLogin(false)}/>}
    {(!view.data || view.error) && <ViewStatus view={view}/>}
    {confirming && <p role="status">正在确认录制场次，请等待服务器回执…</p>}
    {authError && <p role="alert">{authError}</p>}
    {!form && <ActionStatus status={status}/>}
    {form?.dy && <RecorderDialog title={form.room ? '编辑录制' : '新增录制'} onClose={() => setForm(null)} busy={!!douyin.busy}>
      {!douyin.busy && picker}
      <DouyinForm room={form.room} busy={!!douyin.busy} error={douyin.error} onSave={saveDouyin} onClose={() => setForm(null)}/>
    </RecorderDialog>}
    {form && !form.dy && <RoomForm form={form} sources={sources.data} canDispatch={canDispatch} picker={!status.busy && picker}
      status={lastForm ? status : {}} onClose={() => setForm(null)} onSave={save}/>}
    {help && <RecorderDialog title="录制说明" onClose={() => setHelp(false)}>
      <div className="lc-rec-guide">
        {canDouyin && <><h4>抖音直播</h4>
          <p>粘贴主播主页、直播间链接或抖音分享内容。启用监控后，工具箱会定时检查开播并自动录制。关闭工作台时选择保留监控，抖音录制和微信遥控会继续运行。</p>
          <p>若平台提示登录，点击「抖音登录」在专用窗口完成。只录制你有权保存的直播。</p></>}
        <h4>{canDouyin ? 'HLS 直播流' : '录制来源'}</h4>
        <p>{sources.data?.map(source => providerName(source.provider) + (source.requires_authorization ? '（需授权）' : '')).join('、') || '暂时没有可用来源'}</p>
        <p>新增录制时填写房间名和编号，保存后在 HLS 房间右侧管理来源授权。请勿把授权直链填入房间名或编号。</p>
        <h4>{canDouyin ? '手动录制 HLS 直播流' : '开始录制'}</h4>
        <p>{!canAutoMonitor && '此类来源仅支持手动检查。'}点击「检查来源」，确认已开播后点击「开始录制」。</p>
        <h4>保存录像</h4><p>结束录制后，在「录像与项目」中查看已保存的片段。</p>
        {features?.gap_projection?.state === 'limited' && <p>{features.gap_projection.message}</p>}
      </div>
    </RecorderDialog>}
    {view.data && !view.error && !rooms.length && <div className="lc-rec-empty">
      {search || filter !== 'all' ? <>
        <Search size={36} strokeWidth={1.5}/><h3>没有匹配的直播间</h3>
        <p>试试其他关键词，或切换录制状态。</p>
        <button onClick={() => {setSearch(''); setFilter('all');}}>清除筛选</button>
      </> : <>
        <div className="lc-radio-art" aria-hidden="true"><Radio size={38} strokeWidth={1.6}/></div>
        <h3>添加第一场直播</h3>
        <p>{canDouyin ? '点击「新增录制」，粘贴抖音主播主页、直播间链接或分享内容。' : '点击右上角「新增录制」添加直播间，授权后即可检查开播状态。'}</p>
        <button className="lc-empty-link" onClick={() => navigate('library',{recordingId:null})}>
          <FolderOpen size={15}/>查看本地录像<ArrowRight size={14}/>
        </button>
      </>}
    </div>}
    {rooms.length > 0 && <div className="lc-rec-board">
      <div className="lc-rec-cols" aria-hidden="true"><span>主播</span><span>状态</span><span>录完后</span><span>操作</span></div>
      {rooms.map(({room, records, state, dy, live}) => {
        if (dy) return <DouyinRoom key={room.room_id} room={room} live={live} enabled={canDouyin} canManage={canManage}
          recorder={douyin} onEdit={openForm} navigate={navigate} Dialog={RecorderDialog}/>;
        const needsAuth = state === 'auth';
        const canArm = canManage && (room.armed || (canAutoMonitor && canSource && !needsAuth));
        const title = room.settings.display_name || room.settings.room_key;
        return <article className="lc-room" key={room.room_id} data-state={state}>
          <div className="lc-rec-row">
            <div className="lc-person"><span className="lc-face" aria-hidden="true">{Array.from(title)[0]}</span>
              <div><h3>{title}</h3><p>{providerName(room.settings.provider)} · {room.settings.room_key}</p></div>
            </div>
            <div><span className="lc-rec-state">{state === 'auth' ? (room.authorization_state === 'revoked' ? '授权已撤销' : '待授权') :
              filterNames[state] || labels[state] || state}</span></div>
            <span className="lc-route">{room.settings.route_settings?.some?.(step => step.lane === 'transcribe') ? '安排转写' :
              room.settings.route_settings?.length ? '执行录后流程' : '仅保存原片'}</span>
            <div className="lc-rec-ops">
              {(canAutoMonitor || room.armed) && <button disabled={!canArm || status.busy} onClick={() =>
                mutate({SetArmed:{room_id:room.room_id,armed:!room.armed}},room.revision)}>{room.armed ? '停用监控' : '启用监控'}</button>}
              {canAuthorize && <button className={needsAuth ? 'lc-primary' : 'lc-compact'} aria-label="管理来源授权"
                title="管理来源授权" onClick={() => openAuthorization(room)}><ShieldCheck/>{needsAuth && '管理来源授权'}</button>}
              {(!needsAuth || !canAuthorize) && <button disabled={!canSource || status.busy} onClick={() => observe(room.room_id)}><Radio/>检查来源</button>}
              <button className="lc-compact" disabled={!canManage || status.busy} aria-label="编辑房间" title="编辑房间" onClick={() => openForm(room)}><Pencil/></button>
              <button className="lc-compact lc-delete" aria-label="移除房间" title="移除房间" disabled={!canManage || status.busy} onClick={() => {
                if (window.confirm('移除房间会停止轮询，已保存的录像和历史记录会保留。')) mutate({Remove:{room_id:room.room_id}},room.revision);
              }}><Trash2/></button>
            </div>
          </div>
      {authorization?.room === room.room_id && <RecorderDialog title="管理来源授权" onClose={() => setAuthorization(null)}>
        <div className="lc-rec-guide">
          <h4>{title}</h4><p>仅在本次会话使用。请填写你有权录制的 HLS 直链。</p>
          <SourceAuthorizationForm action={authorization.grant ? 'reauthorize' : 'grant'} roomId={room.room_id}
            expectedRevision={authorization.grant?.revision ?? 0} onReceipt={() => {setAuthorization(null); view.retry();}}/>
          {authorization.grant?.state === 'active' && <SourceAuthorizationForm action="revoke" roomId={room.room_id}
            expectedRevision={authorization.grant.revision} onReceipt={() => {setAuthorization(null); view.retry();}}/>}
        </div>
      </RecorderDialog>}
      {observation?.roomId === room.room_id && <div className="lc-observation">
        <p>{observation.state === 'live' ? '已开播 · 实际画质 ' + (observation.actual_quality || '未知') : sourceStateLabel(observation.state) || '当前未开播'}</p>
        {observation.state === 'live' && <>
          {observation.confirmation_required && !confirm && <p role="status">待确认录制场次</p>}
          {observation.confirmation_required && <label><input type="checkbox" checked={confirm}
            onChange={event => setConfirm(event.target.checked)}/>确认这是新的录制场次</label>}
          {!canCapture && <Restricted features={features} name="capture"/>}
          <button className="lc-primary" disabled={!canCapture || status.busy || (observation.confirmation_required && !confirm)} onClick={start}>开始录制</button>
        </>}
      </div>}
      {records.map(record =>
        <div className="lc-recording" key={record.recording_id}>
          <p>{labels[record.state] || record.state} · 分片 {record.next_segment} · 最近写盘 {
            record.last_write_at_ms == null ? '未知' : new Date(record.last_write_at_ms).toLocaleTimeString()}</p>
          {record.error && <p role="alert">{record.error.message}</p>}
          <div className="lc-actions">
          <button disabled={!canCapture} aria-expanded={selected === record.recording_id} onClick={() => setSelected(selected === record.recording_id ? null : record.recording_id)}>
              {selected === record.recording_id ? <ChevronUp/> : <ChevronDown/>}查看录制详情</button>
            <button onClick={() => navigate('library', {recordingId: record.recording_id})}><FolderOpen/>查看录像</button>
            {['recording', 'waiting', 'backoff'].includes(record.state) &&
          <button disabled={!canCapture || status.busy} onClick={() => stop(record, 'pause')}><Pause/>暂停</button>}
            {['recording', 'waiting', 'backoff'].includes(record.state) &&
          <button disabled={!canCapture || status.busy} onClick={() => setFinish(record)}><Square/>结束录制</button>}
          </div>
          {selected === record.recording_id && <>
            <ViewStatus view={detail}/>
            {detail.data && <>
              <p>磁盘状态 {({disk_low: '余量不足', db_no_space: '数据库无法继续写入'})[detail.data.disk_state] || '未知'} ·
                可用空间 {detail.data.disk_free_bytes == null ? '未知' : (detail.data.disk_free_bytes / 1073741824).toFixed(1) + ' GB'}</p>
              <p>实际画质 {detail.data.actual_quality || '未知'}</p>
              {detail.data.route?.length > 0 && <ul aria-label="本场录后路线">
                {detail.data.route.map((step, index) => <li key={step.lane + ':' + index}>
                  {step.lane}{step.rule_version_id && ' · 规则 ' + step.rule_version_id}
                </li>)}
              </ul>}
              {record.state === 'paused' && available(features, 'task_control') &&
                <button disabled={!detail.data.task_id || !Number.isSafeInteger(detail.data.task_revision) || status.busy}
                  onClick={() => run(command => client.retry(command, detail.data.task_id), '录制恢复请求已提交。',
                    {key: 'resume:' + detail.data.task_id, revision: detail.data.task_revision})}>恢复录制</button>}
              {detail.data.gaps.map(gap => <p key={gap.gap_id}>断档 {gap.observed_at_ms}–{gap.end_ms ?? '未知'} ms
                （{gap.time_basis}） · {gap.reason}</p>)}
            </>}
          </>}
        </div>)}
        </article>;
      })}
    </div>}
    {(!canCapture || !canSource) && <Restricted features={features} name={!canCapture ? 'capture' : 'source'}/>}
    {finish && <StopDialog recording={finish}
      canDispatch={canDispatch && finish.route_dispatch_available === true}
      onClose={() => setFinish(null)} onStop={stop}/>}
  </section>;
}
