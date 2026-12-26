
import React, {useCallback, useMemo, useState} from 'react';
import {CandidateReasons, SelectionPanel} from './AiPanel.jsx';
import {available} from './client.js';
import {useMedia, useView} from './session.js';
import {ActionStatus, Restricted, usePage, ViewStatus} from './Workspace.jsx';
import MediaTimeline, {timeLabel} from './MediaTimeline.jsx';

function parsePlan(rows, duration) {
  return rows.map(row => {
    const start = Number(row.start);
    const end = Number(row.end);
    if (row.start === '' || row.end === '' || !Number.isSafeInteger(start) || !Number.isSafeInteger(end) ||
        start < 0 || end <= start || (duration != null && end > duration)) {
      throw new Error('请核对每段的起止毫秒与媒体范围。');
    }
    return {media_id: row.mediaId, media_sha256: row.sha256, source: {start_ms: start, end_ms: end}};
  });
}

function editingRows(details) {
  return details?.plan?.segments?.map((segment, index) => ({
    id: String(index), mediaId: segment.media_id, sha256: segment.media_sha256,
    start: segment.source.start_ms, end: segment.source.end_ms,
  })) || [];
}

export default function ReviewPage(props) {
  const {client, features, query, selection, navigate, setSelection} = props;
  const load = useCallback(() => client.ruleVersions(null), [client]);
  const rulesReadable = available(features, 'rules') || available(features, 'rules_read');
  const {view, status, run} = usePage(props, load, rulesReadable);
  const mediaId = selection.mediaId;
  const media = useMedia(client, mediaId, query);
  const taskId = selection.rulesTaskId;
  const transcriptId = selection.transcriptId;
  const reviewId = selection.reviewId;
  const loadReport = useCallback(() => client.rulesReport(taskId), [client, taskId]);
  const report = useView(loadReport, {...query, enabled: query.enabled && rulesReadable && Boolean(taskId)});
  const evidenceTranscriptId = report.data?.transcript_revision_id;
  const loadEvidence = useCallback(async () => {
    const tracks = await client.transcripts(mediaId);
    return tracks.find(track => track.transcript_id === evidenceTranscriptId)?.segments || [];
  }, [client, mediaId, evidenceTranscriptId]);
  const evidence = useView(loadEvidence, {...query, enabled: query.enabled && Boolean(mediaId && evidenceTranscriptId)});
  const textBySegment = useMemo(() => new Map((evidence.data || []).map(row => [row.segment_id, row])), [evidence.data]);
  const loadRulesTask = useCallback(() => client.task(taskId), [client, taskId]);
  const rulesTask = useView(loadRulesTask, {...query, enabled: query.enabled && rulesReadable && Boolean(taskId)});
  const loadState = useCallback(() => client.reviewState(reviewId), [client, reviewId]);
  const review = useView(loadState, {...query, enabled: query.enabled && Boolean(reviewId) && available(features, 'review')});
  const loadDetails = useCallback(() => client.reviewDetails(reviewId), [client, reviewId]);
  const details = useView(loadDetails, {...query, enabled: query.enabled && Boolean(reviewId) && available(features, 'review_details')});
  const approvedRevision = review.data?.state === 'approved' ? review.data.revision : null;
  const loadApproved = useCallback(() => client.approvedPlan(reviewId, approvedRevision), [client, reviewId, approvedRevision]);
  const approved = useView(loadApproved, {...query, enabled: query.enabled && approvedRevision != null});
  const [packName, setPackName] = useState('');
  const [rulesText, setRulesText] = useState('');
  const [versionId, setVersionId] = useState('');
  const [compareId, setCompareId] = useState('');
  const [error, setError] = useState('');
  const [seek, setSeek] = useState(null);
  const [candidateEdit, setCandidateEdit] = useState(null);
  const [draftEdit, setDraftEdit] = useState(null);
  const [reason, setReason] = useState('');
  const [undo, setUndo] = useState('');
  const [diagnosticPage, setDiagnosticPage] = useState({taskId: null, offset: 0});
  const diagnosticOffset = diagnosticPage.taskId === taskId ? diagnosticPage.offset : 0;
  const versions = view.data || [];
  const selectedVersion = versions.find(row => row.rule_version_id === versionId) || versions[0];
  const compare = versions.find(row => row.rule_version_id === compareId);
  const currentPackVersion = versions.find(row => row.pack_id === selectedVersion?.pack_id);
  const candidates = report.data?.candidates || [];
  const generating = ['queued', 'running', 'recovering', 'stopping'].includes(rulesTask.data?.state);
  const currentRules = selectedVersion?.canonical_rules;
  const edits = candidateEdit && candidateEdit.taskId === taskId ? candidateEdit.rows : {};
  const reviewRows = useMemo(() => editingRows(details.data), [details.data]);
  const draft = draftEdit?.reviewId === reviewId ? draftEdit : null;
  const planRows = draft?.rows || reviewRows;
  const canReview = available(features, 'review');
  const canRules = available(features, 'rules');
  const canDetails = available(features, 'review_details') && details.data?.revision === review.data?.revision &&
    details.data?.review_id === reviewId;
  const reviewRevision = review.data?.revision;
  const canMutateReview = canReview && canDetails && reviewRevision != null && !status.busy;
  const retained = candidates.flatMap((row, index) => edits[index]?.keep ? [{...row, ...edits[index]}] : []);
  const planSettings = details.data?.plan?.settings || {};
  const duration = media.data?.duration_ms;
  const selectedSettings = draft?.settings || planSettings;
  const historicalAspect = selectedSettings.aspect && !['original', '9:16'].includes(selectedSettings.aspect);
  const historicalSubtitle = selectedSettings.subtitles && selectedSettings.subtitles !== 'srt';

  async function saveRule(kind) {
    let change;
    setError('');
    if (kind === 'Restore') {
      change = {Restore: {pack_id: selectedVersion.pack_id, rule_version_id: selectedVersion.rule_version_id}};
    } else {
      let rules;
      try {
        rules = JSON.parse(rulesText);
        if (!rules || typeof rules !== 'object' || Array.isArray(rules)) throw new Error();
      } catch {
        setError('规则必须是有效的 JSON 对象。');
        return;
      }
      if (kind !== 'NewVersion' && !packName.trim()) {
        setError('请输入规则包名称。');
        return;
      }
      if (kind === 'NewVersion') change = {NewVersion: {pack_id: selectedVersion.pack_id, rules}};
      else if (kind === 'Import') change = {Import: {display_name: packName.trim(), rules, source: 'local'}};
      else change = {Create: {display_name: packName.trim(), rules}};
    }
    const revision = kind === 'Restore' || kind === 'NewVersion' ? currentPackVersion.version : 0;
    const result = await run(command => client.writeRuleVersion(command, change), '规则版本已保存。',
      {key: JSON.stringify(change), revision});
    if (result) setVersionId(result.rule_version_id);
  }

  async function generate(analysis) {
    setError('');
    const input = {media_id: mediaId, transcript_id: transcriptId, transcript_revision: selection.transcriptRevision,
      rule_version_id: selectedVersion.rule_version_id, ...analysis};
    const receipt = await run(command => client.submit({
      request_id: command.request_id, kind: 'rules', input_version: 1, input, max_attempts: 3,
    }), analysis.ai_mode ? 'AI 选段任务已入队。' : '规则任务已入队。', {key: JSON.stringify(input)});
    if (receipt) setSelection({rulesTaskId: receipt.task_id, reviewId: null});
  }

  function changeCandidate(index, patch) {
    const row = candidates[index];
    setCandidateEdit({taskId, rows: {...edits, [index]: {
      start: row.time.start_ms, end: row.time.end_ms, ...edits[index], ...patch,
    }}});
  }

  function showEvidence(ms, endMs) {
    setSeek(current => ({mediaId, ms, endMs, revision: (current?.revision || 0) + 1}));
  }

  async function createDraft() {
    let segments;
    setError('');
    try {
      segments = parsePlan(retained.map(row => ({...row, mediaId, sha256: media.data.sha256})), duration);
    } catch (problem) {
      setError(problem.message);
      return;
    }
    const request = {
      task_id: taskId, project_id: selection.projectId, media_id: mediaId,
      transcript_id: report.data.transcript_revision_id, rule_version_id: report.data.rule_version_id,
      plan: {version: 1, segments, settings: {}},
      operator_id: 'local', evidence_segment_ids: [...new Set(retained.flatMap(row => row.evidence_segment_ids))],
    };
    const result = await run(command => client.createReviewDraft(command, request), '审核草稿已保存。',
      {key: JSON.stringify(request)});
    if (result) setSelection({reviewId: result.review_id});
  }

  async function revise(kind) {
    let change = {kind};
    setError('');
    if (kind === 'edit') {
      try {
        if (!planRows.length) throw new Error('至少保留一个有效片段。');
        const segments = parsePlan(planRows, planRows.every(row => row.mediaId === mediaId) ? duration : null);
        change = {kind, plan: {version: review.data.plan_version + 1, segments, settings: draft?.settings || planSettings}};
      } catch (problem) {
        setError(problem.message);
        return;
      }
    }
    if (kind === 'undo') change = {kind, revision: Number(undo)};
    const expectedRevision = kind === 'edit' ? (draft?.revision ?? reviewRevision) : reviewRevision;
    const update = {
      task_id: details.data.task_id, review_id: reviewId, expected_revision: expectedRevision, operator_id: 'local',
      change, evidence_segment_ids: details.data.evidence_segment_ids, reason: reason.trim(),
    };
    const result = await run(command => client.reviseReview(command, update), '审核修订已保存。',
      {key: JSON.stringify(update), revision: expectedRevision});
    if (result) {
      setDraftEdit(null);
      setReason('');
      setUndo('');
    }
  }

  function editPlan(rows, settings = draft?.settings || planSettings) {
    setDraftEdit({reviewId, rows, settings, revision: draft?.revision ?? reviewRevision});
  }

  return <section>
    <h2>规则与审片</h2>
    <ActionStatus status={status}/>
    {error && <p role="alert">{error}</p>}
    <SelectionPanel mediaId={mediaId} ruleId={selectedVersion?.rule_version_id} active={query.enabled} navigate={navigate} transcriptId={transcriptId}
      generating={generating} busy={status.busy} onGenerate={generate}
      disabled={!canRules || !selectedVersion || !transcriptId || !mediaId || !Number.isSafeInteger(selection.transcriptRevision)}>
      {!rulesReadable && <Restricted features={features} name="rules"/>}
      <ViewStatus view={view} empty={rulesReadable && !versions.length && '还没有规则包。'}/>
      <div className="lc-ai-version">
        <h3>商品规则版本</h3>
        <select aria-label="规则版本" value={selectedVersion?.rule_version_id || ''} onChange={event => setVersionId(event.target.value)}>
          {!versions.length && <option value="">无规则</option>}
          {versions.map(row => <option key={row.rule_version_id} value={row.rule_version_id}>{row.display_name} · {row.version}</option>)}
        </select>
        {Array.isArray(currentRules?.products) && <small>{currentRules.products.length} 类商品
          {Array.isArray(currentRules.keep) && ' · ' + currentRules.keep.length + ' 个保留词'}
          {Array.isArray(currentRules.exclude) && ' · ' + currentRules.exclude.length + ' 个排除词'}</small>}
      </div>
      <details className="lc-ai-editor" open={(rulesReadable && !versions.length && !view.loading) || undefined}>
        <summary>对比与管理规则包</summary>
        <div className="lc-fields">
          <label>对比版本 <select value={compareId} onChange={event => setCompareId(event.target.value)}>
            <option value="">选择版本</option>
            {versions.map(row => <option key={row.rule_version_id} value={row.rule_version_id}>{row.display_name} · {row.version}</option>)}
          </select></label>
        </div>
        {compare && <div className="lc-split">
          <textarea readOnly aria-label="当前版本规则" value={JSON.stringify(selectedVersion?.canonical_rules, null, 2) || ''}/>
          <textarea readOnly aria-label="对比版本规则" value={JSON.stringify(compare.canonical_rules, null, 2)}/>
        </div>}
        <Restricted features={features} name="rule_management">
          <label>规则包名称 <input value={packName} onChange={event => setPackName(event.target.value)}/></label>
          <label>商品、别名、保留词与排除词（JSON）
            <textarea value={rulesText} onChange={event => setRulesText(event.target.value)}/>
          </label>
          <div className="lc-actions">
            <button disabled={status.busy} onClick={() => saveRule('Create')}>新建规则包</button>
            <button disabled={status.busy} onClick={() => saveRule('Import')}>导入规则</button>
            <button disabled={!selectedVersion || status.busy} onClick={() =>
              setRulesText(JSON.stringify(selectedVersion.canonical_rules, null, 2))}>载入选中版本到编辑区</button>
            <button disabled={!selectedVersion || status.busy} onClick={() => saveRule('NewVersion')}>发布新版本</button>
            <button disabled={!selectedVersion || status.busy} onClick={() => saveRule('Restore')}>将选中版本恢复为新版本</button>
          </div>
        </Restricted>
      </details>
    </SelectionPanel>
    <h3>候选与证据</h3>
    {taskId && <>
      <ViewStatus view={rulesTask}/>
      {rulesTask.data?.error && <p role="alert">{rulesTask.data.error.message}</p>}
      <ViewStatus view={report} empty={report.data === null && !generating && !rulesTask.data?.error && '规则报告尚未生成。'}/>
    </>}
    {report.data && <>
      <p>{candidates.length} 条候选 · {report.data.diagnostics_available ? '已提供逐段诊断' : '未提供逐段诊断'}</p>
      <ViewStatus view={evidence}/>
      {report.data.diagnostics?.length > 0 && <details><summary>逐段诊断 {report.data.diagnostics.length} 条</summary>
        {report.data.diagnostics.slice(diagnosticOffset, diagnosticOffset + 50).map(row => <p key={row.segment_id}>
          {row.segment_id} · {row.reason} · {row.matched_terms?.join('、')}</p>)}
        <div className="lc-actions">
          <button disabled={!diagnosticOffset} onClick={() =>
            setDiagnosticPage({taskId, offset: diagnosticOffset - 50})}>上一页诊断</button>
          <button disabled={diagnosticOffset + 50 >= report.data.diagnostics.length} onClick={() =>
            setDiagnosticPage({taskId, offset: diagnosticOffset + 50})}>下一页诊断</button>
        </div>
      </details>}
      {candidates.map((row, index) => <article className="lc-card" key={row.product_key + ':' + index}>
        <h3>{row.product_key}</h3>
        <p>{timeLabel(row.time.start_ms)}–{timeLabel(row.time.end_ms)} · 证据段 {row.evidence_segment_ids.join('、')}</p>
        <CandidateReasons row={row}/>
        <ul>{row.evidence_segment_ids.map(id => {
          const cue = textBySegment.get(id);
          return <li key={id}>{cue ? <><button onClick={() => showEvidence(cue.time.start_ms)}>
            {timeLabel(cue.time.start_ms)}</button> {cue.text}</> : id}</li>;
        })}</ul>
        <div className="lc-fields">
          <button onClick={() => showEvidence(row.time.start_ms)}>定位证据</button>
          <button disabled={!available(features, 'preview_media')} onClick={() =>
            showEvidence(row.time.start_ms, row.time.end_ms)}>试听候选</button>
          <label><input type="checkbox" checked={Boolean(edits[index]?.keep)}
            onChange={event => changeCandidate(index, {keep: event.target.checked})}/>保留候选</label>
          <label>候选起始毫秒 <input type="number" value={edits[index]?.start ?? row.time.start_ms}
            onChange={event => changeCandidate(index, {start: event.target.value})}/></label>
          <label>候选结束毫秒 <input type="number" value={edits[index]?.end ?? row.time.end_ms}
            onChange={event => changeCandidate(index, {end: event.target.value})}/></label>
        </div>
      </article>)}
      <button className="lc-primary" disabled={!canReview || !media.data?.sha256 || !selection.projectId || report.data.media_id !== mediaId || !retained.length || status.busy}
        onClick={createDraft}>保存审核草稿</button>
      {!selection.projectId && <p>保存审核草稿前，请先选择项目。 <button onClick={() => navigate('library')}>查看项目</button></p>}
    </>}
    {media.data?.sealed && <MediaTimeline key={mediaId} active={query.enabled} client={client} features={features}
      target={{media_id: mediaId}} duration={duration || 0} position={seek?.mediaId === mediaId ? seek : null}/>}
    <div className="lc-card">
      <h3>审片</h3>
      <Restricted features={features} name="review"/>
      {reviewId ? <>
        <ViewStatus view={review}/>
        <Restricted features={features} name="review_details"><ViewStatus view={details}/></Restricted>
        {review.data && <p>修订 {reviewRevision} · 计划 {review.data.plan_version} ·
          {({draft: '待审', approved: '已批准', rejected: '已驳回'})[review.data.state]}</p>}
        {planRows.map((row, index) => <div key={row.id} className="lc-fields">
          <label>片段起始毫秒 <input type="number" readOnly={!canDetails} value={row.start}
            onChange={event => editPlan(planRows.map((segment, i) => i === index ? {...segment, start: event.target.value} : segment))}/></label>
          <label>片段结束毫秒 <input type="number" readOnly={!canDetails} value={row.end}
            onChange={event => editPlan(planRows.map((segment, i) => i === index ? {...segment, end: event.target.value} : segment))}/></label>
          <button disabled={!canDetails} onClick={() => editPlan(planRows.filter((_, i) => i !== index))}>排除此片段</button>
        </div>)}
        {details.data && <div className="lc-fields">
          <label>画幅 <select value={draft?.settings?.aspect || planSettings.aspect || 'original'}
            onChange={event => editPlan(planRows, {...(draft?.settings || planSettings), aspect: event.target.value})}>
            <option value="original">原画幅</option><option value="9:16">竖屏 9:16</option>{historicalAspect && <option value={selectedSettings.aspect} disabled>历史画幅（{selectedSettings.aspect}）</option>}
          </select></label>
          <label>字幕 <select value={draft?.settings?.subtitles || planSettings.subtitles || 'srt'}
            onChange={event => editPlan(planRows, {...(draft?.settings || planSettings), subtitles: event.target.value})}>
            <option value="srt">SRT</option>{historicalSubtitle && <option value={selectedSettings.subtitles} disabled>历史字幕（{selectedSettings.subtitles}）</option>}
          </select></label>
          <button disabled={!canMutateReview || historicalAspect || historicalSubtitle || !draft || draft.revision !== reviewRevision} onClick={() => revise('edit')}>保存边界与计划</button>
          {draft && draft.revision !== reviewRevision && <p role="alert">审核版本已变化，请核对最新内容后重新编辑。</p>}
          {draft && <button onClick={() => setDraftEdit(null)}>放弃本地编辑</button>}
        </div>}
        <div className="lc-fields">
          <label>审核理由 <input value={reason} onChange={event => setReason(event.target.value)}/></label>
          <button className="lc-primary" disabled={!canMutateReview || historicalAspect || historicalSubtitle || Boolean(draft) || review.data?.state !== 'draft'} onClick={() => revise('approve')}>批准计划</button>
          <button disabled={!canMutateReview || !reason.trim() || Boolean(draft) || review.data?.state !== 'draft'}
            onClick={() => revise('reject')}>驳回计划</button>
          <label>撤销到修订 <select value={undo} onChange={event => setUndo(event.target.value)}>
            <option value="">选择历史修订</option>
            {details.data?.undo_revisions?.map(value => <option key={value} value={value}>{value}</option>)}
          </select></label>
          <button disabled={!canMutateReview || !undo || Boolean(draft)} onClick={() => revise('undo')}>撤销到该修订</button>
        </div>
        {details.data?.history?.length > 0 && <details>
          <summary>审核轨迹</summary>
          <ul>{details.data.history.map(row => <li key={row.revision}>
            修订 {row.revision} · {row.action} · {row.operator_id} · {row.reason || '无备注'}
          </li>)}</ul>
        </details>}
        {approvedRevision != null && <ViewStatus view={approved}/>}
        {approved.data && <p>批准计划哈希 {approved.data.plan_sha256}
          {' '}<button onClick={() => navigate('exports', {approvedReviewId: reviewId, approvedRevision})}>前往导出</button></p>}
      </> : <p>还没有打开审核草稿。</p>}
    </div>
  </section>;
}
