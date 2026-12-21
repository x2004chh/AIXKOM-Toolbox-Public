
import React, {useCallback, useMemo, useState} from 'react';
import {available} from './client.js';
import {useMedia, useView} from './session.js';
import {ActionStatus, Restricted, usePage, ViewStatus} from './Workspace.jsx';
import MediaTimeline, {timeLabel} from './MediaTimeline.jsx';
import TranscriptList from './TranscriptList.jsx';

const orderSegments = (a, b) => a.time.start_ms - b.time.start_ms || a.segment_id.localeCompare(b.segment_id);
const speechMode = {cuda:'显卡转写', cpu:'CPU 转写', mixed:'显卡与 CPU 转写'};
const trackLabel = {asr:'自动转写', srt:'导入字幕', manual:'手动修订'};
const taskProblem = {
  asr_range_unproven:'这段音频无法与画面对齐，请检查原片，或导入对应的 SRT 字幕。',
  liveclip_speech_command_timeout:'转写超时，已保存的字幕不会丢失。点击「继续转写」接着处理。',
  liveclip_speech_worker_failed:'转写工具已中断，可从上次保存的位置继续转写。',
};

export default function TranscriptPage(props) {
  const {client, features, selection, query, setSelection, navigate} = props;
  const mediaId = selection.mediaId;
  const load = useCallback(() => client.transcripts(mediaId), [client, mediaId]);
  const {view, status, run} = usePage(props, load, Boolean(mediaId));
  const media = useMedia(client, mediaId, query);
  const canSpeech = available(features, 'speech');
  const canDiagnostics = available(features, 'diagnostics');
  const loadModels = useCallback(() => client.diagnostics(), [client]);
  const models = useView(loadModels, {...query, enabled: query.enabled && canSpeech && canDiagnostics});
  const [model, setModel] = useState('');
  const [language, setLanguage] = useState('zh');
  const [srt, setSrt] = useState('');
  const [seek, setSeek] = useState(null);
  const [clock, setClock] = useState(0);
  const [edit, setEdit] = useState(null);
  const [error, setError] = useState('');
  const taskId = media.data?.active_speech_task_id || selection.speechTaskId;
  const loadTask = useCallback(() => client.task(taskId), [client, taskId]);
  const task = useView(loadTask, {...query, enabled: query.enabled && Boolean(taskId)});
  const taskRow = task.data;
  const checkpoint = taskRow?.checkpoint?.position;
  const rows = (view.data || []).filter(row => row.state !== 'pending' ||
    row.transcript_id === checkpoint?.transcript_id || row.transcript_id === selection.transcriptId);
  const track = rows.find(row => row.transcript_id === selection.transcriptId) ||
    rows.find(row => row.transcript_id === checkpoint?.transcript_id) ||
    rows.filter(row => row.state === 'complete').at(-1) || rows.at(-1);
  const base = track?.base_transcript_id || track?.transcript_id;
  const latest = rows.filter(row => (row.base_transcript_id || row.transcript_id) === base).at(-1);
  const segments = useMemo(() => Array.isArray(track?.segments) ? [...track.segments].sort(orderSegments) : [], [track?.segments]);
  const active = Boolean(media.data?.active_speech_task_id) || ['queued', 'running', 'recovering', 'paused','stopping'].includes(taskRow?.state);
  const stateLabel = {queued:'排队中', running:'转写中', recovering:'恢复中', paused:'已暂停',
    failed:'未完成', succeeded:'已完成', cancelled:'已取消', stopping:'正在停止'}[taskRow?.state] || '正在读取';
  const canEdit = available(features, 'subtitle_edit') && track?.state === 'complete' && track === latest;
  const selectedEdit = edit?.transcriptId === track?.transcript_id && edit;

  async function transcribe(force) {
    const input = {media_id: mediaId, model_id: model || null, language: language || null, force};
    const receipt = await run(command => client.submit({
      request_id: command.request_id, kind: 'transcribe', input_version: 1, input, max_attempts: 3,
    }), '转写已入队。', {key: JSON.stringify(input)});
    if (receipt) setSelection({speechTaskId: receipt.task_id});
  }

  async function importSubtitle(event) {
    event.preventDefault();
    const result = await run(command => client.importSrt(command, mediaId, srt), 'SRT 已导入。',
      {key: JSON.stringify([mediaId, srt])});
    if (result) {
      setSrt('');
      setSelection({transcriptId: result.transcript_id});
    }
  }

  function jump(ms, segmentId) {
    setClock(ms);
    setSeek(value => ({mediaId, ms, revision: (value?.revision || 0) + 1, segmentId}));
  }

  async function save(event) {
    event.preventDefault();
    const start = Number(edit.start);
    const end = Number(edit.end);
    if (!edit.text.trim() || edit.start === '' || edit.end === '' ||
        !Number.isSafeInteger(start) || !Number.isSafeInteger(end) || start < 0 ||
        end <= start || (media.data?.duration_ms != null && end > media.data.duration_ms)) {
      setError('请填写字幕内容和起止时间。结束时间要晚于开始时间，且不能超过录像时长。');
      return;
    }
    setError('');
    const updated = segments.map(row => row.segment_id === edit.segmentId ? {
      ...row, text: edit.text, time: {start_ms: start, end_ms: end},
    } : row).sort(orderSegments);
    const result = await run(command => client.editTranscript(command, base, updated), '字幕修订已保存。',
      {key: JSON.stringify([base, updated]), revision: edit.revision});
    if (result) {
      setEdit(null);
      setSelection({transcriptId: result.transcript_id});
    }
  }

  return <section>
    <h2>转写与字幕</h2>
    {!mediaId && <p>请先在「录像与项目」中选择已导入的录像。 <button onClick={() => navigate('library')}>查看录像</button></p>}
    {mediaId && <>
      <p><strong>{media.data?.display_name || (media.data?.recording_id ? '直播录像' : '当前录像')}</strong>
        {media.data?.duration_ms > 0 && ' · ' + timeLabel(media.data.duration_ms).split('.')[0]}
        {media.data?.resolution && ' · ' + media.data.resolution}
        {speechMode[track?.backend] && ' · ' + speechMode[track.backend]}</p>
      {track?.audio_gaps?.map(([a,b]) => <p className="lc-cut-low" key={a}>
        {timeLabel(a)} – {timeLabel(b)} 缺音，这段不会生成字幕。</p>)}
      <ViewStatus view={media} empty={media.data === null && '该素材已失联，请返回录像与项目。'}/>
      <ViewStatus view={view} empty={!rows.length && !active && '这份素材还没有字幕。'}/>
      <ActionStatus status={status}/>
      <Restricted features={features} name="speech">
        <ViewStatus view={models}/>
        <div className="lc-fields">
          <label>转写模型 <select value={model} onChange={event => setModel(event.target.value)}>
            <option value="">本机自动选择</option>
            {models.data?.models?.filter(item => item.available).map(item =>
              <option key={item.id} value={item.id}>{item.name}</option>)}
          </select></label>
          <label>语言 <select value={language} onChange={event => setLanguage(event.target.value)}>
            <option value="zh">普通话</option><option value="">自动识别</option>
          </select></label>
          <button className="lc-primary" disabled={!media.data?.sealed || status.busy || active} onClick={() => transcribe(false)}>开始转写</button>
          <button disabled={!media.data?.sealed || status.busy || active || !rows.length} onClick={() => transcribe(true)}>强制重跑</button>
        </div>
      </Restricted>
      {taskId && <ViewStatus view={task}/>}
      {taskRow && <div className="lc-card">
        <p role="status">{stateLabel}{checkpoint?.completed_windows != null &&
          ` · 已完成 ${checkpoint.completed_windows} / ${checkpoint.total_windows} 段`}</p>
        {active && checkpoint?.total_windows > 1 && <>
          <progress aria-label="转写进度" value={checkpoint.completed_windows} max={checkpoint.total_windows}/>
          <p>每转写约 10 分钟的录像就保存一次，可以切换页面或最小化窗口。</p>
        </>}
        {taskRow.error && <p role="alert">{taskProblem[taskRow.error.message] ||
          (/[\u4e00-\u9fff]/.test(taskRow.error.message) ? taskRow.error.message : '转写未完成，请检查录音和可用空间，或导入字幕后继续。')}</p>}
        {available(features, 'task_control') && <div className="lc-actions">
          {active &&
            <button disabled={status.busy || taskRow.cancel_requested} onClick={() =>
              run(command => client.cancel(command, taskId), '取消请求已提交。', {key: 'cancel:' + taskId, revision: taskRow.revision})}>取消转写</button>}
          {['paused', 'failed'].includes(taskRow.state) &&
            <button disabled={status.busy} onClick={() =>
              run(command => client.retry(command, taskId), '已提交继续转写请求。', {key: 'retry:' + taskId, revision: taskRow.revision})}>继续转写</button>}
        </div>}
      </div>}
      <Restricted features={features} name="subtitle_import">
        <form className="lc-card" onSubmit={importSubtitle}>
          <label>选择 SRT 文件 <input type="file" accept=".srt" onChange={async event => {
            const file = event.target.files[0];
            if (file) {
              try {setSrt(await file.text()); setError('');} catch {setError('无法读取 SRT 文件。');}
            }
          }}/></label>
          <label>SRT 内容 <textarea value={srt} onChange={event => setSrt(event.target.value)}/></label>
          <button className="lc-primary" disabled={!srt.trim() || status.busy || !media.data?.sealed}>导入 SRT</button>
        </form>
      </Restricted>
      {rows.length > 0 && <label>字幕版本 <select value={track.transcript_id} onChange={event => {
        setEdit(null);
        setSelection({transcriptId: event.target.value});
      }}>{rows.map((row,index) => <option key={row.transcript_id} value={row.transcript_id}>
        {index + 1}. {trackLabel[row.source] || '本地字幕'} · {row.state === 'pending' ? '处理中' : '第 ' + (row.revision + 1) + ' 版'}
      </option>)}</select></label>}
      {track?.state === 'skipped' && <p role="status">无音轨，转写已跳过。可导入 SRT。</p>}
      {media.data && <MediaTimeline key={mediaId} active={query.enabled} client={client} features={features}
        target={media.data.sealed ? {media_id: mediaId} : null} duration={media.data.duration_ms || 0}
        position={seek?.mediaId === mediaId ? seek : null} onPosition={setClock}/>}
      {segments.length > 0 && <>
        <TranscriptList key={track.transcript_id} segments={segments} clock={clock}
          target={seek?.mediaId === mediaId ? seek : null}
          onSeek={row => jump(row.time.start_ms, row.segment_id)}
          onEdit={row => setEdit({transcriptId: track.transcript_id, revision: track.revision, segmentId: row.segment_id,
            text: row.text, start: row.time.start_ms, end: row.time.end_ms})}/>
        <button onClick={() => navigate('review', {transcriptId: track.transcript_id, transcriptRevision: track.revision})}>前往规则与审片</button>
      </>}
      {selectedEdit && <form className="lc-card lc-stack" onSubmit={save}>
        <label>字幕全文 <textarea readOnly={!canEdit} value={edit.text} onChange={event => setEdit({...edit, text: event.target.value})}/></label>
        <div className="lc-fields">
          <label>起始毫秒 <input readOnly={!canEdit} type="number" value={edit.start} onChange={event => setEdit({...edit, start: event.target.value})}/></label>
          <label>结束毫秒 <input readOnly={!canEdit} type="number" value={edit.end} onChange={event => setEdit({...edit, end: event.target.value})}/></label>
          <button className="lc-primary" disabled={!canEdit || status.busy} type="submit">保存字幕修订</button>
          <button type="button" onClick={() => setEdit(null)}>关闭全文</button>
        </div>
        <Restricted features={features} name="subtitle_edit"/>
        {track !== latest && <p>请选择最新修订后编辑。</p>}
      </form>}
      {error && <p role="alert">{error}</p>}
    </>}
  </section>;
}
