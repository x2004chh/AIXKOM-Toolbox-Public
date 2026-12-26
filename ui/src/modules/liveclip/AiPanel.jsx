import Feedback from '../../Feedback.jsx';
import {useFeedback, ERROR_MS} from '../../useFeedback.js';
import React, {useEffect, useRef, useState} from 'react';
import {invoke} from '@tauri-apps/api/core';
import {
  ArrowRight, Check, CheckCheck, CircleCheck, Cpu, Globe, ListFilter, LoaderCircle,
  Plug, RefreshCw, RotateCcw, ScanSearch, Settings2, Sparkles, WandSparkles,
} from 'lucide-react';
import './ai.css';

const defaultUrl = 'http://127.0.0.1:8093/v1';
const modes = {
  local: {name: '本地规则', note: '按商品词和规则筛选', Icon: ListFilter},
  review: {name: '规则 + AI 复核', note: '核对规则命中的片段', Icon: CheckCheck},
  supplement: {name: 'AI 语义补选', note: '复核后补充遗漏的讲解', Icon: ScanSearch},
  highlight: {name: 'AI 高光选段', note: '从整份字幕寻找高光', Icon: Sparkles},
};

async function requestAi(request) {
  // Keep connection settings and keys out of the general bridge and its diagnostics.
  try {
    return await invoke('liveclip_ai', {request});
  } catch (error) {
    throw new Error(typeof error === 'string' ? error : '无法读取 AI 接口，请检查桌面程序。');
  }
}

export function useSavedAi(active) {
  const [state, setState] = useState({});
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    if (!active) return;
    let current = true;
    setState({loading: true});
    requestAi({action: 'get'}).then(
      config => {if (current) setState({config});},
      error => {if (current) setState({error});},
    );
    return () => {current = false;};
  }, [active, attempt]);
  return {...state, retry: () => setAttempt(value => value + 1)};
}

function Instructions({label, value, onChange, restore, disabled}) {
  return <div className="lc-ai-prompt">
    <div className="lc-ai-line">
      <strong>{label}</strong>
      <small>{value.length} / 4000</small>
      {restore && <button type="button" disabled={disabled || restore === value}
        onClick={() => onChange(restore)}><RotateCcw/>恢复原版偏好</button>}
    </div>
    <textarea aria-label={label} maxLength={4000} rows={4} disabled={disabled} value={value}
      placeholder="例如，保留面料、版型和穿搭细节，跳过闲聊与催单。"
      onChange={event => onChange(event.target.value)}/>
  </div>;
}

function isLocal(url) {
  try {
    const parsed = new URL(url);
    return parsed.hostname === '[::1]' || /^127\.\d+\.\d+\.\d+$/.test(parsed.hostname) ||
      (parsed.hostname === 'localhost' && parsed.protocol === 'http:');
  } catch {return false;}
}

