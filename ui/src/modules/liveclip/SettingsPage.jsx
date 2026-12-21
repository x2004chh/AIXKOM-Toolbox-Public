
import React, {useCallback, useState} from 'react';
import {AiSettings} from './AiPanel.jsx';
import {available} from './client.js';
import {useView} from './session.js';
import {ActionStatus, Restricted, usePage, ViewStatus} from './Workspace.jsx';

export default function SettingsPage(props) {
  const {client, features, query} = props;
  const load = useCallback(() => client.settings(), [client]);
  const {view, status, run} = usePage(props, load);
  const [preview, setPreview] = useState(null);
  const [checked, setChecked] = useState([]);
  const [batchId, setBatchId] = useState(null);
  const loadDiagnostics = useCallback(() => client.diagnostics(), [client]);
  const diagnostics = useView(loadDiagnostics, {...query, enabled: query.enabled && available(features, 'diagnostics')});
  const loadSources = useCallback(() => client.sourceCapabilities(), [client]);
  const sources = useView(loadSources, {...query, enabled: query.enabled && available(features, 'source')});
  const loadBatch = useCallback(() => client.importBatch(batchId), [client, batchId]);
  const batch = useView(loadBatch, {...query, enabled: query.enabled && Boolean(batchId)});
  const settings = view.data;
  const records = preview?.preview.records || [];
  const canImport = available(features, 'legacy_import');
  const chooser = available(features, 'choose_legacy_root');

  async function choose() {
    const result = await run(async () => {
      const root = await client.chooseLegacyRoot();
      if (!root) return null;
      const inspection = await client.importPreview(root.root_ref);
      return {...inspection, displayPath: root.display_path};
    });
    if (result) {
      setPreview(result);
      setChecked([]);
    }
  }

  async function importSelection() {
    const indices = [...checked].sort((a, b) => a - b);
    const receipt = await run(command => client.confirmImport(command, preview.preview_ref, indices),
      '旧资料导入已入队。', {key: JSON.stringify([preview.preview_ref, indices])});
    if (receipt) setBatchId(receipt.task_id);
  }

  return <section>
    <h2>设置</h2>
    <AiSettings active={query.enabled} navigate={props.navigate}/>
    <ViewStatus view={view}/>
    <ActionStatus status={status}/>
    {settings && <div className="lc-card">
      <h3>工作区</h3>
      <p>数据目录 {settings.storage_directory} · 库版本 {settings.schema_version}</p>
      <p>目录发布 {settings.export_directory_publisher ? '可用' : '能力受限'} ·
        外部文件重绑 {settings.external_media_resolver ? '可用' : '能力受限'}</p>
    </div>}
    <div className="lc-card">
      <h3>直播来源</h3>
      <Restricted features={features} name="source">
        <ViewStatus view={sources} empty={!sources.data?.length && '当前没有来源适配器。'}/>
        {sources.data?.map(source => <p key={source.provider}>{source.provider} ·
          {source.requires_authorization ? '需授权' : '无需账号授权'} ·
          {source.supports_stable_broadcast_id ? '支持稳定场次 ID' : '开录前需要场次确认'}</p>)}
      </Restricted>
    </div>
    <div className="lc-card">
      <h3>本机转写与媒体诊断</h3>
      <Restricted features={features} name="diagnostics">
        <ViewStatus view={diagnostics}/>
        {diagnostics.data && <>
          <button onClick={diagnostics.retry}>刷新诊断</button>
          {diagnostics.data.models.map(row => <p key={row.id}>{row.name} · {row.available ? '可用' : row.message || '不可用'}</p>)}
          {['media', 'source', 'storage'].map(section => diagnostics.data[section] && <p key={section}>
            {diagnostics.data[section].name} · {diagnostics.data[section].message}
          </p>)}
        </>}
      </Restricted>
    </div>
    <div className="lc-card">
      <h3>导入旧资料</h3>
      <Restricted features={features} name="legacy_import"/>
      <Restricted features={features} name="choose_legacy_root"/>
      <button disabled={status.busy || !canImport || !chooser} onClick={choose}>选择旧工作区并预览</button>
      {preview && <>
        <p>{preview.displayPath} · 快照 {preview.preview.snapshot_sha256}</p>
        {preview.partial && <p role="status">部分资料缺少引用或无法导入。</p>}
        {!records.length && <p>没有可展示的旧资料。</p>}
        <ul>{records.map((row, index) => <li key={row.source_kind + ':' + row.source_key + ':' + index}>
          <label><input type="checkbox" disabled={status.busy || ['quarantined', 'unsupported'].includes(row.compatibility)}
            checked={checked.includes(index)} onChange={event => setChecked(event.target.checked ?
              [...checked, index] : checked.filter(value => value !== index))}/>
            {row.source_kind} · {row.source_key} · {row.compatibility}</label>
          {row.isolation_reason && <p>{row.isolation_reason}</p>}
          {row.missing_refs.length > 0 && <p>缺失引用 {row.missing_refs.join('、')}</p>}
        </li>)}</ul>
        <button className="lc-primary" disabled={!canImport || !checked.length || status.busy} onClick={importSelection}>确认导入所选资料</button>
      </>}
      {batchId && <ViewStatus view={batch}/>}
      {batch.data && <p>导入批次 {batch.data.batch_id} · {batch.data.state === 'partial' ? '部分导入' : batch.data.state}</p>}
    </div>
  </section>;
}
