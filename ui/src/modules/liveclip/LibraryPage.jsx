
import {useRecords} from '../../Records.jsx';
import React, {useCallback, useState} from 'react';
import {available} from './client.js';
import {useView} from './session.js';
import {ActionStatus, Restricted, usePage, ViewStatus} from './Workspace.jsx';
import LibraryDrop from './LibraryDrop.jsx';
import QuickCut, {useQuickCut} from './QuickCut.jsx';
import MediaTimeline, {timeLabel} from './MediaTimeline.jsx';

const limit = 50;

export default function LibraryPage(props) {
  const {client, query, selection, setSelection, navigate, features} = props;
  const [filter, setFilter] = useState('all');
  const [name, setName] = useState('');
  const [importSelection, setImportSelection] = useState(null);
  const [importTaskId, setImportTaskId] = useState(null);
  const loadImport = useCallback(() => client.localImportProgress(importTaskId), [client, importTaskId]);
  const importProgress = useView(loadImport, {...query,
    enabled: query.enabled && Boolean(importTaskId) && available(features, 'local_import_progress')});
  const [rebindIntent, setRebindIntent] = useState(null);
  const [manual, setChecked] = useState([]);
  const [fresh,setFresh] = useState(null);
  const [page, setPage] = useState({version: -1, ids: []});
  const ids = page.version === query.version ? page.ids : [];
  const after = ids.at(-1) ?? null;
  const load = useCallback(async () => {
    const [media, projects] = await Promise.all([client.media(limit, after), client.projects()]);
    return {media, projects};
  }, [client, after]);
  const {view, status, run} = usePage(props, load);
  const projectId = selection.projectId;
  const loadProject = useCallback(() => client.openProject(projectId), [client, projectId]);
  const project = useView(loadProject, {...query, enabled: query.enabled && Boolean(projectId)});
  const canWork = available(features, 'project_work');
  const loadWork = useCallback(() => client.projectWork(projectId), [client, projectId]);
  const work = useView(loadWork, {...query, enabled: query.enabled && Boolean(projectId) && canWork});
  const media = view.data?.media || [];
  const shown = media.filter(row => (!selection.recordingId || row.recording_id === selection.recordingId) &&
    (filter === 'all' || row.sealed === (filter === 'sealed')));
  const canCut = available(features, 'quick_cut');
  const quick = useQuickCut(canCut && query.enabled, selection, media, fresh);
  const checked = canCut ? quick.checked : manual;
  const records=useRecords();
  const active = records.removed["media:"+selection.mediaId] || quick.data?.imports.some(row=>row.removed && row.media_id && row.media_id===selection.mediaId) ? null :
    media.find(row => row.media_id === selection.mediaId && row.sealed) ||
    quick.data?.imports.find(row => row.media_id && row.media_id === selection.mediaId);
  const canImport = available(features, 'local_import') && available(features, 'choose_local_media');
  const canRebind = available(features, 'external_media_resolver') && available(features, 'choose_rebind_file');

  async function importMedia() {
    const picked = importSelection || await run(() => client.chooseLocalMedia());
    if (!picked?.length) return;
    setImportSelection(picked);
    const receipt = await run(command => client.submit({
      request_id: command.request_id, kind: 'import', input_version: 1,
      input: {media_refs: picked.map(row => row.media_ref)}, max_attempts: 1,
    }), canCut ? '' : '正在导入录像，检查完成后即可剪辑。', {key: JSON.stringify(picked.map(row => row.media_ref))});
    if (receipt) {
      setImportTaskId(receipt.task_id);
      setFresh([receipt.task_id]);
      if (selection.recordingId) setSelection({recordingId:null});
      setImportSelection(null);
    }
  }

  async function create(event) {
    event.preventDefault();
    const result = await run(command => client.createProject(command, name.trim(), checked),
      '项目已保存。', {key: JSON.stringify([name.trim(), checked])});
    if (result) {
      setName('');
      setChecked([]);
      quick.select([]);
      setSelection({projectId: result.project_id});
    }
  }

  async function rebind(row) {
    const revision = project.data?.revision;
    const target = JSON.stringify([projectId, row.media_id, row.sha256, revision]);
    const picked = rebindIntent?.target === target ? rebindIntent.picked :
      await run(() => client.chooseRebindFile());
    if (!picked) return;
    setRebindIntent({target, picked});
    const binding = {
      project_id: projectId, media_id: row.media_id, readonly_ref: picked.readonly_ref, sha256: row.sha256,
    };
    const result = await run(command => client.rebindProjectMedia(command, binding), '素材已重新定位。',
      {key: JSON.stringify(binding), revision});
    if (result) { setRebindIntent(null); project.retry(); }
  }

  const drop = <LibraryDrop query={query} enabled={canImport} busy={status.busy} pending={Boolean(importSelection)} imports={quick.data?.imports}
      onPick={importMedia} reset={() => setImportSelection(null)} client={client} features={features} navigate={navigate}
      onSubmitted={imports => {
        setFresh(imports.map(row=>row.task_id));
        setImportTaskId(null);
        setFilter('all');
        setPage({version:-1, ids:[]});
        if (selection.recordingId) setSelection({recordingId:null});
        view.retry();
        props.refresh();
      }}/>;
  return <section>
    <h2>录像与项目</h2>
    {!canCut && drop}
    <ViewStatus view={view} empty={!canCut && !shown.length && '当前没有匹配的录像。'}/>
    <ActionStatus status={status}/>
    {rebindIntent && <button disabled={status.busy} onClick={() => setRebindIntent(null)}>更换重绑文件</button>}
    {canCut && <QuickCut quick={quick} active={query.enabled} navigate={navigate} setSelection={setSelection}
      recordingId={selection.recordingId} fresh={fresh} client={client} refresh={props.refresh} onPick={importMedia}>{drop}</QuickCut>}
    {!canCut && <>
    <div className="lc-fields">
      <label>录像状态 <select value={filter} onChange={event => setFilter(event.target.value)}>
        <option value="all">全部历史</option><option value="sealed">可剪辑</option><option value="partial">待修复</option>
      </select></label>
      {selection.recordingId && <button onClick={() => setSelection({recordingId: null})}>清除场次筛选</button>}
      {!canImport && <Restricted features={features} name={available(features, 'local_import') ? 'choose_local_media' : 'local_import'}/>}
    </div>
    {importTaskId && available(features, 'local_import_progress') && <section aria-label="本地素材导入进度">
      <ViewStatus view={importProgress}/>
      {importProgress.data && <>
        <p role="status">已导入 {importProgress.data.media_ids.length} / {importProgress.data.total}</p>
      </>}
    </section>}
    <ul>{shown.map((row,i) => <li className="lc-fields" key={row.media_id}>
      <label><input type="checkbox" disabled={!row.sealed} checked={checked.includes(row.media_id)}
        onChange={event => setChecked(event.target.checked ? [...checked, row.media_id] : checked.filter(id => id !== row.media_id))}/>
        {row.display_name || '录像 ' + (i+1)}</label>
      <span>{row.sealed ? '可剪辑' : '待修复'} · {timeLabel(row.duration_ms)}</span>
      <button disabled={!row.sealed} onClick={() => setSelection({mediaId: row.media_id})}>选中录像</button>
      <button disabled={!row.sealed} onClick={() => navigate('transcript', {mediaId: row.media_id, transcriptId: null, speechTaskId: null, rulesTaskId: null, reviewId: null})}>前往转写</button>
    </li>)}</ul>
    </>}
    {(!canCut || ids.length > 0 || media.length >= limit) &&
    <div className="lc-actions">
      <button disabled={!ids.length} onClick={() => setPage({version: query.version, ids: ids.slice(0, -1)})}>上一页</button>
      <button disabled={media.length < limit} onClick={() => setPage({version: query.version, ids: [...ids, media.at(-1).media_id]})}>下一页</button>
    </div>}
    {active && <MediaTimeline key={active.media_id} active={query.enabled} client={client} features={features}
      target={{media_id: active.media_id}} duration={active.duration_ms || 0}/>}
    <h3>项目</h3>
    <form className="lc-fields" onSubmit={create}>
      <label>项目名称 <input required value={name} onChange={event => setName(event.target.value)}/></label>
      <button className="lc-primary" disabled={!checked.length || (canCut && checked.length !== quick.picked.length) || !name.trim() || status.busy || !available(features, 'project_management')}>保存为项目</button>
      {canCut && checked.length !== quick.picked.length && <small>等所选录像全部导入后，可另存为项目。</small>}
    </form>
    <Restricted features={features} name="project_management"/>
    {!view.loading && !view.data?.projects.length && <p>还没有项目。</p>}
    <ul>{view.data?.projects.map(row => <li key={row.project_id}>
      <button onClick={() => setSelection({projectId: row.project_id})}>打开项目 {row.display_name}</button>
    </li>)}</ul>
    {projectId && <ViewStatus view={project}/>}
    {project.data && <div className="lc-card">
      <h3>{project.data.display_name}</h3>
      <ul>{project.data.media.map((row,i) => <li key={row.media_id} className="lc-fields">{quick.names.get(row.media_id) || '录像 ' + (i+1)}
        {row.linked ? <button onClick={() => navigate('transcript', {mediaId: row.media_id, transcriptId: null, speechTaskId: null, rulesTaskId: null, reviewId: null})}>前往转写</button> :
          <button disabled={!canRebind || !row.sha256 || status.busy} onClick={() => rebind(row)}>重新定位失联素材</button>}
      </li>)}</ul>
      {project.data.media.some(row => !row.linked) && !canRebind &&
        <Restricted features={features} name={available(features, 'external_media_resolver') ? 'choose_rebind_file' : 'external_media_resolver'}/>}
      <Restricted features={features} name="project_work">
        <ViewStatus view={work} empty={!work.data?.items?.length && '这个项目暂无已保存的工作记录。'}/>
        {work.data?.items?.map(row => <p key={row.review_id || row.rules_task_id || row.transcript_id}>
          {quick.names.get(row.media_id) || '项目录像'} <button onClick={() => navigate('review', {
            mediaId: row.media_id, transcriptId: row.transcript_id, transcriptRevision: row.transcript_revision,
            rulesTaskId: row.rules_task_id, reviewId: row.review_id, speechTaskId: null,
          })}>恢复审片</button>
        </p>)}
      </Restricted>
    </div>}
  </section>;
}