function ConnectionForm({saved, navigate}) {
  const key = useRef(null);
  const [baseUrl, setBaseUrl] = useState(saved.base_url || defaultUrl);
  const [model, setModel] = useState(saved.model || '');
  const [prompt, setPrompt] = useState(saved.prompt || '');
  const [config, setConfig] = useState(saved);
  const [models, setModels] = useState([]);
  const [clearKey, setClearKey] = useState(false);
  const [flash, setStatus, dismissStatus] = useFeedback(null, undefined, 'AI 选段');
  const status = flash || {};
  const {busy, error, notice} = status;
  const sameUrl = baseUrl.trim() === config.base_url;
  const local = isLocal(baseUrl.trim());
  const populated = Boolean(sameUrl && config.has_key);
  const savedKey = populated && !clearKey;

  function updateAddress(value) {
    key.current.value = '';
    setModels([]);
    setClearKey(false);
    setBaseUrl(value);
    setStatus({});
  }

  async function submit(operation) {
    if (busy || !baseUrl.trim()) return;
    const request = {
      action: operation === 'save' ? 'save' : 'probe',
      base_url: baseUrl.trim(), model: operation === 'list' ? '' : model.trim(),
      clear_key: clearKey, prompt,
    };
    if (key.current.value.trim() && !clearKey) request.api_key = key.current.value.trim();
    setStatus({busy: operation}, 0);
    try {
      const result = await requestAi(request);
      if (operation === 'list') {
        const choices = [...new Set(result.models || [])];
        setModels(choices);
        if (!model && choices.length === 1) setModel(choices[0]);
        setStatus({notice: choices.length ? '已获取 ' + choices.length + ' 个模型，可在模型框中选择。' : '接口未返回模型列表，可手动填写模型名称。'});
      } else if (operation === 'save') {
        key.current.value = '';
        setClearKey(false);
        setConfig(result);
        setBaseUrl(result.base_url);
        setModel(result.model);
        setPrompt(result.prompt || '');
        setStatus({notice: 'AI 设置已保存。'});
      } else {
        setStatus({notice: '连接成功，模型已回复测试消息。'});
      }
    } catch (problem) {
      setStatus({error: problem.message}, ERROR_MS);
    } finally {
      delete request.api_key;
    }
  }
  return <div className="lc-ai-connection">
    <div className="lc-ai-grid">
      <label className="lc-ai-url">接口地址
        <input type="url" spellCheck={false} autoComplete="off" value={baseUrl} disabled={!!busy}
          onChange={event => updateAddress(event.target.value)} placeholder={defaultUrl}/>
      </label>
      <label>API 密钥
        <input type="password" ref={key} maxLength={4096} spellCheck={false} autoComplete="off" disabled={!!busy || clearKey}
          onInput={() => setStatus({})} placeholder={savedKey ? '已保存，留空沿用' : '无需密钥可留空'}/>
      </label>
      <label>模型
        <input value={model} list="lc-ai-models" disabled={!!busy} autoComplete="off" spellCheck={false}
          onChange={event => {setModel(event.target.value); setStatus({});}} placeholder="输入模型名称或从列表选择"/>
        <datalist id="lc-ai-models">{models.map(name => <option key={name} value={name}/>)}</datalist>
      </label>
    </div>
    <div className="lc-ai-line lc-ai-options">
      <button disabled={!!busy || !baseUrl.trim()} onClick={() => submit('list')}>
        {busy === 'list' ? <LoaderCircle className="lc-ai-spin"/> : <RefreshCw/>}获取模型</button>
      <button disabled={!!busy || !baseUrl.trim() || !model.trim()} onClick={() => submit('test')}>
        {busy === 'test' ? <LoaderCircle className="lc-ai-spin"/> : <Plug/>}测试连接</button>
      {baseUrl !== defaultUrl && <button disabled={!!busy} onClick={() => {updateAddress(defaultUrl);setModel('');}}>使用本机 Basalt 地址</button>}
      {populated && <label><input type="checkbox" checked={clearKey} disabled={!!busy}
        onChange={event => {key.current.value = ''; setClearKey(event.target.checked); setStatus({});}}/>保存时移除密钥</label>}
    </div>
    <p className="lc-ai-hint">{local ? '本机接口' : '远程接口需使用 HTTPS'} · 测试只发送一条测试消息。切换接口地址后，请重新填写密钥。</p>
    <Instructions label="默认选段提示词" value={prompt} restore={saved.legacy_prompt} disabled={!!busy}
      onChange={value => {setPrompt(value); setStatus({});}}/>
    {error && <p role="alert"><Feedback dismiss={dismissStatus}>{error}</Feedback></p>}
    <div className="lc-ai-line lc-ai-footer">
      {notice ? <span role="status"><CircleCheck/><Feedback dismiss={dismissStatus}>{notice}</Feedback></span> : <small>保存后在「规则与审片」选择 AI 选段方式。</small>}
      <button type="button" disabled={!!busy} onClick={() => navigate('review')}>前往选段<ArrowRight/></button>
      <button className="lc-primary" type="button" disabled={!!busy || !baseUrl.trim() || !model.trim()}
        onClick={() => submit('save')}>{busy === 'save' && <LoaderCircle className="lc-ai-spin"/>}保存设置</button>
    </div>
  </div>;
}

export function AiSettings({active, navigate}) {
  const {config, error, loading, retry} = useSavedAi(active);
  const [resetError, setResetError] = useState('');
  async function resetSettings() {
    if (!window.confirm('清除已保存的 AI 接口、密钥、模型和默认提示词？规则包和素材会保留。')) return;
    try {
      await requestAi({action: 'clear'});
      setResetError('');
      retry();
    } catch (problem) {setResetError(problem.message);}
  }
  return <div className="lc-card lc-ai">
    <div className="lc-ai-line lc-ai-heading">
      <h3><Plug/>AI 接入</h3><span className="lc-ai-tag">OpenAI 兼容接口</span>
    </div>
    {loading && <p role="status">正在读取 AI 设置…</p>}
    {error && <p role="alert">{resetError || error.message} <button onClick={retry}>重新读取</button>
      <button onClick={resetSettings}>重置 AI 设置</button></p>}
    {active && config && <ConnectionForm saved={config} navigate={navigate}/>}
  </div>;
}

