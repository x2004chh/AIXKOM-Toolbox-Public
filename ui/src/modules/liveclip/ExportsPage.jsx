
import React, {useCallback, useState} from 'react';
import {available} from './client.js';
import {useView} from './session.js';
import {ActionStatus, Restricted, usePage, ViewStatus} from './Workspace.jsx';
import MediaTimeline from './MediaTimeline.jsx';
import TaskHistory, {kindLabels} from './TaskHistory.jsx';

const taskLabels = {
  queued: '排队中', running: '执行中', stopping: '停止中', recovering: '恢复中',
  paused: '已暂停', succeeded: '已完成', failed: '失败', cancelled: '已取消',
  published: '已发布', pending: '等待处理', verified: '已校验',
};
const states = ['queued', 'running', 'stopping', 'recovering', 'paused', 'succeeded', 'failed', 'cancelled'];
const cancellable = new Set(['queued', 'running', 'recovering', 'paused']);
const retryable = new Set(['paused', 'failed']);

export default function ExportsPage(props) {
  const {client, features, query, snapshot, selection} = props;
  const canExport = available(features, 'export');
  const canReadExports = canExport || available(features, 'export_read');
  const chooser = available(features, 'choose_export_directory');
  const canTasks = available(features, 'tasks');
  const hasHistory = canTasks && available(features, 'task_history');
  const load = useCallback(() => client.exports(), [client]);
  const {view, status, run} = usePage(props, load, canReadExports);
  const [filter, setFilter] = useState('');
  const [after, setAfter] = useState(null);
  const [detailId, setDetailId] = useState(null);
  const [preview, setPreview] = useState(null);
  const [planned, setPlanned] = useState([]);
  const [result, setResult] = useState([]);
  const approvedId = selection.approvedReviewId;
  const approvedRevision = selection.approvedRevision;
  const loadTasks = useCallback(() => client.tasks({state: filter || null, limit: 50}, after), [client, filter, after]);
  const history = useView(loadTasks, {...query, enabled: query.enabled && canTasks && !hasHistory});
  const loadDetail = useCallback(() => client.exportReceipt(detailId), [client, detailId]);
  const detail = useView(loadDetail, {...query, enabled: query.enabled && Boolean(detailId) && canReadExports});
  const loadApproved = useCallback(() => client.approvedPlan(approvedId, approvedRevision), [client, approvedId, approvedRevision]);
  const approval = useView(loadApproved, {...query, enabled: query.enabled && Boolean(approvedId) && canExport});
  const tasks = canTasks ? history.data?.items || [] : snapshot.active_tasks.filter(row => !filter || row.state === filter);
  const rows = view.data || [];

  async function selectDestination(plan) {
    const destination = await run(() => client.chooseExportDirectory());
    if (!destination) return;
    const item = {review_id: plan.review_id, review_revision: plan.review_revision, destination_key: destination.destination_key};
    if (planned.some(row => row.destination_key === item.destination_key)) return;
    setPlanned(list => [...list, {...item, display_path: destination.display_path, request_id: globalThis.crypto.randomUUID()}]);
  }

  async function submitBatch() {
    const finished = await run(async () => {
      const receipts = [];
      for (const row of planned) {
        const {review_id, review_revision, destination_key, request_id, display_path} = row;
        try {
          const receipt = await client.submitExport({request_id, expected_revision: review_revision},
            {review_id, review_revision, destination_key});
          receipts.push({request_id, display_path, receipt});
        } catch (error) {
          receipts.push({request_id, display_path, error: error.message});
        }
      }
      return receipts;
    });
    if (finished) {
      const completed = new Set(finished.filter(row => row.receipt).map(row => row.request_id));
      setResult(finished);
      setPlanned(list => list.filter(row => !completed.has(row.request_id)));
    }
  }

  function control(task, retry) {
    const action = retry ? client.retry : client.cancel;
    run(command => action(command, task.task_id),
      retry ? '重试已提交。' : '取消请求已提交。',
      {key: (retry ? 'retry:' : 'cancel:') + task.task_id, revision: task.revision});
  }

  return <section>
    <h2>导出与任务</h2>
    <ActionStatus status={status}/>
    {hasHistory && !approvedId && <TaskHistory {...props}/>}
    <Restricted features={features} name="export">
      {approvedId && <ViewStatus view={approval}/>}
      <div className="lc-card">
        <h3>待提交计划</h3>
        {approval.data ? <p>批准修订 {approval.data.review_revision} · {approval.data.plan_sha256}</p> :
          <p>可以从审片页将已批准计划加入导出批次。</p>}
        <button disabled={!chooser || !approval.data || status.busy}
          onClick={() => selectDestination(approval.data)}>选择导出目录</button>
        <Restricted features={features} name="choose_export_directory"/>
        <ul>{planned.map(row => <li className="lc-fields" key={row.request_id}>
          {row.display_path} · 审核 {row.review_id} · 修订 {row.review_revision}
          <button disabled={status.busy} onClick={() => setPlanned(list => list.filter(item => item.request_id !== row.request_id))}>移出批次</button>
        </li>)}</ul>
        <button className="lc-primary" disabled={!planned.length || status.busy} onClick={submitBatch}>提交导出</button>
        {result.map(row => <p key={row.request_id} role={row.error ? 'alert' : 'status'}>
          {row.display_path} · {row.error || '已加入导出队列'}
        </p>)}
      </div>
    </Restricted>
    {hasHistory && approvedId && <TaskHistory {...props}/>}
    {!hasHistory && <>
    <h3>任务队列</h3>
    <label>任务状态 <select value={filter} onChange={event => {setFilter(event.target.value); setAfter(null);}}>
      <option value="">全部状态</option>{states.map(state => <option key={state} value={state}>{taskLabels[state]}</option>)}
    </select></label>
    <Restricted features={features} name="tasks">
      <ViewStatus view={history} empty={!tasks.length && '没有匹配的任务。'}/>
      <div className="lc-actions">
        <button disabled={!after} onClick={() => setAfter(null)}>返回任务首页</button>
        <button disabled={!history.data?.next_after} onClick={() => setAfter(history.data.next_after)}>下一页任务</button>
      </div>
    </Restricted>
    {!canTasks && <p>仅显示当前活动快照中的任务。</p>}
    <Restricted features={features} name="task_control"/>
    <ul>{tasks.map(task => <li className="lc-card" key={task.task_id}>
      <p>{kindLabels[task.kind] || '任务'} · {taskLabels[task.state] || '等待处理'}
        {task.cancel_requested && ' · 正在等待安全取消'}</p>
      {task.recovery_blocked && <p role="status">恢复暂缓（{task.recovery_blocked}）</p>}
      {task.error && <p role="alert">{task.error.message || task.error.code}</p>}
      {available(features, 'task_control') && task.kind !== 'recording' && <div className="lc-actions">
        {cancellable.has(task.state) && <button disabled={status.busy || task.cancel_requested}
          onClick={() => control(task, false)}>取消任务</button>}
        {retryable.has(task.state) && task.kind !== 'export' && <button disabled={status.busy}
          onClick={() => control(task, true)}>重试任务</button>}
        {retryable.has(task.state) && task.kind === 'export' && <span>如需重做，请为批准计划选择新目录。</span>}
      </div>}
    </li>)}</ul>
    </>}
    <h3>导出回执</h3>
    {!canReadExports && <p className="lc-muted">导出回执能力受限。</p>}
    <ViewStatus view={view} empty={canReadExports && !rows.length && '暂无导出回执。'}/>
    {rows.map(row => <div key={row.export_id} className="lc-card">
      <p>{row.export_id} · {taskLabels[row.state] || row.state} · 审核修订 {row.review_revision}</p>
      <button onClick={() => {setDetailId(row.task_id); setPreview(null);}}>查看回执 {row.export_id}</button>
    </div>)}
    {detailId && <ViewStatus view={detail}/>}
    {detail.data && <article className="lc-card">
      <h3>逐项回执</h3>
      <p>{detail.data.display_path || detail.data.destination_key} · {taskLabels[detail.data.state] || detail.data.state}</p>
      <p>审核 {detail.data.review_id} · 修订 {detail.data.review_revision} · 计划哈希 {detail.data.plan_sha256}</p>
      <Restricted features={features} name="open_export_directory">
        <button disabled={detail.data.state !== 'published' || status.busy}
          onClick={() => run(() => client.openExportDirectory(detail.data.export_id), '已请求打开导出目录。')}>打开导出目录</button>
      </Restricted>
      {!detail.data.items.length && <p>暂未返回文件项。</p>}
      <ul>{detail.data.items.map(item => <li key={item.item_no}>
        <p>{item.relative_path} · {taskLabels[item.state] || item.state} · {item.file_bytes ?? '未知'} 字节</p>
        {item.sha256 && <p>SHA-256 {item.sha256}</p>}
        {item.verification && <details><summary>校验信息</summary><p>{JSON.stringify(item.verification)}</p></details>}
        {item.error && <p role="alert">{item.error.message || item.error.code}</p>}
        {detail.data.state === 'published' && ['published', 'verified'].includes(item.state) && item.kind === 'video' &&
          <Restricted features={features} name="preview_media">
            <button onClick={() => setPreview({export_id: detail.data.export_id, item_no: item.item_no})}>回看成片</button>
          </Restricted>}
      </li>)}</ul>
      {preview?.export_id === detail.data.export_id &&
        <MediaTimeline key={preview.export_id + ':' + preview.item_no}
          active={query.enabled} client={client} features={features} target={preview}/>}
    </article>}
  </section>;
}