export function SelectionPanel({mediaId,ruleId,active, navigate, children, transcriptId, busy, disabled, generating, onGenerate}) {
  const [mode, setMode] = useState('local');
  const [custom, setCustom] = useState(null);
  const [approved, setApproved] = useState(null);
  const {config, error, loading, retry} = useSavedAi(active);
  const ai = mode !== 'local';
  const ready = Boolean(config?.config_id && config.model && config.base_url);
  const remote = ready && !config.local;
  const [preview,setPreview]=useState(null);
  const prompt = config && custom && custom.id === config.config_id && custom.source === config.prompt ? custom.value : config?.prompt || '';
  const consentKey = JSON.stringify([config?.config_id, transcriptId, mode,mediaId,ruleId,prompt]);
  const visible=preview?.key===consentKey?preview:null;
  async function previewData(){
    setApproved(null);
    setPreview({key:consentKey,loading:true});
    try{
      const result=await requestAi({action:'preview',media_id:mediaId,transcript_id:transcriptId,rule_version_id:ruleId,ai_mode:mode,ai_config_id:config.config_id,ai_instructions:prompt.trim()});
      setPreview({key:consentKey,rows:result.messages});
    }catch(e){setPreview({key:consentKey,error:e.message});}
  }
  const blocked = ai && (!ready || (remote && approved !== consentKey) || prompt.length > 4000);
  useEffect(() => {setApproved(null);}, [active, consentKey]);

  function start() {
    if (blocked || busy || disabled || generating) return;
    setApproved(null);
    onGenerate(ai ? {
      ai_mode: mode, ai_config_id: config.config_id, ai_instructions: prompt.trim(),
      ai_remote_confirmed: Boolean(remote && approved === consentKey),
    } : {});
  }

  return <div className="lc-card lc-ai">
    <div className="lc-ai-line lc-ai-heading">
      <h3><WandSparkles/>选段方式</h3>
      {ready && <span className="lc-ai-tag" title={config.model}>{remote ? <Globe/> : <Cpu/>}
        <span>{remote ? '远程' : '本机'} · {config.model}</span></span>}
      <button onClick={() => navigate('settings')}><Settings2/>AI 设置</button>
    </div>
    <div className="lc-ai-modes" role="group" aria-label="选段方式">
      {Object.entries(modes).map(([value,{name, note, Icon}]) =>
        <button type="button" key={value} aria-label={name} aria-pressed={mode === value} disabled={busy}
          onClick={() => setMode(value)}>
          <Icon/><strong>{name}</strong>{mode === value && <Check/>}<small>{note}</small>
        </button>)}
    </div>
    {children}
    {ai && <div className="lc-ai-custom">
      {loading ? <p role="status">正在读取模型设置…</p> :
        error ? <p role="alert">{error.message} <button onClick={retry}>重新读取</button></p> :
        !ready ? <p>请先在「AI 设置」中保存接口地址和模型。</p> : <>
          <Instructions label="本次选段提示词" value={prompt} restore={config.legacy_prompt}
            disabled={busy} onChange={value => setCustom({id: config.config_id, source: config.prompt, value})}/>
          <p className="lc-ai-hint">模型按批次读取字幕、选段要求和规则信息，原始音视频留在本机。{mode === 'highlight' && '高光无需命中商品词，仍沿用排除规则和时长范围。'}</p>
          {remote && <div>
            <button disabled={busy||!ruleId||!transcriptId||visible?.loading} onClick={previewData}>预览脱敏后将发送的内容</button>
            {visible?.error && <p role="alert">{visible.error}</p>}
            {visible?.rows && <details open><summary>共 {visible.rows.length} 组 · 仅本地预览</summary><pre style={{maxHeight:260,overflow:'auto',whiteSpace:'pre-wrap'}}>{visible.rows.map(r=>r.system+'\n'+r.data).join('\n\n')}</pre></details>}
          </div>}
          {remote && <label className="lc-ai-consent"><input type="checkbox" disabled={!visible?.rows?.length} checked={approved === consentKey}
            onChange={event => setApproved(event.target.checked ? consentKey : null)}/>
            <span>允许本次任务发送字幕、选段要求和规则信息至 {config.base_url}</span></label>}
        </>}
    </div>}
    <div className="lc-ai-line lc-ai-footer">
      {!transcriptId ? <span>先选择或完成一份转写。 <button onClick={() => navigate('transcript')}>查看转写<ArrowRight/></button></span> :
        <small>{generating ? '正在生成候选，完成后可在下方审片。' : '候选片段需要人工确认后才能导出。'}</small>}
      <button className="lc-primary" disabled={blocked || busy || disabled || generating} onClick={start}>
        {generating ? <><LoaderCircle className="lc-ai-spin"/>生成中…</> : <>{ai && <Sparkles/>}生成候选</>}
      </button>
    </div>
  </div>;
}

export function CandidateReasons({row}) {
  const summary = [];
  const evidence = [];
  const labels = {manual_review: '需人工确认', duration_outside_limits: '片长超出设定范围'};
  for (const reason of row.reasons) {
    if (reason.startsWith('{')) evidence.push(reason);
    else summary.push(labels[reason] || reason);
  }
  return <>
    {summary.length > 0 && <p className="lc-ai-reason">{summary.join(' · ')}</p>}
    {row.conflicts.length > 0 && <p>冲突 {row.conflicts.join('、')}</p>}
    {evidence.length > 0 && <details><summary>查看命中依据</summary>
      {evidence.map((text, index) => <p key={index}>{text}</p>)}
    </details>}
  </>;
}
